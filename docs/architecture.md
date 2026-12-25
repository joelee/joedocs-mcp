# Architecture

## Overview

`joedocs` is a command-line application split into a thin binary (`src/main.rs`) and a library (`src/lib.rs`) that holds all logic. The library never reads the real process environment, clock or random source directly, nor runs `systemctl`: they are injected through the `Env`, `FileSystem`, `Clock`, `RandomSource` and `ServiceManager` traits. The document store works on configured directories (temporary ones in tests) and keeps its history behind the `History` trait, implemented with the `git` command line. The design and phases are in [plan.md](plan.md).

```mermaid
flowchart LR
    main[main.rs] -->|parse| cli[cli::Cli]
    main -->|build| ctx[Context: AppId, ProcessEnv, RealFs, SystemClock, OsRandom]
    main -->|load| load[lib::load]
    load --> resolve[config::resolve]
    load --> secrets[secrets::Secrets]
    main -->|init| tracing[tracing-subscriber]
    main -->|execute| exec[lib::execute]
    exec --> show[config::render_show / render_paths]
    exec -->|serve| mcp[mcp: axum + rmcp]
    mcp -->|bearer key| store
    mcp -->|"/admin/ pages"| web[web: Askama pages]
    web --> store
    exec -->|init, project, key, reindex, archive, check| admin[admin: reports]
    admin --> store[store::Store]
    store --> db[(db: SQLite)]
    store --> history[history::GitCli]
    store --> vault[/vault files/]
    store --> document[document: IDs, titles, front matter]
    store --> search[search: query grammar, filters]
```

## Modules

| Module | Responsibility |
| --- | --- |
| `main.rs` | Parse args, build the real `Context`, load config, start logging, run, map errors to exit codes. |
| `lib.rs` | `load`, `execute`, `open_store` and `catch_up` (the rebuild `serve` runs on start, followed by retiring any `INDEX.md` left in the vault), the `Error` type, exit codes. |
| `cli` | `clap` definitions and conversion of flags to config values. |
| `config` | Schema and defaults (`mod.rs`), resolution (`resolve.rs`), rule checks (`validate.rs`), diagnostics (`show.rs`). |
| `env` | `Env` trait, `ProcessEnv` (process environment over `.env`), `MapEnv` (tests). |
| `fs` | `FileSystem` trait, `RealFs`, `MemFs` (tests). |
| `secrets` | Secrets from the environment, held in `SecretString`. |
| `app_id` | Application name and the environment prefix derived from it. |
| `clock` | `Clock` trait, `SystemClock`, `FixedClock` (tests), RFC 3339 formatting. |
| `document` | Pure domain rules: slugs, project keys, `DocumentId`, titles and file stems, front matter classes, parsing, serialising and change rules, and the front matter key list (`keys.rs`, 0.7.0): the key file format, the built-in list (`keys_default.toml`, compiled in), merging the layers, checking a change against them, and the project fields' rules. |
| `store` | Document use cases (create, get, update, edit, append, rename, move, change front matter, restore a revision, archive and unarchive, list, search, history, diff), the server-filled `${...}` variables in front matter (`variables.rs`, 0.6.4), projects and API keys (renamed keys' earlier names kept, so none is used again), the write lock, the integrity guard, the undo journal for vault files, the file → history → database ordering, the retirement of `INDEX.md` files left from older releases (`index_file.rs`), projects' own `AGENTS.md`, `ABOUT.md` and `.joedocs.toml` (`project_files.rs`), the key files and each project's merged key list (`key_files.rs`), a key rename across a project (`key_rename.rs`), the key check and fix across projects (`key_fix.rs`, 0.7.1), the project fields (`project_fields.rs`) and the conversion of every single-file document (`convert_all.rs`), all 0.7.0, `reindex` and `check`, the backup snapshot (taken under the write lock), admin tokens with their TOTP logins, lockout and sessions, and users (`users.rs`, `sign_in.rs`, `throttle.rs`): user administration, sign-in in phases, TOTP setup, device credentials, user sessions and the per-name sign-in lock (real users' counts in the database by user ID, other names' in memory under a keyed hash). The store never sees a password: callers pass in a PHC string or the verifier's answer. |
| `db` | SQLite connection setup, embedded migrations, and queries as free functions over a connection, including the search index (`doc_fields`, `doc_fts`, and since 0.6.8 the unstemmed title index `doc_titles` and its word list `doc_title_terms`, for suggestions) and a user's private marks on documents (`user_marks`: their stars, and their five most recently viewed documents, 0.6.1; not part of any document, so never in the history, and kept by `reindex`) and a user's web interface settings (`users.web_ui_config`, 0.6.3: their project sets and the active one; 0.6.6: their own light and dark themes), and the names API keys gave up (`key_names`) and the key an admin action targeted (`audit_log.target_key_id`, 0.6.4). |
| `history` | `History` trait and `GitCli`, with the git directory outside the vault: commit, show, log and diff. |
| `auth` | API key generation, parsing, hashing and verification; `Permission` and `Grant`; `RandomSource`; the prefixes of every credential (`jd_`, `jda_`, `jds_`, `jdw_`, `jdd_`, `jdu_`, `jdv_`, `jdt_`). |
| `password` | The rules for a new password (length after NFC, the user's name, a compiled-in list of common passwords), Argon2id hashing as PHC strings, the dummy hash for unknown names, one-time initial passwords, and `Gate`: hashing on blocking threads, at most two at once, never under the store lock. |
| `systemd` | `joedocs systemd install|remove`: renders a user or sandboxed system unit that pins the effective configuration, and runs `systemctl` through `ServiceManager`. |
| `admin` | Text reports for `init`, `project`, `key`, `reindex`, `archive` and `check` (which also lists the themes' and, from 0.7.4, the skills directory's problems). |
| `skills` | The skills the server serves (0.7.4, see Skills): the catalogue (`mod.rs`) of every `docs/skills/<name>/SKILL.md` compiled in, `joedocs-AGENTS.md` as `joedocs-agents`, their digests and the instructions' skills section, and the admin's override directory and its checks (`overrides.rs`). |
| `mcp` | `joedocs serve`: the axum app (`/mcp` behind bearer authentication, `/health`), rmcp's Streamable HTTP service with `Host`/`Origin` checks, the twenty-seven tools with JSON schemas, grant checks, audit logging, and error mapping; the server's instructions with their skills section; and the MCP Skills extension (`skills_extension.rs`, beta). |
| `mcp::admin_api` | The `/admin/v1/` API, merged into the router only when `admin.enabled`: `Host`/`Origin` checks, device-credential and admin-token session authentication, TOTP login, the user routes (`user_api.rs`: sign-in and setup in three phases around the hashing gate, `me`, devices, users), the `Deprecation` header on admin-token replies, one audit row per call, and routes that run the same `admin` command functions and return their text. `status`, `documents/{id}` and `backup` return data and the archive. The routes added in 0.4.2 (`documents`, `search`, `documents/{id}/history`, `documents/{id}/diff`, `audit`) return JSON built by `browse`, in the shapes of the matching MCP tool results, for client mode. One handler reads every request itself (a 64 KiB body limit), so nothing is rejected before it is checked and audited. A remote backup (`backup_download`, shared with the web interface) stages its snapshot under the store mutex and write lock, then compresses without them, so other calls carry on. |
| `web` | The admin web interface under `/admin/`, merged into the router only when `admin.enabled` and `admin.web_ui`: routing and the audit tool of each page (`mod.rs`, whose documentation lists them), the session cookie, CSRF token and same-origin rule (`session.rs`), the pinned projects and the cookie that keeps them (`pins.rs`, 0.7.6), the change signal and the Board and document streams (`board_signal.rs`), static files under content-hashed paths (`assets.rs`, with htmx, Pele and highlight.js vendored unmodified in `assets/vendor/`, each listed with its npm package, version and SHA-256 in `vendored.toml`, which a test checks against the files and the root `package-lock.json`, the lockfile `npm audit` and Dependabot read: `cargo deny` sees only crates), the side menu's icons as one inline SVG sprite (`icons.rs`, 0.6.5), the themes (`themes/`, 0.6.6: palettes read as data, the colour tokens generated from each and held to the contrast pairs, `themes.css` made once at start, and the slots each page carries), Obsidian-style Markdown to safe HTML (`markdown.rs`, which marks a fenced block's plain language name as `language-<name>` for highlight.js, loaded by the browser only for a page with one and only while `admin.web_code_highlighting` is on; the editor's Markdown help is `markdown_help.rs`, each example checked against the renderer) and PlantUML text encoding (`plantuml.rs`), and one module per workspace in `pages/` with its Askama template in `templates/`; `pages/view.rs` is the session's project set (0.6.3): the projects a viewing page shows, the set's token each later request carries, the reload notice and the neutral page. A set is a view, never a permission. Pages call the store, `browse` and `admin` functions in-process, never the JSON API. |
| `browse` | `joedocs list`, `search`, `history`, `diff` and `audit`: from arguments to store requests, the JSON reply (the MCP tool result shapes, built from the same output types), and the tables printed from it. Local runs and client mode both render the reply, so they print the same; table cells escape control characters. |
| `client` | `joedocs` as a client of a server's admin API (`client.server`, `--server`): reqwest with rustls (the aws-lc-rs provider: post-quantum key exchange, X25519MLKEM768, with X25519 kept) and the OS root store, the session file and the device file (`client_user.rs`: `auth login` with TOTP setup, renewal with a device credential), the `Prompt` trait for codes and passwords, and the re-login retry. |
| `status` | `joedocs status`: `StatusReport` (shared with the admin API), the `/health` probe, systemd unit state through `ServiceManager`, directory sizes. |
| `agents` | `joedocs agents`: renders `src/agents.md` with this installation's facts. |
| `backup` | `joedocs backup`: the archive format (manifest, `state/`, `content/`), writing it from a store snapshot, and the restore that refuses unsafe entries. |
| `totp` | Pure TOTP (RFC 6238) and HOTP (RFC 4226), base32 (RFC 4648) and `otpauth://` URIs. |
| `search` | Pure: the forgiving query grammar and its FTS5 translation (`query.rs`), and front matter filters, their SQL translation and value flattening (`filter.rs`). |

## Request path

An MCP request first passes the bearer-key middleware, which looks the token up (SHA-256 of the secret) and attaches the key's name and grants to the request. rmcp then checks `Host` and `Origin` and dispatches the tool. Each tool checks the grant for the target project, runs the store operation under the store mutex on a blocking thread, writes an audit entry for changes, and returns structured JSON or a structured error.

## Skills

From 0.7.4 the server serves the agent skills of its own release (JD-153). At start, `skills::Catalogue` is built once: the ten built-in skills, compiled in from `docs/skills/` with `include_str!`; `joedocs-AGENTS.md` under the reserved name `joedocs-agents` (kind `agents-md`); and, when `skills.dir` is set, the admin's overrides, each `<dir>/<name>/SKILL.md` replacing a built-in skill of that name or adding one. Each entry keeps its text, size and `sha256:` digest. Nothing is read at request time, and nothing ever comes from the vault: a skill reaches every connected agent as instructions, so only the binary and the admin's own directory may supply one. The override directory is checked whole before any of it is served: every entry, at every depth and hidden names included, is read without following links (`check_below` in `skills/overrides.rs`, which lists each folder with `FileSystem::read_dir_no_follow`, so a link's target is never looked up), and a link, an entry that others may write, or a tree more than 16 levels deep is a problem, as are a bad or reserved name, a file over 256 KiB, a description over 1024 bytes, or a directory inside the store. Only then are skills discovered, `<dir>/<name>/SKILL.md` in folders with skill names; one problem stops `serve` with exit `78`, and `check`, the admin API's `check` and the Maintenance page read the directory again and list the problems.

People see the same snapshot on the web interface's Skills page (0.7.5, `web/pages/skills.rs`): `web::routes` clones the catalogue into its state, so the page never reads the directory, and it renders a skill's text with a resolver that resolves nothing.

An agent reaches the catalogue three ways:

- **The tools,** `list_skills` and `get_skill` (stable): any API key may call them, with no grant; `get_skill` with a stale `digest` is a `conflict` carrying `current_digest`. They work in every host.
- **The instructions:** the server's instructions end with a skills section, one line per skill (cut to 160 characters), so an agent knows what to fetch without a call.
- **The Skills extension** (`io.modelcontextprotocol/skills`, beta, while `skills.extension` is on): `skills/list`, `skills/get` and the `skill://<name>/SKILL.md` resources, for hosts that load a server's skills as their own. `joedocs-agents` is not a skill and is served only by `get_skill`.

## Admin request path

The admin API serves the admin commands to other machines. It is off unless `admin.enabled` is set, and it is a separate router, never MCP tools, so a document API key never reaches it. A user signs in with a name, a password and a TOTP code (`auth/login`) and gets a device credential (`jdd_...`) and a session (`jdu_...`); later sessions need the device credential and a code. A deprecated admin token (`jda_...`, created only on the server) plus a code opens a session (`jds_...`). Sessions end at their lifetime (`admin.auth_session_lifetime_expiry`) or after the idle limit without use (`admin.auth_session_idle_expiry`), whichever comes first (0.7.3); a live stream's check is not use. Every later call sends the credential and the session. The server checks the session before it runs anything, so a client that logs in again after an expired session can retry without repeating a change.

```mermaid
sequenceDiagram
    participant C as joedocs client
    participant A as admin API
    participant S as Store
    C->>A: POST /admin/v1/session with token and code
    A->>S: admin_login checks the token, the code step and the lock
    S-->>A: session and expiry
    A-->>C: 200 with the session
    C->>C: save sessions.toml with mode 0600
    C->>A: POST /admin/v1/keys with token and session
    A->>S: admin_session checks the session
    A->>S: run the key command and write the audit row
    A-->>C: 200 with the command output
    Note over C,A: an expired session gets 401 session_expired, then the client asks for a new code and retries once
```

A password sign-in runs in three phases, so the store mutex is never held while a password is hashed (about 12 ms and 19 MiB each). Holding it would make every MCP request wait behind sign-in attempts:

```mermaid
sequenceDiagram
    participant C as client
    participant A as admin API
    participant G as hashing gate
    participant S as Store
    C->>A: POST /admin/v1/auth/login with name, password and code
    A->>S: sign_in_begin, under the mutex: the PHC string and the lock state
    A->>G: verify the password, at most two at once, no mutex held
    G-->>A: matches or not
    A->>S: sign_in_finish, under the mutex: the user read again, the same password still stored, the code, the lock count
    S-->>A: a session and device, or a setup ticket
    A->>S: the audit row
    A-->>C: 200, or the same 401 whatever was wrong
```

## Web request path

The web interface is the admin API's operations as server-rendered pages. It is off unless both `admin.enabled` and `admin.web_ui` are set. A user's name, password and TOTP code (or, deprecated, an admin token and a code) open a web session (`jdv_...` or `jdw_...`) that the API does not accept, held in an `HttpOnly`, `SameSite=Strict` cookie; neither a password nor a token is stored by the browser. The sign-in, TOTP setup, password change, user creation and reset posts hash a password, so they run in the same three phases as the API's. Every request is checked and audited before anything else runs, and the handler runs on a blocking thread under the store mutex, as an MCP tool does; the Board and document streams are the exception, checked and audited the same way and then kept open outside those handlers (below). The pages need JavaScript: htmx swaps parts of a page in place, `app.js` wires the behaviour, the Board's `board.js` keeps it live, and `document.js` keeps a document's latest revision live.

```mermaid
sequenceDiagram
    participant B as Browser
    participant W as web
    participant S as Store
    B->>W: POST /admin/login with token, code and next
    W->>W: Host check, then HTTPS or loopback
    W->>S: web_login checks the token, the code step and the lock
    S-->>W: web session and expiry
    W-->>B: 303 to next, with the session cookie
    B->>W: POST /admin/keys/ci/rotate with the CSRF token
    W->>W: Host check, then the same-origin rule
    W->>S: web_session checks the cookie
    W->>W: CSRF token of that session
    W->>S: rotate_key, then the audit row
    W-->>B: 200 with the new token, shown once
    Note over B,W: a static file under /admin/assets/ is served after the Host check alone, cached for a year and not audited
```

### The link map (0.6.9)

The document page's "Linked documents" section (JD-122) is drawn by the server on each view of the latest revision, with no stored graph. `store::linked` (`Store::document_links`) reads the document's front matter links from `doc_fields` through `db::links` (values in any of its live files that are exactly a live document's ID, and other documents' values naming it, a scan with `value = ? COLLATE BINARY`, no index) and adds the links the Markdown renderer resolved in the file shown (`Rendered::links`, a quick link with the sub-file it named; the Source view renders once for them alone) and, from 0.7.2, the links to it in other live documents' text and comments, read with one query of the links table (`db::incoming_text_links`, below): a wiki link's page name is kept when `find_by_title` resolves it to the document from its source's project (one lookup per name and project), and a sub-file quick link's path or short form is resolved against the document's files and key list as they are now (`Store::link_files`, from the database, read once, only when one names a file; the key list, the one read of the history, only when a one-part path matches no file exactly, once, and a failure to read it is logged and leaves the short form as written), or kept as written. The renderer resolves quick links the same way, asking `Resolver::key_list` at most once per project in a render. Then it builds the graph: one node per other document, its side (links in on the left, out on the right; succession, from `superseded_by`, `previous_plan` and `previous_review`, puts the older document on the left) and its arrow. `web::link_map` decides what the viewer sees of each node (in full, by ID only outside the session's project set, or not at all when archived or missing), groups by type, draws five per group and lists the rest in the group's "+N more" pop-up (150 named in all), and lays out a wide and a narrow drawing that `templates/link_map.html` writes as inline SVG, a media query showing one. Cards and pop-ups are rendered hidden; `app.js` opens and places them. On today's store the section adds under 1.5 ms to most pages (about 4 to 6 ms on a page that names 190 documents in its text), and under 5 ms at ten times the documents.

### The Board's change signal (0.5.5)

**Themes** (0.6.6, JD-105). Every colour token in `app.css` reads a slot variable first, `light-dark(var(--l-<token>, <light>), var(--d-<token>, <dark>))`, with JoeDocs' own colours as the fallbacks. When the server starts, `web::themes::Catalogue::load` reads the bundled palettes (compiled in) and the themes directory's, generates each palette's 27 tokens (`generate.rs`, moving a colour along OKLCH lightness until every pair in `PAIRS` reaches its contrast), checks `admin.web_theme_light` and `admin.web_theme_dark`, and refuses to start on any fault; `joedocs check` runs the same load. One stylesheet, `themes.css`, sets each theme's variables under `:root[data-light="<name>"]` or `:root[data-dark="<name>"]` and is served from memory at a content-hashed path like the static files. Every page from `base.html` names its two themes on `<html>` (`data-light`, `data-dark`): a signed-in user's own choice where it names a theme of its mode, else the server's defaults, carried by the session (`Session::look`) or, without one, by `WebState::default_look`, so an error page has them too. `app.js`'s light or dark choice (`data-theme`) picks which slot shows, as before. A palette file is only read: nothing from it reaches the page but the colours the generator made.

The Board (`web::pages::board`) is a page like the others: the grid is rendered on the server and fetched again whole (`?fragment=1`). What keeps it live is `web::board_signal`. One watcher task per server reads `Store::change_marker`, the history commit the index reflects, every 200 ms, holding the store mutex only for the read. Because the marker is read from the database, a write by any writer moves it: MCP, the admin API, the web interface, or a local `joedocs` command in another process. The watcher runs only while a Board stream is open. It coalesces: the first change after a quiet window is published at once, later ones at most once per `admin.board_refresh_ms`, through a `tokio::sync::watch` channel.

`GET /admin/board/stream` is a Server-Sent Events response that carries only a generation number and a time, never document content. It is checked (same-origin rule, session) and audited once, then runs outside the blocking handlers: it waits on the watch channel, sends a comment line every 15 seconds and checks the session then (ending with `event: expired` once it has lapsed or been revoked), and ends at server shutdown or when the browser goes away. At most 32 streams are open at once (`503 busy` beyond). The page passes the marker its grid was read at (`data-marker`), so a change made between the page and its stream is still announced.

A document page's stream (`GET /admin/documents/{id}/stream`, JD-65) rides the same watcher and the same 32 places. It is checked and audited the same way, and refused for a document that is not live. On each published change it reads that document's revision from the index (`Store::document_info`, no file read) and sends `event: revision` only when the document moved past the revision the page holds, or `event: gone` once it is archived, so a write elsewhere costs the page nothing. The page (`document.js`) then fetches itself again and swaps its content in.

```mermaid
sequenceDiagram
    participant B as Browser
    participant W as web stream
    participant G as watcher
    participant S as Store
    B->>W: GET /admin/board/stream?marker=m1
    W->>S: session check, audit row
    W->>G: subscribe (starts the watcher if none runs)
    loop every 200 ms while a stream is open
        G->>S: change_marker
    end
    G-->>W: generation 1 (a change, coalesced)
    W-->>B: id 1, data "1 <time>"
    B->>W: GET /admin/board?fragment=1 (the page script)
```

Documents are rendered to HTML on the server (`web::markdown`), so the browser never parses Markdown. Raw HTML in a document becomes text, links keep only safe schemes, and every element the renderer writes comes from escaped parts. Mermaid blocks are placeholders that the bundled Pele draws in the page; PlantUML blocks are images: drawn by the server's own `plantuml` command (`admin.use_plantuml_cli`; `web::plantuml` runs it sandboxed, keeps the SVGs in `<state_dir>/cache/plantuml/` by the SHA-1 of the source, and `GET /admin/diagrams/<key>.svg` serves them with a policy of their own), or from the configured PlantUML server. The Content-Security-Policy allows no inline script, so the scripts are the served files: htmx, `app.js`, and on their own pages `board.js` and `filters.js` (the Board's filter parts), `document.js`, `editor.js` (the Markdown editor, 0.7.3) and Pele.

## Write path

Every document change takes the write lock (a file lock in the state directory), checks the index's recorded history head against git `HEAD`, and then runs inside one database transaction: validate, check the file on disk still has the hash the index recorded, write the vault file (undoably), commit to git, record the revision and new head, commit the transaction. Any failure before the git commit undoes the file writes, removes the directories they created, and rolls the transaction back, so a retry starts from the same vault. The same transaction replaces the document's search entries: every front matter value in `doc_fields`, and the title, aliases and body in the FTS5 table `doc_fts`, with the same title text, unstemmed, in `doc_titles` (0.6.8, the same rowid). See [plan.md section 11](plan.md#11-write-path-example-update_document).

A multi-file document's main file keeps the `documents` row; each other file has a `document_files` row (path in the folder, the revision at which it last changed, its hash) and its own search entries (`doc_fields` rows carrying its `file_id`, and a `doc_fts` row with rowid `-id`). Every change to any of its files raises the document's revision, takes the same lock and transaction, checks every file of the document against its recorded hash, and records the files it changed in `revision_files` and in `JoeDocs-File` commit trailers. Adding a file (`Store::create_file`, in `store/files.rs`) leaves the main file untouched.

A rename with `rewrite_links` (`Store::rename_with`, in `store/relink.rs`) finds the files that may link to the old title through the search index (its words in a row in the body), parses each with the same `pulldown-cmark` options the web renderer uses (`document::links`), so links in code spans and fenced blocks are not links, and keeps the links whose page is the old title and that `find_by_title` resolves to the renamed document. It reads and checks every file of each document it will change before writing anything, then writes the rename and every rewritten file under the same lock, transaction and journal, so either all of them land in one commit or none does.

Every change other than create and archive goes through one path (`Store::revise`): it reads the verified file, lets the operation change a draft of the title, type, status, other front matter and body, then writes the result, moving the file if the title or type changed. Rename, move, update, edit, append, front matter changes and restore differ only in how they change the draft.

A project's own files, `<project>/AGENTS.md` and `<project>/ABOUT.md` (0.6.2, `store/project_files.rs`), are not documents and have no rows. A write takes the same lock and head check, compares the vault file with the one the history last committed (a file the history never committed counts as changed), writes it undoably, commits it with only `JoeDocs-Revision` and `JoeDocs-Client` trailers, and records the new history head. The project's revision and each file's last change are read back from the history: one `git log` limited to the registered projects' file paths, kept in memory until the history head or the project list changes. Keeping them out of the database means no migration, and a commit without `JoeDocs-Document` or `JoeDocs-Action` is one every release's `reindex` skips, so 0.6.1 can still open a 0.6.2 store (JD-89 D-01).

**The key list** (0.7.0). Every write that sets or removes front matter keys checks them, inside the same lock and before anything is written, against the merged key list of the document's project: the built-in list, the server's `.joedocs.toml` at the vault root and the project's `<project>/.joedocs.toml`, merged key by key and field by field (`KeyList::merge`). The store keeps each project's merged list, built from the key files as the history last committed them (never from the vault, so a hand edit changes nothing), and builds it again when the history head moves. Only the keys a write sets or removes are checked, so documents written before the list keep working; `documents.front_matter_keys` turns a refusal into a warning in the result, or turns the check off. A key file write is a project-file commit (the server's with its own revision line); MCP has no path to one. `check` runs the same rules over every live file. One rule runs only when a document or file is created, and only for an agent, which the store knows by the write's API key: a key marked `required_from_agents`, such as `planner_model`, must be given, a model as text (0.7.5, `keys::missing_from_agent`). People's writes and `check` never meet it, so older documents and those written in the web interface stay clean.

**Multi-file only** (0.7.0). `new_document` always creates a folder. `serve` calls `upgrade_to_multi_file` after `catch_up`: when a live single-file document is left, it writes a backup with `backup::create` to `<state_dir>/backups/`, then `Store::convert_all` moves every one into its folder in one transaction and one commit (staged in parts, so the path list never outgrows a command line), naming each with `JoeDocs-Converted` and `JoeDocs-Converted-Path` so `reindex` can replay it. A document whose file fails its hash check is skipped and left for `check`.

Every change to `AGENTS.md` opens a notice for its project, which the web interface shows until a signed-in user marks it reviewed. The notice is not stored: it is open while the project revision of the latest `AGENTS.md` change is above the reviewed revision, kept in the `meta` table as `agents_reviewed:<project>` (no migration; `reindex` and backups keep it). Only the web interface's Reviewed action writes it, with the revision the user's page showed, so a change made meanwhile stays open; no MCP tool, command or admin API route can, so an agent cannot hide its own change to the instructions (JD-89 D-04, D-05).

Until 0.5.7 every change also rewrote its project's `INDEX.md`, a generated table of documents. 0.6.0 stopped maintaining it: `serve` at start and `reindex` replace each `INDEX.md` left at a reserved path with a notice, once, through a temporary file created new beside it (named with the process ID, so a file or link already there is never written through) and renamed into place, and never create one (`store/index_file.rs`). A failure only logs a warning. The history still ignores them: the store adds `/*/INDEX.md` and `/*/*/*/INDEX.md` to its `info/exclude`.

**Comments** (0.7.2, `store/comments.rs`). A comment is a file of its document's folder, `~comments/<n>.md`, not a document file: it has a `comments` row (its number, `reply_to`, author name and key or user ID, client, times, hash and removal) and, while live, a `comment_fts` row whose rowid is that row's ID, and no `document_files` row, so file lists, `documents.max_files` and default search never see it. Adding one takes the write lock and head check, numbers it `last_comment_seq + 1`, writes the file through the journal and makes one commit with `JoeDocs-Comment` trailers and no document revision. A folder move (`write_main`) carries the live comment files in its one commit, archiving takes them out of the vault and the search index (the rows stay), and `archive restore` writes them back from the history at the archive commit's parent. `check` knows live comment files and reports one changed or gone as drift, and every write that makes a revision of a document first checks its live comment files against their rows, as it checks the document's files, so no revision commits a comment changed by hand; the store never reads a comment as an approval or an instruction. `Store::resolve_attention` (0.7.6, `store/attention.rs`) holds one write lock over two commits: it checks the flag against the text shown and makes every check of both writes, adds the comment with `resolved_attention` in its front matter (read back from the file by `list_comments`, so there is no column), then removes `attention` in a document revision. In the web interface (`web/pages/comments.rs`) a document with comments has a Comments tab, `/admin/documents/{id}/comments`, each comment anchored `#c<n>`; a signed-in user adds, answers and edits (their own) comments there, and any administrator removes and restores them, through the same store calls as the tools and the admin API, audited as `admin:comments.*`. An edit carries the hash of the comment it showed, so a comment changed since is refused `conflict`. The tab's Restore dialogs show each removed comment's text as it was before its latest removal, read from one pass over the history log for the whole tab (`Store::removed_comment_texts`, matching the `JoeDocs-Comment` and `JoeDocs-Comment-Action: remove` trailers, so a comment moved by a rename is still found) and checked against the comment's hash.

**Editing** (0.7.3, `web/pages/editing.rs`). The web interface writes documents through the same store calls as the MCP tools, as the signed-in user with client `joedocs-web`: the edit page through `Store::update` or `Store::update_file` (body, tags and status in one revision), Create new document through `Store::create`, Revert through `Store::restore_version` with the reason as the summary, and a project's own files through `Store::write_project_file`. Each save carries the revision its page showed, so a change made meanwhile is refused `conflict`, as over MCP. One check, `may_write`, decides who may write: a signed-in user (an admin token's session is refused `user_required`) on a project the session views, whose role there allows writing (below). What a person does on a document opened by its address, in the project set or not, such as resolving its attention flag (0.7.6), asks `may_in_any_set`, the same check without the set. Only the types in `documents.editable_types` may be created and edited. `POST /admin/preview` renders the editor's text through the same functions as the document page, without writing. The routes that carry a whole document read up to MCP's request limit (`Route::body_limit`), every other route 64 KiB. New file (0.7.6) goes through `Store::create_file`. An upload (0.7.6, `web/pages/upload.rs`) is no multipart form: the dialog's script posts the file's text as a field, the server reads its front matter and returns the New document or New file page filled in, and Create is that page's own. The editor (`templates/markdown_editor.html`, `editor.js`) is plain JavaScript over a `<textarea>`: the form posts the text as an ordinary field, and the draft it keeps in `localStorage` never leaves the browser.

**Roles** (0.7.3, `store/roles.rs`, `db/roles.rs`). What a person may do in the web interface and the admin API is decided in one place. Each user has a global role (`users.role`) and may have a role per project (`project_roles`, migration 17); `Store::roles` reads them once per request into `Roles`, which gives the effective role on a project (a global admin's `admin` everywhere, else the project role, else the global role) and answers `allows(project, Capability)` and `sees(project)`. An admin token is a global admin, but the users-only routes refuse it `403 user_required` before any role is asked (`user_api::signed_in_user` for `/admin/v1/me` and `/admin/v1/users`, `users::user_of` and `users::signed_in_user` for the web interface's user pages and its roles forms). Every web route declares what it needs (`Route::need`, an exhaustive match, so a new route does not compile without one) and `checked_route` asks it before the handler runs; within a page, `editing::may` asks the same question for each control, so a control is shown only where it would be allowed. Every admin API route declares its need the same way (`admin_api::Route::need`), checked in `authorized` before the work, with the lists filtered to the visible projects. A project the person cannot see answers as a missing one (`404`), and its documents, comments and links are left out of every list, search, suggestion and link map; any other refusal is `403 role_required`. The rules that keep the roles whole, the last active global admin and a project owner's admin role, are checked in the store, so the web interface, the admin API and the command line share them. A person's changes to themselves (their global or project role, disabling themselves, resetting their authenticator) are refused by `Admin::refuse_self_change` (`store/principal.rs`), which the web interface and the admin API call before the work and before those rules; an admin token and the local commands are not a person, so it lets them through. An admin token reaches it only on `POST /admin/v1/projects/{name}/roles`, so it sets project roles there, and never changes a person's global role, state or authenticator. Roles never reach MCP: keys and their grants decide what an agent may do, unchanged. Sessions stay symmetric secrets (SHA-256 of a random token, HMAC for CSRF), so roles add no cryptography and need no post-quantum change.

**Links in text** (0.7.2, `db/links.rs`). The `doc_links` table (migration 16) holds one row per link in the text of a live file or a live comment: its document, and its sub-file (`file_id`) or comment (`comment_id`, the `comments` row ID) when it is not in the main file; its kind (`wiki`, a wiki link or embed, whose `target` is the page name as written and is resolved when read, so a rename or a new title changes where it points; `id`, a bare document ID; or `quick`, a quick link); the document an ID or quick link names (`target_document`, a link to a comment counting as one to its document); and a sub-file quick link's path or short form as written (`target_file`), resolved when read against the target's files and key list as they are then. One function, `document::links::body_links`, finds the links as the renderer does (code and a link's own text left out), reading the same events (`document::links::visible_events`: hidden `%%comments%%` dropped) with the same highlight split and `#tag` rule (`highlight_parts`, `tag_at`), which the renderer calls from there. The table is written beside the search index, at `db::index_document`, `db::index_file` and `db::index_comment` and their `unindex_` counterparts, so every write that changes a live file's body or a comment changes its rows in the same transaction, archiving drops them, and `reindex` rebuilds them. `db::index_file` also sets `document_files.heading`, the file's first level-1 heading as plain text (`document::links::first_heading`, from the same visible events), which a quick link to the file shows as its label; a heading is the live file's, so a link at an earlier revision shows the heading the file has now. Both are index data only a rebuild fills, so 0.7.2 raised the index format (`db::INDEX_FORMAT`) to 3 and `serve` rebuilds an older index once on its first start.

## Search

`search_documents` parses `query` into a quoted FTS5 expression (so no input is a syntax error) and `filters` into `EXISTS` conditions over `doc_fields`, then runs one SQL query: driven by the FTS5 match when there is text (ranked by `bm25`, title ten times body, with a snippet), otherwise by the documents table, newest first. `"*"` searches every project the key holds a grant on. Each file of a multi-file document is its own search entry: its `doc_fts` row has rowid `-document_files.id` (a main file's is `project_id * 2^32 + seq`), and its `doc_fields` rows carry its `file_id`, so filters test the front matter of the entry that matched and main files and sub-files rank in one query.

## Rebuilding the index

The documents, revisions and search tables are an index of the history: every revision is a commit whose trailers name the document, revision, action and client, and the latest content of each document carries the rest in front matter. A multi-file document's commits also name each file they change in `JoeDocs-File` trailers; the main file is the one at `<project>/<type>/<name>/<name>.md`, so a rebuild tells it from the other files by path, and a commit that changes a path no trailer names cannot be replayed. A rename with `rewrite_links` (`store/relink.rs`) is one commit for several documents: the renamed one is named by the usual trailers, each document whose links it rewrote by `JoeDocs-Relinked` (and its files by `JoeDocs-Relinked-File`), and a rebuild gives each of those a `relink` revision and the paths they name. A key rename (0.7.0) and the conversion of every single-file document work the same way: `JoeDocs-Key-Renamed` names each document a rename changed (a `front_matter` revision each), and `JoeDocs-Converted` with `JoeDocs-Converted-Path` each document converted and its main file's new path (a `convert` revision each); every path the commit changes must belong to a document it names. Key file commits carry no document trailer, so a rebuild skips them. From 0.7.1 a commit that stamps a document's approval provenance (creation, or a change to its main file's status) carries `JoeDocs-Status-Changed: <ID>`, and the rebuild takes the `status_changed_at` and `status_changed_by` columns from the main file at the latest such revision, or leaves them empty: a same-named custom key from before 0.7.1 is never provenance (JD-128 AMD01-D-01). Such a legacy key is kept, not dropped: `store/legacy_keys.rs` refuses every write to a file that holds one, and the key fix renames it `x_<key>` (AMD01-D-02). The same holds for a file's creator: from 0.7.4 a commit that creates a file of a multi-file document with an API key carries `JoeDocs-File-Created-Key: <path>.md`, and the rebuild fills `document_files.created_by_key` (migration 18) only from the file's text at that commit, after checking that the commit adds that file; a `created_by_key` a client wrote in a file under 0.7.3 is never taken for the server's (JD-153 AMD01-D-03). Writes take the key from the row, never from the file's text (`store/file_changes.rs`), so such a value goes at the file's next change, and `check` notes the files that still hold one (`unrecorded_key_ids`, AMD01-D-04). Rebuilt files are inserted in the order they were created, so they get the same row IDs. `joedocs reindex` first refuses a history it cannot read in full: a commit with a `JoeDocs-` trailer or a `JoeDocs-Action` value this build does not know was written by a newer JoeDocs, and rebuilding without it would leave a wrong index, so the rebuild stops before changing anything (`newer_history` in `store/reindex.rs`; `check` reports the same commits). Trailers of other tools are ignored. It then replays `git log` into fresh tables in one transaction, recreates projects missing from the database from front matter, and reports vault files that differ from the history. `serve` runs it on start when the index records another history commit than `HEAD` (a write interrupted between the git commit and the database commit) or another index format (a database from an older build), so writes are never left refused. Then it replaces each `INDEX.md` still in the vault with the notice that it is no longer maintained, and creates none (as described above), before the server listens. Comment commits (`store/comment_replay.rs`) are replayed into their document's comments, and the comment files a folder move, an archive or an unarchive changes are claimed by those revisions; each comment's row is rebuilt from its latest file, in the order the comments were added, so the rows keep their IDs, and `last_comment_seq` is the highest number added.

## Configuration resolution

```mermaid
flowchart TD
    D[Built-in defaults] --> F{Config file found?}
    F -->|"--config / _CONFIG_FILE / XDG / ~/.config / /etc / ./"| M[Merge file values]
    F -->|none| E
    M --> E[Apply __SECTION__KEY env overrides]
    E --> C[Apply CLI flags]
    C --> V{Deserialize into Config}
    V -->|ok| K{Config::validate rules}
    K -->|ok| R[Resolved: config + source per key]
    V -->|error| X[ConfigError naming the file, variable or key]
    K -->|violation| X
```

## Key decisions

- **In-house config resolution.** Precedence, override parsing and provenance are explicit and testable without mutating the process environment, which is `unsafe` in Rust 2024.
- **Every config key has a default.** Defaults define each key's type, which is how environment override strings are parsed.
- **Secrets are separate from config.** They never appear in `config.toml`, overrides or `config show` output.
- **Exit codes follow `sysexits.h`.** `1` when `check` finds problems, `65` for requests the user can fix, `69` when the server cannot listen, `70` for store faults, `74` for output errors, `78` for configuration errors.
- **Git through its command line.** No new crates, and administrators can inspect the history with normal git. The user's git configuration is ignored so hooks and signing cannot interfere.
- **A server-rendered admin web interface.** Askama templates compiled into the binary, htmx for partial updates, native `<dialog>` and invoker commands, and one hand-written script: no Node, WASM or SPA build, the same tests and lints as the rest of the code, and a strict Content-Security-Policy. The pages require JavaScript.
- **Users, and hashing off the lock.** Users sign in with a password and a required TOTP code (JD-36). Passwords are Argon2id at OWASP's minimum, checked through a gate of two outside the store mutex, so a burst of sign-in attempts cannot stall MCP. Every refusal is the same `401`, and a lock per submitted name, real or not, stops new sign-ins only. The last phase checks again what the first one read (the stored password, the session), so a reset or revocation made during the hash wins. Only real users' locks are stored, by user ID; other names are counted in memory under an HMAC whose key never leaves the process, so typed text is never stored and a flood cannot push out a real user's count. Admin tokens are deprecated and kept working until users have replaced them.
- **Web sessions are their own kind.** A browser holds a `jdw_` session in a cookie, never the admin token; the admin API and the web interface each refuse the other's sessions, so a stolen cookie cannot drive the API.
- **Markdown is rendered on the server.** One renderer decides what HTML a document may produce, and it is tested with hostile input; the browser only draws Mermaid diagrams.
- **Skills from the binary, never the vault.** The skills the server serves come from its own build, or from a directory only the server admin can write, checked before start; no API key, however trusted, can change what other agents are told to do. Agents always get the skills of the server they talk to.
- **The history is the source of truth.** The database index can always be rebuilt from it; only projects and API keys need a database backup.
