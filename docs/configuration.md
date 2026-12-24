# Configuration

## Layers

Effective configuration is built from four layers, highest precedence first:

1. CLI flags (only keys that have a flag)
2. Per-key environment overrides: `JOEDOCS__<SECTION>__<KEY>`
3. The selected config file
4. Built-in defaults, so the application runs with no config file

Run `joedocs config show` to see the effective value of every key and which layer supplied it.

## Config file selection

The first source that exists wins; files are never merged.

1. `--config <path>`: error (exit 78) if the file does not exist
2. `JOEDOCS_CONFIG_FILE`: error if the file does not exist; an empty value counts as unset
3. `$XDG_CONFIG_HOME/joedocs/config.toml`: only when `XDG_CONFIG_HOME` is an absolute path
4. `$HOME/.config/joedocs/config.toml`: also on macOS
5. `/etc/joedocs/config.toml`
6. `./config.toml`
7. None found: defaults plus overrides only

Run `joedocs config paths` to see the search order and the selected file.

## Keys

`config.example.toml` lists every key with its default; a test keeps it in sync with the schema.

| Key | Type | Default | Environment override | CLI flag | Description |
| --- | --- | --- | --- | --- | --- |
| `log.level` | string: `error`, `warn`, `info`, `debug`, `trace` | `"info"` | `JOEDOCS__LOG__LEVEL` | `--log-level` | Minimum level written to stderr. Logs are coloured only when stderr is a terminal and `NO_COLOR` is not set. |
| `server.bind` | string: socket address | `"127.0.0.1:8750"` | `JOEDOCS__SERVER__BIND` | | Address and port the MCP server listens on. Use a TLS reverse proxy or Tailscale for remote clients. |
| `server.allowed_hosts` | array of strings: `host` or `host:port` (1 or more) | `["localhost", "127.0.0.1", "::1"]` | `JOEDOCS__SERVER__ALLOWED_HOSTS` | | `Host` header values to accept, which blocks DNS rebinding. Behind a reverse proxy, add the public name, e.g. `docs.example.net`. |
| `server.allowed_origins` | array of strings: `http(s)://host[:port]` | `[]` | `JOEDOCS__SERVER__ALLOWED_ORIGINS` | | `Origin` header values to accept, e.g. `["https://docs.example.net"]`. Requests without `Origin` (CLI and desktop clients) are allowed; any other `Origin` gets `403`. |
| `server.max_document_bytes` | integer (1 or more) | `1048576` | `JOEDOCS__SERVER__MAX_DOCUMENT_BYTES` | | Largest accepted document, front matter included, in bytes. |
| `storage.home` | string: absolute path, or empty | `""` | `JOEDOCS__STORAGE__HOME` | | Content directory (`$JOEDOCS_HOME`) holding `<project>/<type>/*.md`. Empty means not set; commands that need it fail until it is. |
| `storage.state_dir` | string: absolute path, or empty | `""` | `JOEDOCS__STORAGE__STATE_DIR` | | Database and history directory. Empty means `$XDG_DATA_HOME/joedocs` (when `XDG_DATA_HOME` is absolute), else `$HOME/.local/share/joedocs` (macOS too). |
| `documents.types` | array of slugs | `["home", "plans", "ideas", "issues", "reviews", "research", "specs", "notes", "briefs"]` | `JOEDOCS__DOCUMENTS__TYPES` | | Document types; each is a folder under every project. `all` is reserved. `briefs` (0.7.3) is where users write briefs for agents in the web interface. A server that sets its own list keeps it as written: add `"briefs"` to use it. |
| `documents.statuses` | array of slugs | `["draft", "review", "approved", "in-progress", "done", "parked", "superseded", "rejected"]` | `JOEDOCS__DOCUMENTS__STATUSES` | | Allowed values of the `status` front matter key, in the order of the Board's columns and status filter. `in-progress` (0.7.1) is approved work being done, shown in `review`'s colours. `parked` (0.5.3) is work set aside to do something more important first and come back to later; it is not closed. A list set here replaces the default, so repeat every status you want. |
| `documents.default_type` | string | `"home"` | `JOEDOCS__DOCUMENTS__DEFAULT_TYPE` | | Type for new documents that name none; must be in `documents.types`. |
| `documents.default_status` | string | `"draft"` | `JOEDOCS__DOCUMENTS__DEFAULT_STATUS` | | Status for new documents that name none; must be in `documents.statuses`. |
| `documents.index_file` | boolean | `true` | `JOEDOCS__DOCUMENTS__INDEX_FILE` | | **Deprecated, no effect** (0.6.0): JoeDocs no longer maintains `INDEX.md` (see [reference](reference/documents.md#indexmd)). Still accepted, so an older config file still starts the server, but setting it gives a warning (`serve` logs it; `status` and `check` show it). Removed in 1.0. |
| `documents.max_files` | integer (1 or more) | `500` | `JOEDOCS__DOCUMENTS__MAX_FILES` | `200` | Most live sub-files a multi-file document may hold, besides its main file. Creating, writing, moving in or restoring one more (`restore_document_version`, `archive restore`, `document restore-file`) is refused with `invalid_argument`. |
| `documents.closed_statuses` | array of strings | `["done", "rejected", "superseded"]` | `JOEDOCS__DOCUMENTS__CLOSED_STATUSES` | `["done", "rejected"]` | Closed work: the statuses the web interface's Board hides unless the viewer picks them (0.5.5). `approved` (being built) and `parked` are not closed. An empty list uses the default, and a name that is not in `documents.statuses` is ignored: each is a [configuration warning](#configuration-warnings), not a start-up error. The default's names that a server does not list are dropped without a warning. |
| `documents.active_statuses` | array of strings | `["draft", "review", "approved", "in-progress"]` | `JOEDOCS__DOCUMENTS__ACTIVE_STATUSES` | `["draft", "review", "approved", "in-progress", "parked"]` | Active work: the statuses the web interface's Board lights by default, and its **Active only** button (0.7.1). An empty list, or a name that is not in `documents.statuses`, stops the server at start-up, naming the key. The default's names that a server does not list are dropped, so a server with its own statuses still starts; if none is left, the Board lights every status that is not closed, as before 0.7.1. It changes nothing else: the attention light, the Overview's and the project pages' counts and `list_projects` still read `documents.closed_statuses`. |
| `documents.editable_types` | array of strings | `["briefs", "notes"]` | `JOEDOCS__DOCUMENTS__EDITABLE_TYPES` | `["briefs", "notes", "specs"]` | The types whose documents signed-in users may create and edit in the web interface (0.7.3): **New document**, **Edit** and the edit page; every other type is written by agents, and users read it. **Revert to this revision…** is not limited by it: it works on a document of any type. When the key is set, in the config file or by its override, every name must be in `documents.types`, or the server stops at start-up naming the key, even when the list is the default's own. Only the built-in default drops the names a server does not list, so a server whose own `documents.types` has no `briefs` still starts, with `notes` editable. An empty list makes no type editable. |
| `documents.front_matter_keys` | string: `reject`, `warn`, `off` | `"reject"` | `JOEDOCS__DOCUMENTS__FRONT_MATTER_KEYS` | `"warn"` | What a write does with a front matter key the key list does not allow (0.7.0): `reject` refuses it with `invalid_argument` (nothing changes); `warn` accepts it and returns the problems in the result's `warnings`; `off` checks nothing. Only the keys a write sets or removes are checked, and keys starting with `x_` are always allowed unless they are an old name of a listed key. `list_front_matter_keys` lists the keys. |
| `admin.enabled` | boolean | `false` | `JOEDOCS__ADMIN__ENABLED` | `true` | Serve the remote admin API under `/admin/v1/`, so `joedocs` on another machine can run admin commands with an admin token and a TOTP code (see [deployment](deployment.md)). Off by default. |
| `admin.auth_session_lifetime_expiry` | integer | `168` | `JOEDOCS__ADMIN__AUTH_SESSION_LIFETIME_EXPIRY` | `72` | The longest a session lasts, in hours (1 to 8760), however much it is used (0.7.3): opened by `joedocs auth login`, the web sign-in, or the deprecated `joedocs login`. The web session's cookie lives as long. A user then types a new code. |
| `admin.auth_session_idle_expiry` | integer | `24` | `JOEDOCS__ADMIN__AUTH_SESSION_IDLE_EXPIRY` | `8` | How long a session lasts unused, in hours (1 to 8760, and not above `admin.auth_session_lifetime_expiry`, or the server stops at start-up naming both) (0.7.3). Every request a person makes with the session counts as use: pages, forms, filter changes, Refresh, previews, suggestions and admin API calls. What a page does on its own does not, so a page left open still ends: the Board's and a document's live streams, opening them and opening them again after a drop, the Board's refetch after a live change, a reconnect or a failed fetch, and a document page's reload after a change (the page script sends these with the header `X-JoeDocs-Refresh: auto`). A session ends at its lifetime or its idle limit, whichever comes first. |
| `admin.session_hours` | integer | `8` | `JOEDOCS__ADMIN__SESSION_HOURS` | | **Deprecated, no effect** (0.7.3): replaced by `admin.auth_session_lifetime_expiry` and `admin.auth_session_idle_expiry`. Still accepted, whatever its value, so an older config file still starts the server, but setting it gives a warning (`serve` logs it; `status` and `check` show it). Removed in 1.0. |
| `admin.web_ui` | boolean | `false` | `JOEDOCS__ADMIN__WEB_UI` | `true` | Serve the admin web interface under `/admin/`, where an admin signs in with an admin token and a TOTP code. Off by default; needs `admin.enabled = true`. |
| `admin.web_plantuml_url` | string | `""` | `JOEDOCS__ADMIN__WEB_PLANTUML_URL` | `"https://www.plantuml.com/plantuml"` | A PlantUML server that draws PlantUML diagrams in the web interface: `https://`, or `http://` to `localhost`, `127.0.0.1` or `[::1]`, with an optional path. The admin's browser fetches each diagram from it, so **the diagram text is sent to that server**. Empty shows PlantUML diagrams as source. |
| `admin.use_plantuml_cli` | boolean | `false` | `JOEDOCS__ADMIN__USE_PLANTUML_CLI` | `true` | Draw PlantUML diagrams in the web interface on the server, with the `plantuml` command found on the server's `PATH` (0.5.7). No diagram text leaves the server, and it takes precedence over `admin.web_plantuml_url`. Each diagram is drawn once, when a page first shows it, and kept as an SVG in `<state_dir>/cache/plantuml/`, named by the SHA-1 of its source, so a changed diagram is drawn again. The command runs with PlantUML's `SANDBOX` security profile (no `!include` or other file and URL access), a cleared environment, a 10-second limit and at most 2 at once; see [the reference](reference/admin-web-interface.md). When the key is on but no `plantuml` is on `PATH`, `serve` logs a warning and falls back to `admin.web_plantuml_url`, or to showing the source; `joedocs status` shows which mode is in use. A systemd unit's `PATH` must include the directory that holds `plantuml`. The container image has no PlantUML. |
| `admin.device_days` | integer | `30` | `JOEDOCS__ADMIN__DEVICE_DAYS` | `90` | How many days a device credential issued by `joedocs auth login` lasts without use: 1 to 365. After that the user signs in with the password again. |
| `admin.token_login` | boolean | `true` | `JOEDOCS__ADMIN__TOKEN_LOGIN` | `false` | Whether admin tokens (deprecated since 0.5.1) may still be used. When `false`, every request carrying an admin token is refused, on the admin API and the web interface, and the web page shows only the user sign-in. |
| `admin.board_refresh_ms` | integer | `1000` | `JOEDOCS__ADMIN__BOARD_REFRESH_MS` | `2000` | The Board's refresh window, in milliseconds (500 to 10000, 0.5.5): the first change after a quiet window shows at once, then at most one refresh per window, so a burst of changes is one refresh and one audit row. |
| `admin.board_preview_ms` | integer | `2000` | `JOEDOCS__ADMIN__BOARD_PREVIEW_MS` | `0` | How long the pointer rests on a Board card, or keyboard focus stays on its link, before the card's preview opens, in milliseconds (0 to 10000, 0.5.5). `0` turns hover and focus previews off; the card menu still has Preview. |
| `admin.web_text_width` | integer | `100` | `JOEDOCS__ADMIN__WEB_TEXT_WIDTH` | `0` | The longest line of a document's text in the web interface, in characters (`ch`, 40 to 400, 0.6.5): a document's paragraphs, lists, headings and quotes stop there, while its tables, code blocks and diagrams use the page's whole width, so text stays readable when the page is full width. `0` turns the cap off. |
| `admin.web_theme_light` | string | `"joedocs"` | `JOEDOCS__ADMIN__WEB_THEME_LIGHT` | `"catppuccin-latte"` | The web interface's light theme for anyone who has not chosen their own on the Account page (0.6.6): `joedocs`, a bundled light theme (`catppuccin-latte`, `flexoki-light`, `lupine`, `rose-pine`, `white`), or a light theme from the themes directory. A name that is not a light theme stops `serve`, naming the key and the light themes there are; `joedocs check` reports it. See [the reference](reference/admin-web-interface.md#themes). |
| `admin.web_theme_dark` | string | `"joedocs"` | `JOEDOCS__ADMIN__WEB_THEME_DARK` | `"tokyo-night"` | The web interface's dark theme for anyone who has not chosen their own (0.6.6): `joedocs`, a bundled dark theme (`catppuccin`, `gruvbox-material`, `jade-horse`, `nord`, `tokyo-night`), or a dark theme from the themes directory. The same rules as `admin.web_theme_light`. |
| `admin.web_themes_dir` | string: absolute path, or empty | `""` | `JOEDOCS__ADMIN__WEB_THEMES_DIR` | `"/etc/joedocs/themes"` | A directory of theme palettes (0.6.6): each `<name>.css` file in it, in the palette format of [the themes guide](theme.md#5-adding-your-own-theme), is a theme named `<name>`, read when the server starts and on `joedocs check`. Empty means the `themes` directory beside the selected config file (none is needed), and no directory when no config file is in use. A set path that does not exist or is not a directory stops `serve`. So does a bad file, naming the file and the fault; see [the themes guide](theme.md#5-adding-your-own-theme) for the format, an example and its limits. |
| `admin.web_current_key_names` | boolean | `false` | `JOEDOCS__ADMIN__WEB_CURRENT_KEY_NAMES` | `true` | Whether the web interface shows a renamed API key's current name where documents and history record an earlier one (0.6.7). On, the Board and its preview, a document's page, the Documents list and History show the current name with the recorded one kept in view: `new-name (recorded as old-name)` on a document's page and History, and the current name with "Recorded as old-name" as its tooltip on the Board, its preview and the Documents list. A name is matched through the key ID that documents written from 0.6.7 record (`created_by_key`, `updated_by_key`), or else through the key's earlier names, but never when a user or admin token has that name, nor for `admin`, the name admin commands record. The key ID counts only for the revision it was written in: after another file of a multi-file document changes, the list pages name that change's writer. Each such page reads the key names once, so a rename shows on the next page. Off, every page shows names as recorded. Stored documents, the history, search and filters always keep the recorded names. |
| `admin.web_code_highlighting` | boolean | `true` | `JOEDOCS__ADMIN__WEB_CODE_HIGHLIGHTING` | `false` | Whether the web interface colours fenced code blocks that name their language (` ```python `), on a document's page, its print page, its comments, a project's `AGENTS.md` and `ABOUT.md`, and the editor's preview (0.7.3). The server marks such a block `language-<name>`; the browser then loads highlight.js (the common build, 36 languages, vendored and served by JoeDocs; nothing is fetched from elsewhere) the first time a page or a preview has one, and colours a block in a language it knows in the theme's own colours. A block in another language, one with no language, and one over 100 000 characters stay plain. The content security policy is the same either way. Off, no page loads highlight.js and code shows uncoloured, as in 0.7.2. |
| `client.server` | string | `""` | `JOEDOCS__CLIENT__SERVER` | `"https://docs.example.ts.net"` | On a client machine: the server whose admin API `joedocs` uses. When set (or with `--server URL`), `project`, `key`, `archive`, `check`, `reindex`, `status`, `get` and `backup` run on that server after `joedocs login`. Must be `https://`, or `http://` to `localhost`, `127.0.0.1` or `[::1]`. Empty means the local store. |
| `client.user` | string | `""` | `JOEDOCS__CLIENT__USER` | `"alice"` | On a client machine: the user `joedocs auth login` signs in as, and whose device credential admin commands use (or `--user NAME`). A user name: lower-case letters, digits and `-`. Empty means none chosen. |
| `skills.dir` | string: absolute path, or empty | `""` | `JOEDOCS__SKILLS__DIR` | `"/etc/joedocs/skills"` | The server admin's own skills (0.7.4): each `<dir>/<name>/SKILL.md` replaces the built-in skill of that name, or adds a skill, served by `list_skills` and `get_skill` to every connected agent. Read when the server starts and on `joedocs check`. The whole set is refused, and `serve` stops, naming each fault, for: a symbolic link anywhere in it; a directory or file in it that users other than its owner can write; an entry more than 16 levels below it, too deep to check; a directory that is `storage.home` or `storage.state_dir` or inside one; a folder name that is not a skill name (lower-case letters, digits and single hyphens, at most 64 bytes), or is `joedocs-agents` or starts with it; a folder with no `SKILL.md`; front matter without `name` and `description`, or whose `name` is not the folder's; a file over 256 KiB, or a description over 1024 bytes. Every entry is checked, at every level, names starting with `.` included, but only folders whose names do not start with `.` are read as skills; other files are not served. Deleting an override brings the built-in skill back at the next start. Empty means none. See [deployment](deployment.md#skills). |
| `skills.extension` | boolean | `true` | `JOEDOCS__SKILLS__EXTENSION` | `false` | Serve the MCP Skills extension (`io.modelcontextprotocol/skills`, 0.7.4, beta: it follows a draft specification and is outside the stable interfaces), so hosts that support it offer the skills natively. `false` leaves it out; `list_skills` and `get_skill` work either way. |
| `status_workflow.enabled` | boolean | `false` | `JOEDOCS__STATUS_WORKFLOW__ENABLED` | `true` | Turn on the [status workflow](#the-status-workflow) (0.7.1). Off, agents are not held to what is below; the web interface still offers only its transitions (0.7.5). |
| `status_workflow.initial` | array of statuses | `["draft"]` | `JOEDOCS__STATUS_WORKFLOW__INITIAL` | `["draft", "review"]` | The statuses a new document may start in. While enabled it must not be empty. |
| `status_workflow.transitions.<status>` | array of statuses | see [the defaults](#the-status-workflow) | `JOEDOCS__STATUS_WORKFLOW__TRANSITIONS__<STATUS>` | `["review"]` | The statuses a document in `<status>` may change to. A status with no entry, or an empty list, changes to nothing (with the workflow off, one with no entry [offers every other](#the-status-workflow) in the web interface). |
| `status_workflow.types.<type>.initial` | array of statuses | `[]`; `reviews`: `["review", "done"]` | `JOEDOCS__STATUS_WORKFLOW__TYPES__<TYPE>__INITIAL` | `["review"]` | A type's own starting statuses; empty uses `status_workflow.initial`. |
| `status_workflow.types.<type>.transitions.<status>` | array of statuses | see [the defaults](#the-status-workflow) | `JOEDOCS__STATUS_WORKFLOW__TYPES__<TYPE>__TRANSITIONS__<STATUS>` | `["draft", "review"]` | A type's own entry for `<status>`, replacing the global entry for that status only. |

A slug is 1 to 64 characters of `a-z`, `0-9` and `-`, starting with a letter or digit. Lists of slugs must be non-empty and have no duplicates.

### The status workflow

`[status_workflow]` (0.7.1) says which statuses a new document may start in and which statuses each status may change to, for every type and per type. It is off by default.

A type's table replaces only what it lists: its `initial`, when not empty, replaces the global list, and each status it lists under `transitions` replaces the global entry for that status; every other status keeps the global entry. A status that keeps its value is never a change, so it is always allowed. The defaults allow every status change and starting status the bundled agent skills make:

| Status | Global transitions | `issues` | `reviews` | `research` |
| --- | --- | --- | --- | --- |
| `draft` | `review`, `approved`, `rejected`, `parked` | `review`, `done`, `rejected`, `superseded`, `parked` | | `approved`, `parked`, `rejected` |
| `review` | `approved`, `done`, `rejected`, `superseded`, `parked` | `draft`, `done`, `rejected`, `superseded`, `parked` | `done`, `superseded` | |
| `approved` | `in-progress`, `rejected`, `superseded`, `done` | | | `done`, `parked`, `rejected` |
| `in-progress` | `review`, `rejected`, `superseded` | | | |
| `done` | none | `draft`, `review` | `review`, `superseded` | |
| `rejected` | `draft` | `draft`, `review` | | |
| `superseded` | none | `draft`, `review` | | |
| `parked` | `draft`, `review` | `draft`, `review` | | `draft`, `approved` |
| Starting statuses | `draft` | (global) | `review`, `done` | (global) |

An empty cell means the type uses the global entry.

A config file's tables are merged into the defaults key by key, so a file that sets `[status_workflow.transitions] draft = ["review"]` changes only `draft`'s entry. An environment override works for every key the defaults have: `JOEDOCS__STATUS_WORKFLOW__TRANSITIONS__DRAFT='["review"]'`, `JOEDOCS__STATUS_WORKFLOW__TYPES__ISSUES__INITIAL='["review"]'`. The status in a variable's name is written as the status is, so `in-progress`'s variable is `JOEDOCS__STATUS_WORKFLOW__TRANSITIONS__IN-PROGRESS`: a shell cannot set that name with `export`, but `env`, a systemd unit's `Environment=` and `docker run -e` can. A status or type the defaults do not have (`JOEDOCS__STATUS_WORKFLOW__TYPES__PLANS__INITIAL`) is an unknown override: set it in the config file.

These stop the server at start-up, naming the key: a type under `status_workflow.types` that is not in `documents.types`; and, while the workflow is enabled, an empty `status_workflow.initial`, or a status named anywhere in the workflow that is not in `documents.statuses`. While it is off only the shape is checked. The defaults' entries a server cannot use are left out of these checks, since a file cannot remove them: a type's default table, when the server does not list the type, and a status's default entry, when the server does not list the status. So a server with its own types or statuses starts as before; to turn the workflow on there, change the entries that still name a status it does not list (with 0.7.0's statuses, `approved`'s, which names `in-progress`).

While the workflow is on, every write that changes a main file's status follows these rules and needs a reason (its `summary`), and a new document must start in one of its type's starting statuses; the [reference](reference/mcp-tools.md#writing) lists the writes and their refusals. With it off, agents may set any status of the server, without a reason.

**The web interface keeps to the transitions with the workflow on or off** (0.7.5): Change status and the edit page offer only the statuses the document may go to from its current one, and refuse any other (`400`). Change status asks for a reason either way, and is not shown where there is no move, as for a `done` plan. So the transitions here, the defaults or your own, decide what people are offered even if you never turn the workflow on. For example, to let people reopen a `done` document of a type with no entry of its own for it:

```toml
[status_workflow.transitions]
done = ["draft"]
```

While the workflow is off, a status that has no entry, or whose entry names none of `documents.statuses`, offers every other status, so a server with its own statuses can still change them; an empty list means no move. Restoring an earlier version and the status of a new document are not held to the transitions while it is off.

### Configuration warnings

A value that breaks a rule stops the server at start-up, with one exception: `documents.closed_statuses`. An empty list falls back to the default, and a status name that is not in `documents.statuses` is ignored. Each case is a configuration warning: `joedocs serve` logs it at `warn` and still starts, `joedocs check` prints it under "Configuration warnings" and counts it as a problem (exit code 1), and `joedocs status` lists it under "configuration warnings". Over the admin API, `GET /admin/v1/check` includes it in its text and `GET /admin/v1/status` returns it in `config_warnings` (a list of `key: message` strings, empty when there is none). An empty `JOEDOCS__DOCUMENTS__CLOSED_STATUSES` variable is still a start-up error, as for any non-string key; `[]` is the warning case.

## Environment override rules

- Variables start with `JOEDOCS__`; each further `__` separates a table level. Matching after the prefix is case-insensitive.
- Values are parsed as the key's type: strings are taken literally, booleans and numbers use TOML syntax, arrays use TOML inline arrays such as `["a", "b"]`. An integer is accepted for a float key.
- These are startup errors (exit 78) that name the variable: an unknown key, a key that is a whole table, an unparseable value, a value of the wrong type or out of range, and an empty value for a non-string key.
- An override value must be a single TOML value; extra lines are rejected.
- After all layers are applied, rule checks run (for example "`documents.default_type` must be in `documents.types`"). A broken rule is a startup error (exit 78) naming the key and the layer that set it, e.g. `invalid documents.default_type (from env JOEDOCS__DOCUMENTS__DEFAULT_TYPE): "memo" is not one of documents.types`.

## Secrets

Secrets are read from environment variables only and are never part of the config file or overrides. For local development they can live in `.env` (git-ignored); real environment variables take precedence. `config show` reports only whether each secret is set.

| Variable | Required | Description |
| --- | --- | --- |
| `JOEDOCS_ADMIN_TOKEN` | For `login` and remote commands | The admin token (`jda_...`) printed once by `joedocs admin-token create` on the server. Read it from a password manager, for example `JOEDOCS_ADMIN_TOKEN="$(pass show joedocs/admin)" joedocs login`. |

Keep `.env.example` listing every supported secret with a safe placeholder value.
