# Developer guide

## Setup

Install `rustup`, `just` (1.54 or later; CI uses 1.59.0), `git`, `gitleaks`, `actionlint` and `jq` (the tests of `scripts/runner-gate.sh` run it) with your package manager (on macOS: `brew install rustup just git gitleaks actionlint jq`), then run:

```bash
just setup
```

This installs `cargo-nextest`, `cargo-llvm-cov` and `cargo-deny`, normalises `Cargo.lock`, and turns on the git hook in `.githooks/` (`git config core.hooksPath .githooks`). Before each commit the hook runs `just pre-commit`: gitleaks on the staged changes, `cargo fmt --check` and clippy when Rust files or the Cargo manifests are staged, and `actionlint` when workflows are. A clone set up before 0.1.2 used the `pre-commit` framework; run `pre-commit uninstall` there if it is installed, then `just setup`. The history tests run the real `git` from `PATH`, isolated from your own git configuration. `rustup` installs the toolchain pinned in `rust-toolchain.toml` on first use. Commit `Cargo.lock` if `just setup` changed it.

## Workflow

1. Write or update a failing test (TDD).
2. Implement the change.
3. Update the documentation the change affects (see `docs/AGENTS.md`).
4. Run `just ci` and fix anything it reports.

| Command | Purpose |
| --- | --- |
| `just fmt` | Format code. |
| `just lint` | Clippy with warnings as errors. |
| `just test` | Run tests with nextest. |
| `just test-browser` | The page scripts in headless Chrome and Firefox (see Testing); needs chromedriver, geckodriver, Chrome or Chromium, and Firefox. Not part of `just ci`. |
| `just coverage` | Tests under coverage; fails below 80% lines. |
| `just coverage-html` | Browse the coverage report. |
| `just doctest` | Run doc-tests (nextest skips them). |
| `just doc` | Build API docs with warnings as errors. |
| `just deny` | Licences, bans and sources. |
| `just plugin-skills` | Checks that `plugins/joedocs` holds only `.claude-plugin/plugin.json` and `.mcp.json`: from 0.7.4 the server serves the skills from `docs/skills`, so the plugin carries no copies (JD-153 D-02). Part of `just ci`. |
| `just advisories` | RustSec advisories (`cargo deny check advisories`), then npm's for the vendored browser files' packages (`npm audit --package-lock-only`, which installs nothing): its own CI check, not part of `just ci`; an active advisory blocks a production release (see Releasing). |
| `just licence-notices` | The Rust crates' licence notices, `dist/licenses/rust-crates.html`, with `cargo-about` (a release-time tool the release workflow runs; not part of `just ci`). See [Vendored browser files](#vendored-browser-files). |
| `just actionlint` | Lint the GitHub Actions workflows (shellcheck and pyflakes integrations off). |
| `just pre-commit` | The checks the git hook runs before each commit. |
| `just secrets` | Scan git history for secrets: gitleaks' built-in rules plus a `.gitleaks.toml` rule for JoeDocs API keys (checked by `tests/secrets.rs`). |
| `just msrv` | Check the declared MSRV builds (library profile). |
| `just docker-test [port]` | Build a throwaway Compose stack, run the deployment tests against it before and after a restart, then remove it (default port 18750). |
| `just docker-first-run-test [release]` | Check the image's first run without Compose (the sign-in banner, a restart, `JOEDOCS_INITIAL_ADMIN`, a passed-through command) for the source build and for the `release` target built from that GitHub release's musl archive (default 0.7.3), then remove what it made. CI runs it after `docker-test`. |
| `just ci` | Everything above, in CI order. |
| `just release vX.Y.Z [--dry-run]` | Release from a merged `main` (see Each release): checks, asks for the version typed back once, waits for CI on `main`, then signs and pushes the tag, watches the Release run and approves its two deployments on that answer. Jobs no runner picked up are re-run, up to 3 attempts, but for the macOS jobs the workflows let through with a warning (see Each release). `--dry-run` reports every check and prints the commands, changing nothing and never waiting. Not part of `just ci`. |
| `just release-test` | Check `scripts/release.sh` against a fake `gh`, in temporary repositories with a throwaway signing key: the one question, before any waiting, and any other answer to it, waiting for CI, the time limit, `main` moving, re-running jobs no runner picked up, the Release run's re-runs before and after an approval, macOS with no runner on `main` and in the Release run (a release without the macOS archive, and a gate that failed for a job with no runner), the stalled approval gate, including a run that changes while you answer, a run left from an earlier push of the tag, and the two advisory checks, each of which stops it before the tag. Touches no remote. Not part of `just ci`. |

## Testing

- Unit tests sit beside the code and use `MapEnv` and `MemFs` instead of the real environment and filesystem.
- Integration tests in `tests/cli.rs` run the binary with `env_clear()`, a temporary `HOME` and working directory, so your own config files and `.env` cannot affect results.
- Never call `std::env::set_var` or `remove_var`; they are `unsafe` in Rust 2024 and race with parallel tests.
- `tests/store.rs` and `tests/mcp.rs` drive the store and the MCP server in-process against a temporary vault and real git. `tests/common/` holds the shared MCP client helpers.
- `tests/history.rs` covers the phase 4 operations (history, diff, restore, move, edit, append, archive restore, `check`) and checks that each replays identically through `reindex`.
- `tests/search.rs` searches a fixture vault built through the store, and `tests/reindex.rs` checks that rebuilding the index from the history gives the same tables, recovers a lost write or database, and refuses a history it cannot replay.
- `tests/admin_api.rs` drives the admin API over raw HTTP with a `FixedClock` (expiry, lockout) and checks the audit rows; `tests/client.rs` runs the binary as a client of an in-process server on its own thread (the client runs its own runtime), compares remote and local output command by command, and drives the re-login prompt through the library with a scripted `Prompt`. TOTP codes in tests come from the token's secret and the server's clock (`joedocs::totp::code`).
- `tests/browser.rs` runs the web interface's page scripts in real browsers: headless Chrome or Chromium through chromedriver, and headless Firefox through geckodriver. Its WebDriver client (`tests/common/webdriver.rs`) is plain HTTP over `reqwest` and `serde_json`, with no Node, npm or extra crate. Each test starts `joedocs serve` on a temporary store, writes documents over MCP, signs in on the sign-in page with an admin token, and checks the page through scripts it runs there, polling with a time limit rather than sleeping. The tests are ignored by `just test` and `just ci`; `just test-browser` runs them, and needs chromedriver, geckodriver, Chrome or Chromium, and Firefox. The drivers are found in the directories `CHROMEWEBDRIVER` and `GECKOWEBDRIVER` name (as the GitHub runner images set them), then on `PATH`, and each finds its own browser. A driver that exits before reporting its port is started once more; if it still fails, the error holds what it printed and its exit status, or names the time limit when it never reported a port (JD-133). A failing test keeps a screenshot in `target/browser-screenshots/<test>-<browser>.png`. They cover the document text's width after a live update (JD-118, which they fail without its fix); old search suggestions, which a click or ArrowDown then Enter cannot follow while the reply for new text is held back (by wrapping `fetch` in the page), Enter then searching the new text (JD-119); the last status chip of a Board with 13 statuses, whose removal returns the active statuses and says so (JD-120); and that WebDriver's key actions (Enter and Space), a hover and a pointer click reach a button in both browsers; key actions do work in headless Firefox; a wheel turn over a document's right panel (JD-156), for which the Firefox sessions set the preference `remote.events.async.wheel.enabled`, as WebDriver's own wheel events there ignore `overscroll-behavior`; and comments (JD-137): Add new comment… from the Actions menu and posting by keyboard, Reply carrying `reply_to`, the Remove and Restore dialogs (Enter accepts, Escape cancels, focus back on the button), and the Comments tab and a document page with four tabs at 390 px (500 px in Firefox) with no sideways scroll. `DESIGN.md` (Tested) has the full list. Everything else the scripts do, and the look in both themes, at desktop width and at 390 px, is still checked by hand in both browsers ([DESIGN.md](../DESIGN.md)).
- `tests/skills.rs` checks the agent skills in `docs/skills/` against the built-in key list (`src/document/keys_default.toml`): every key of each `yaml` front matter block, at the type and file it is written to (the `PLACES` table: give a new block its place there), must be on the list with a value it allows, and every skill must say it needs JoeDocs 0.7.0, name `list_front_matter_keys` and send no `multifile`. A key added to or renamed in the built-in list is a change to a stable interface: record it in `CHANGELOG.md`, and check the skills that write it.
- `tests/deployment.rs` is a black-box suite for a running server. It is ignored by `just test` and `just ci`; `just docker-test` runs it against Docker Compose, or set `JOEDOCS_TEST_URL`, `JOEDOCS_TEST_TOKEN` and `JOEDOCS_TEST_PROJECT` and run `cargo nextest run --test deployment --run-ignored only` against any server.

## Running with Docker

`compose.yaml` runs `joedocs serve` in a container, with the web interface on. On start, the image's entrypoint (`docker/entrypoint.sh`) runs `joedocs init` (which does nothing once initialised); on a store with no users it creates the user `admin` and prints its one-time password, once (`docker compose logs`); [docker.md](docker.md) describes the published image for users. The vault and the state are bind-mounted from `.local/data` (git-ignored), so they persist across rebuilds and you can inspect them on the host:

```text
.local/data/
├── vault/                Markdown files, one folder per project and type
└── state/
    ├── joedocs.db        SQLite index, projects and API keys
    ├── history.git/      git history (work tree: vault/)
    └── joedocs.lock
```

```bash
just docker-up                   # creates .local/data/{vault,state}, starts the stack as you
docker compose exec joedocs joedocs project add joedocs --key JD --title JoeDocs
docker compose exec joedocs joedocs key create laptop --grant joedocs:write   # last line is the token
claude mcp add --transport http joedocs http://127.0.0.1:8750/mcp \
  --header "Authorization: Bearer jd_..."
docker compose logs --follow
docker compose down              # stops the stack; the data stays in .local/data
```

- The port is published on loopback only: `JOEDOCS_PORT` (default `8750`). `JOEDOCS_LOG_LEVEL` sets the log level.
- Other settings go under `environment:` as `JOEDOCS__SECTION__KEY`, e.g. `JOEDOCS__SERVER__ALLOWED_HOSTS: '["localhost", "127.0.0.1", "docs.example.net"]'`, or mount a file at `/etc/joedocs/config.toml`.
- The server runs as `JOEDOCS_UID:JOEDOCS_GID` (default `1000:1000`; `just docker-up` sets your own), so the files in `.local/data` belong to you. If you run `docker compose up` yourself, create `.local/data/vault` and `.local/data/state` first, or Docker creates them owned by root and the server cannot write.
- `JOEDOCS_DATA` moves the data elsewhere (default `./.local/data`). `just docker-test` uses a temporary directory, so it never touches yours.
- Inspect the data on the host, for example `git --git-dir .local/data/state/history.git log --format='%ad %an | %s'` or `sqlite3 .local/data/state/joedocs.db`. Change it only through JoeDocs while the server runs: files edited by hand are refused for writes until resolved (`joedocs check` explains how).
- To start afresh: `docker compose down && rm -rf .local/data`.
- After an upgrade, `serve` rebuilds the index from the history if the database is from an older build; `docker compose logs` shows the outcome. To rebuild by hand: `docker compose exec joedocs joedocs reindex`.

## Web interface

The admin web interface lives in `src/web/`, with its Askama templates in `templates/` at the repository root (Askama's default directory; Askama's `config` feature, which would let them live elsewhere, depends on the unmaintained `basic-toml`). The templates and the static files in `src/web/assets/` are compiled into the binary; `Cargo.toml` `include`, the `Dockerfile` and `.dockerignore` list `templates/`. There is no Node or WASM build step.

### Editing pages and styles

- **JavaScript is required** (the design rules are in [DESIGN.md](../DESIGN.md)). The web interface needs a browser with JavaScript turned on, and new pages and features may depend on `app.js` and htmx with no fallback. The fallbacks some pages still have (a filter form's button, dialogs opened by invoker commands) may stay, but nothing needs to keep working without scripts, and tests need not check it.
- **Templates** in `templates/` are checked and compiled by `cargo build`; a template error is a compile error. Each page module in `src/web/pages/` owns a `#[derive(Template)]` struct for its template. Askama escapes every value; use `|safe` only for HTML the code wrote itself from escaped parts (the Markdown renderer's output, a rendered fragment).
- **No inline script or style.** The Content-Security-Policy allows no inline script, and no inline style except on pages with a Mermaid diagram. Behaviour goes in `src/web/assets/app.js` as event listeners (never `eval`, `hx-on` or `js:` values); styles go in `app.css`, with colours as the design tokens at its top (`light-dark()` pairs, at least 4.5:1 contrast in both themes). `tests/web.rs` checks every page for one `<h1>`, labelled controls, table headers, image `alt`, and no `style`, `on...` or inline `<script>`.
- **Live filters.** A filter form that applies as it changes carries `hx-get` (its own path), `hx-trigger` (`change, submit` for selects, `input changed delay:300ms, submit` for text), `hx-target="#results"` and `hx-push-url="true"`; its results sit in `<section id="results" data-focus="keep" data-announce="...">`, rendered by their own template (`*_results.html`), which the handler sends alone when `WebRequest::wants_fragment`. The submit button sits in `<div class="filters-apply">`: `app.js` puts `js` on `<html>`, and `.js .filters-apply` hides the button from view but keeps it in the form, so Enter still submits and the button shows again when the keyboard reaches it.
- **Sortable tables.** A table that shows every row is marked `<table data-sortable>`, and each header it sorts by `data-sort` (leave it off action columns). `app.js` turns those headers into buttons that cycle ascending, descending and the server's order, and sets `aria-sort`. A cell sorts by its `data-sort-value` when it has one (give every time cell its RFC 3339 value, empty for "never"), a `.num` column as numbers, and any other cell by its text, with numbers inside compared by value. A paged table sorts on the server instead, with header links (Documents, `src/web/pages/documents.rs`).
- **The Board's script** is `src/web/assets/board.js`, loaded only by the Board (through the `scripts` block of `templates/base.html`, as `pele.global.js` is for documents); `app.js` does not know the Board. Styles that move with the content (`view-transition-name`, popover positions) are set through the CSSOM (`element.style`), which `style-src` does not restrict, never as `style` attributes. Only the cards that moved, changed, came or went are named for a view transition: naming every card is too slow on a large board. `?debug=1` on the Board shows the script's counters.
- **Filter parts** (JD-71) are `src/web/assets/filters.js`, loaded by the Board before `board.js`, by Documents (its whole filter bar, JD-81), by Search and Archive (their whole filter bars, 0.6.3), and by the Users page and a project page's Roles section (their Hide inactive users switch, `templates/filter_parts.html`'s `inactive_switch` macro, JD-148: one line, `.filter-line`, with no chips or Clear all), and the "Filter parts" section of `app.css`: pills, a searchable picker, a switch, segmented controls, and active-filter chips. They work on any `<form data-filter-form>`: a group of checkboxes sits in `[data-filter-group="<name>"]` with `data-filter-label` (its name in a chip) and `data-filter-default` (the values lit by default, comma-separated, or empty when nothing chosen means all; `data-filter-default-label` names that default in words); a picker is `[data-filter-picker]` (with `data-picker-single`, a single choice of radio buttons whose button names the choice and closes on a pick; no page uses it since Archive took several projects in 0.6.3) and pills `[data-filter-pills]` (with `data-pills-all`, and `data-pills-default` and `data-pills-every` in a `data-pills-tools` holder, each hidden while it would change nothing, as the server also draws them); `[data-filter-chips]`, `[data-filter-count]` and `[data-filter-clear]` show the filters in force (Clear all from two chips); any other control inside an element with `data-filter-default` is left out of the query at that value; a checkbox with `role="switch"` shows as a chip when on; a `[data-view-menu]` is a compact button (`data-view-open`, with its text in `data-view-summary`) that opens a popover (`data-view-pop`) of controls, each `[data-view-part]` adding the `data-short` text of its chosen value to the summary (after " · ", or its `data-view-join`). Every part is a native, labelled control (give each an `id` and a `for`, which `tests/web.rs` looks for). A page reads the address to write with `form.joedocsFilters.query()` (one key per name, values comma-separated and each URL-encoded, defaults left out) and listens for the form's `change` and `filters:changed`; the server reads such lists with `WebRequest::query_list`, which splits each raw value on commas before decoding and also accepts repeated keys. The script knows nothing of the Board. On the server, `src/web/pages/filters.rs` builds a group's choices (`group`, with `PILLS_MAX` deciding pills or a picker), reads what the address names (`chosen`, `named`), and refuses an address naming unknown values (`unknown_values`, `unknown_refusal`); `templates/filter_parts.html` holds the picker macro. A page that filters uses both, as the Board and Documents do. A filter form marked `data-filter-address="<default sort> <default dir>"` (Documents, Archive; Search's, the Users page's and the Roles section's are empty, having no order) has `app.js` send its address in the parts' comma form through htmx (`htmx:config:request`), with the order written as its column links write it; reload its results on `filters:changed`; open and shut its panel; and set its View menu from the results' `data-order` after a header's link reloads them.
- **The caption hook** (JD-134), for scripted demos and tests (the showcase uses it; tutorials may later), is `window.JoeDocs.caption` in `app.js`, on every page. An internal hook, not a stable interface; the rule for how it looks and behaves is in [DESIGN.md](../DESIGN.md).
  - `JoeDocs.caption.show(text, options)` shows one caption with `text` (a string) as plain text, replacing any caption shown: that one fades out first (150 ms), and only then is the new one placed, faded in and typed (JD-136 amendment 02), so the two are never seen together; a `show` or `hide` during that fade-out gives the waiting one up, so only the latest `show` appears. Under `prefers-reduced-motion: reduce` it swaps at once. `options` (all optional): `at`, a CSS selector of the element to sit next to, looked up again each time the caption moves; `placement`, `"below"` (the default), `"above"`, `"left"` or `"right"` of it, 8 px away and centred on it; `x` and `y`, fractions from 0 to 1 of the window for the caption's centre, used when `at` is not given. With neither, or when `at` matches nothing, the caption sits at the bottom centre, 24 px above the bottom. It is always kept 8 px inside the window. A bad option (a `placement` not in the list, an `x` or `y` that is not a number from 0 to 1, an `at` the browser refuses as a selector, options that are not an object, a `type` that is not a whole number from 1 to 1000) or a text that is not a string throws a `TypeError` at once and changes nothing.
  - `type` (JD-136), milliseconds per character, types the text one character at a time: the box is laid out at its full size from the start (the rest of the text is in it, `visibility: hidden`, in `.caption-rest`), so it is placed once; a screen reader is given the whole text once, in a visually hidden span, and the typed letters are `aria-hidden`. Under `prefers-reduced-motion: reduce` the whole text shows at once. A new `show` or a `hide` stops the typing.
  - `show` returns a promise that resolves once the text is whole: at once without `type` (or under reduced motion), after about `type` times its length with it, in each case after the fade-out of a caption shown before it, or when a later `show` or `hide` stops the typing or gives it up in the fade-out. A script that measures the caption waits for the promise first: until then the caption may still be the old one. A script waits on it with `await`, or through WebDriver's Execute Script, which waits for a promise it is given: `return JoeDocs.caption.show("Built.", { at: "#card-PA-2", type: 45 })`.
  - `JoeDocs.caption.hide()` fades the caption out and removes it; with none shown it does nothing.
  - While shown, it moves with its element on a resize, a scroll and any change to the page (a `MutationObserver`, whose callback runs before a view transition takes its picture, so it moves with the Board's cards). In a view transition its old picture is hidden and its new one has no fade (`::view-transition-old(joedocs-caption)` and `::view-transition-new(joedocs-caption)` in `app.css`), so it is never cross-faded. Call it from the browser's console, or through WebDriver's Execute Script, as `tests/browser.rs` and `examples/board_drive_showcase.rs` do: `JoeDocs.caption.show("Built.", { at: "#card-PA-2", placement: "right" })`.
- **The document page's script** is `src/web/assets/document.js`, loaded only on a document's latest revision, whose page wrapper (`data-doc-page`) carries `data-live` and `data-revision`. After it swaps a new revision in, it fires `joedocs:swapped` on the wrapper, and `app.js` draws the diagrams, sets up sorting and the Files panel's folds there, as after an htmx swap.
- **What the browser keeps.** `localStorage`: the theme (`joedocs-theme`) and the remembered Board and Documents views (`joedocs-board-view`, `joedocs-documents-view`, the view's own keys of the address, copied as written so comma-separated lists keep their commas), kept by `app.js`; the Board's script reports a change with a `joedocs:view-changed` event. `sessionStorage`: the Files panel's folds per document (`joedocs-files-<ID>`). From 0.7.3, `editor.js` keeps each Markdown form's unsent text in `localStorage` as a draft, under `joedocs-draft:v2:<user>:<form action>` (with `?reply_to=` for a reply, `?file=` for a file, `?project=<name>` on the create page) as JSON `{"v":2,"text","base","at"}` (and `"project"` on the create page, `"sent"`, the ID of the send that marked it, which the form also sends as `draft_sent` and the result page's address carries as `sent`), `base` the revision or hash the text was written against; `app.js` removes it when the page a save lands on carries `data-draft-done` and `data-draft-sent` and the draft's `sent` is that ID, and every one of them at sign-out. A value in another form is removed, never shown. Every access is wrapped, so a browser that refuses storage still works. Nothing else is stored: no tokens or session data.
- **The Markdown editor** (JD-141) is `templates/markdown_editor.html`, included by every form that takes Markdown, with its `Editor` value built in `src/web/pages/editing.rs` (`Editor::new`, then `.of_document()` so the preview renders as that document's page, `.optional()` for a text area that may be empty, `.unfocused()` when another field takes the focus), and `src/web/assets/editor.js`, loaded only by those pages. A page that hosts it is dispatched through `editor_page` in `src/web/pages/mod.rs`, which gives it the policy the preview's diagrams need. The form carries `data-max-bytes` (its route's limit) and a `data-too-long` alert, so `app.js` refuses an oversize form before sending it; a route that carries a whole document is listed in `Route::carries_content` and reads up to MCP's request limit. A write from the web interface checks `may_write` first.
- **Dialogs** open with invoker commands (`commandfor` and `command="show-modal"`) and close with a `formmethod="dialog"` button, so they work without JavaScript. A dialog the server sends open (a refused form's, or Fix front matter keys) is pinned to the viewport (`dialog[open]:not(:modal)` in `app.css`) until `app.js` makes it modal, so its `autofocus` never scrolls the page.
- **Routes.** A new route is added to `Route` in `src/web/mod.rs` with its audit tool (the matching admin API operation), and to the route table in that module's documentation; a test requests every route in the table and checks its audit row. Every route but the sign-in page needs a session by default.
- **Static files** are served under `/admin/assets/<hash>/<name>`; the hash changes with the content, so browsers never keep an old copy.
- **Icons.** The icons come from the maintainer's JoeDocs icon set (0.7.1). `src/web/assets/favicon.svg` is the maintainer's, copied in as it is: a 512 × 512 view box with a transparent background, for browsers that draw an SVG at any size. `favicon.ico` (16, 32 and 48 pixels, transparent) is drawn from that SVG, not taken from the set (whose ICO has a white background), with `rsvg-convert` (librsvg) and ImageMagick, which are needed only to redraw it, not to build. After changing the SVG:

  ```bash
  cd src/web/assets && t=$(mktemp -d)
  for n in 16 32 48; do rsvg-convert -w $n -h $n favicon.svg -o $t/$n.png; done
  magick $t/16.png $t/32.png $t/48.png favicon.ico
  ```

  `apple-touch-icon.png` (180 × 180, opaque, square corners, because phones round them) is the set's file as it is. To change the icon, replace the SVG and the touch icon from a new set, redraw the ICO, and update the comments on `Urls` in `src/web/assets.rs`; the hashed URLs change with the bytes. The set's Android icons, `android-chrome-192x192.png` and `android-chrome-512x512.png`, are in `src/web/assets/android/` as they are, for the web app manifest (0.7.5), which `Generated::manifest` in `src/web/assets.rs` makes when the server starts, with the icons' hashed addresses and the default light theme's colours. The set's 16 and 32 pixel PNGs (the ICO holds those sizes) and its `site.webmanifest` are not copied.
- **Trying it.** `just scratch-server` (see [Scratch server](#scratch-server)). By hand: `JOEDOCS__ADMIN__ENABLED=true JOEDOCS__ADMIN__WEB_UI=true cargo run -- serve` with a scratch `JOEDOCS__STORAGE__HOME` and `JOEDOCS__STORAGE__STATE_DIR`, a user from `cargo run -- user create dev` on the same store (its one-time password is the last line), then `http://127.0.0.1:8750/admin/`, where the first sign-in sets up TOTP.

### Scratch server

`just scratch-server` runs a throwaway server from the working tree, for trying the web interface in other browsers and on phones before a release:

```bash
just scratch-server                  # build, then serve until Ctrl-C
just scratch-server fresh            # wipe the scratch store first
just scratch-server --port 8761 --https-port 8444 --no-tailscale
```

- **The store** is `.local/scratch` (git-ignored), kept between runs. The first run fills it with sample data over MCP (`examples/scratch_seed.rs`): projects `demo`, with more than one page of documents in every type and status, diagrams, revisions, a multi-file backlog and an archived document, plans at each stage of a build for the Board's marks (0.7.1: being built, fixing amendment 02, built, built after amendment 01), and its own `AGENTS.md` (two revisions, so the Project page, its history and diffs, and the `AGENTS.md` notice have something to show) and `ABOUT.md`, a key file with the project key `team` for `specs`, and its fields (Git origin, Agent profile and owner `dev`), written with the command line before the MCP seed; and `sandbox`. Last comes a plan with comments (0.7.2, JD-137), "Delivery plan - Comments sample": a question and its reply, an edited comment, one removed and one removed then restored, which the script does with `joedocs comment remove` and `restore` (only an administrator removes a comment); then a brief (0.7.3, JD-141), "Faster search on phones", to edit in the browser. `SCRATCH_ONLY=comments` (or `links`, `quicklinks`, `briefs`) with `SCRATCH_MCP_URL` and `SCRATCH_TOKEN` runs `cargo run --example scratch_seed` for that part alone, to add it to a store seeded earlier; it prints the two comment IDs to remove. It also creates user `dev` and prints its one-time password once. The first sign-in sets a password and an authenticator; later runs keep both, and print how to reset them. `fresh` deletes `.local/scratch` and starts over.
- **Diagrams:** PlantUML diagrams are drawn by the `plantuml` command on `PATH` (`admin.use_plantuml_cli`), so no diagram text leaves the machine. Without it, the server logs a warning and shows them as source.
- **Key names:** `admin.web_current_key_names` is on, so renaming a key (`JOEDOCS_CONFIG_FILE=.local/scratch/config.toml target/debug/joedocs key rename NAME NEW_NAME`) shows its new name, with the recorded one, on the pages of what it wrote.
- **On this machine:** `http://127.0.0.1:8760/admin/` (`--port` changes it; `8750`, the default `server.bind`, is refused, as is a port in use).
- **On a phone:** signing in needs HTTPS off loopback, so, unless `--no-tailscale` is given, the script adds a `tailscale serve` entry on port `8443` (`--https-port`) and prints `https://<machine>.<tailnet>.ts.net:8443/admin/`. The phone needs the Tailscale app on the same tailnet. The entry is removed when the server stops, also after Ctrl-C or an error; if one is ever left, `tailscale serve --https=8443 off` removes it. On Linux, if `tailscale serve` is refused, allow your user once with `sudo tailscale set --operator=$USER`; the script never uses `sudo`. A port that Tailscale already serves is refused.
- **A proxy of your own** (Caddy, for example) can point at the loopback address. List the names it passes as `Host` in `SCRATCH_ALLOWED_HOSTS` (comma-separated), or the server answers `403`: `SCRATCH_ALLOWED_HOSTS=scratch.example.net just scratch-server`.
- **The status workflow** (0.7.1) is off, as on a new server. `SCRATCH_STATUS_WORKFLOW=on just scratch-server` turns it on for that run (after any first-run seeding, which writes statuses the workflow would refuse), so the rules can be tried, over MCP (a signed-in user's **Change status** offers the same valid moves with it off); it is off again on the next run without it.
- **Another store:** `SCRATCH_DIR=.local/<name> just scratch-server` serves a store that another script created directly under `.local/`, with the same addresses and options. The script only serves such a store: it refuses one that has not been seeded, `fresh`, a symbolic link, and any path outside `.local/`. Only `.local/scratch` is ever wiped by it.
- **It never touches real data:** every `joedocs` command it runs uses `.local/scratch/config.toml` (rewritten on each run) and none of your `JOEDOCS_*` variables. It also runs in the store directory, so a `.env` where you start the script is not read (one inside the store directory is refused). The live server, the Docker stack's `.local/data` and your own configuration are left alone. The seeding key's token is never printed or written down.
- **One run per store:** each run locks its store for as long as it runs, with `.local/<store>.lock` (`.local/scratch.lock` here), a symbolic link naming the script's process ID. A second run on the same store, `fresh` included, stops before it checks, wipes or builds anything: `... is in use by process N (a serve or a reset of it); stop it first`. A lock whose process has ended (after `kill -9`, a crash or a reboot) is taken over, with a notice. If the refusal names a process that is not a serve or a reset (a reboot can give its number to another program), remove the lock file it names. Anything else at the lock path, a directory included, is refused with the path to remove.
- **Stopping it** with Ctrl-C is the normal end: the script and `just` exit with status 0 (the recipe's `[continue]` attribute, `just` 1.54 or later). Closing its terminal stops it the same way. Ctrl-C during the build or the seeding exits with 130. Every way of stopping releases the lock.
- The script is bash, for Linux and macOS (`tailscale` from `PATH`, or the macOS app), and needs `curl`.

### Driving the Board

`just board-drive` plays the part of busy agents against a running scratch server, so the Board (0.5.5) can be watched, demonstrated and checked on other devices:

```bash
just scratch-server                  # in one terminal
just board-drive                     # in another, with /admin/board open
DRIVE_PAUSE_MS=5000 just board-drive # slower, for a demo
DRIVE_PAUSE_MS=0 just board-drive    # wait for a keystroke before each step
just board-drive --port 8761         # a scratch server on another port
```

- **What it does,** over MCP as an agent would (`examples/board_drive.rs`), in about 40 seconds: a plan is drafted, lit for approval (`attention`), reviewed and approved; a builder picks it up (`implementation_status: in-progress`, the 🏗️ mark with its `current_step`) and works through STEP-01 to STEP-03; ten sample documents move from draft to review in about two seconds, and back; an issue arrives in `sandbox`, lit; the build completes and the plan is closed; the issue is archived, then restored by a local `joedocs archive restore`, a write from another process. Each step prints one line.
- **The pause** between steps is `DRIVE_PAUSE_MS` milliseconds (default 3000). `DRIVE_PAUSE_MS=0` (or `00`: the value is read as a base-10 number) waits for a keystroke instead, after a prompt naming the next step, so you can talk over a demo or hold a frame; any key will do, with no Enter. It needs a terminal, and stops before writing anything without one. The script puts the terminal back as it was when it ends, Ctrl-C included.
- **Its key** is `board-drive`, with write on `demo` and `sandbox`: created on the first run and rotated on each later one. The token stays in the script's shell; it is never printed or written down.
- **Another store:** `SCRATCH_DIR=/path/to/store just board-drive` drives a server using that scratch store (its `config.toml` and a seeded store), for example a copy of `.local/scratch`. A relative path is taken from the directory the command runs in, which is the repository root under `just`.
- **`?debug=1`** on the Board shows the page script's counters (events, refreshes, transitions and skipped ones, latency, frames over 50 ms): developer use only.

#### The showcase

`just board-drive-showcase` stages the Board for recording the README media: a store of its own in `.local/showcase` (git-ignored), with three projects and four agents on two machines, kept apart from `.local/scratch`. The play opens its own browser window, signed in as the user `demo`, and shows a caption next to the card each beat is about, typed one character at a time, through the caption hook (above).

```bash
just board-drive-showcase reset   # wipe .local/showcase and create it again
just board-drive-showcase serve   # serve it on port 8770, and over Tailscale on HTTPS port 8444 (--no-tailscale, --https-port N)
just board-drive-showcase         # in another terminal: open Chrome on the Board, then play on a key, once per reset
just board-drive-showcase --browser firefox   # the same in Firefox
DRIVE_PAUSE_MS=0 just board-drive-showcase   # also wait for a keystroke before each beat
```

- **`reset`** creates the projects `project-a`, `project-b` and `project-c` (card IDs `PA`, `PB`, `PC`), and four API keys, each with write on the three projects: `laptop-claude`, `laptop-opencode`, `mac-claude` and `mac-codex`. It then writes three background documents in `project-b` (by `laptop-opencode`, as the MCP client `opencode`) and three in `project-c` (by `mac-codex`, as `codex`), always with the same content, so a fresh store always gets the same IDs. It also creates the user `demo`, whom the play's browser signs in as; its one-time password is never printed, and each play gives `demo` a new one. It refuses to run while a serve or another reset of the store runs (each holds the store's lock, `.local/showcase.lock`, from before it checks or builds anything until it ends), or while something answers on the port given or on the one `serve` last used (a `joedocs serve` of the store started by hand). An interrupted reset leaves a store that `serve` refuses until the next reset (which picks up where it stopped).
- **Replays** (JD-136). A store plays once. A play on a played store refuses with the steps in one message: "This store has been played. To play again: stop the showcase server (Ctrl-C in its terminal), then just board-drive-showcase reset, then just board-drive-showcase serve, then just board-drive-showcase". On a terminal, `reset` offers to do the first step: when the store's lock is held by this store's own showcase server (a process of yours running `scripts/scratch-server.sh` from this repository with `SCRATCH_DIR` this store, as `serve` starts it, read from `/proc` on Linux and `ps -E` on macOS), it asks "The showcase server (process N) is using the store: stop it and reset? [y/N]". On `y` it sends that process and the `joedocs serve` it runs SIGTERM (the server ends as on Ctrl-C, its Tailscale entry removed), waits up to 10 seconds for the lock to go, resets, and ends with "serve it again with: just board-drive-showcase serve". Any other answer, a lock held by anything else, or no terminal (standard input not a terminal) keeps the refusal above; nothing else is ever stopped.
- **`dev` is kept across resets** once it has set up an authenticator: reset moves the old store to `.local/showcase.old`, copies `dev`'s row of the users table (password hash and authenticator; not its sessions or devices) into the new store's database, and removes the old store once the new one is complete. After a reset, sign in again with the same password and a code: no new setup. The row goes from database to database and is never printed. The copy knows the table's columns as migration 0010 left it (`web_ui_config` included, so `dev` keeps its web interface settings; JD-135). The first reset, a `dev` that has not finished its first sign-in, or a users table of another shape than the copy knows (after a database migration, until the copy is updated), gives a new `dev` and prints its one-time password, with the reason; for a table of another shape the reason names only the columns missing or extra.
- **`serve`** runs `just scratch-server` on this store (`SCRATCH_DIR=.local/showcase`), on port 8770 and Tailscale HTTPS port 8444, so it can run beside the scratch server (8760 and 8443), with the status workflow on (`SCRATCH_STATUS_WORKFLOW=on`): every status change the play makes is checked against the default transitions and gives its reason, which the document's history shows; `--port N` changes the first for every command, `--https-port N` the second. One server per store: `serve` refuses while another serve or a reset of the store runs (it holds the store's lock, `.local/showcase.lock`, as `just scratch-server` does), and while the port it last used answers, which catches a `joedocs serve` of the store started by hand.
- **The browser.** Playing (no argument) starts `chromedriver` (or `geckodriver`, with `--browser firefox`; both as for `just test-browser`), opens a visible window, signs in as `demo` through the first sign-in's setup page (a password it makes and an authenticator code from `joedocs::totp`, kept in memory, never printed), and opens the Board. It sizes the window so the page is exactly 1920 × 1080 CSS pixels and prints the size it got. On a tiling window manager that cannot work while the window is tiled: on Hyprland the play finds its window (`hyprctl`), says so, and waits; float the window (focus it and press Super+T), press a key, and the play sizes the floating window itself, through Hyprland alone (the browser's own resize, which Hyprland applies late, over its own, is left out), and checks it is all on the screen. It waits for each resize to settle before it measures (the page reads the same twice, 150 ms apart, and Hyprland reports the window where it was asked to be; 3 s at most), as a resize is still moving after a fixed wait with Hyprland's window animations on; within 8 CSS pixels of the size it steps the window one logical pixel at a time (one is less than a CSS pixel at a scale of 1.25), up to 6 either side and 24 resizes in all, and prints each try on one line ("fit, try 2: ... asked for 2280 x 1385, got 2280 x 1385, the page is 1920 x 1080"). It asks for another key only when the window is tiled, has no room where it is, or no size gives the exact page (JD-136 amendment 01). It never moves the window (JD-136): it keeps the top-left corner where you put it (for a screen recorder's region, say), putting it back after each resize, as Hyprland resizes a floating window about its centre. When the size the page needs would run the window off the screen from where it is, the play says how far to move it ("move it left by 15 and up by 5") and waits for a key. Elsewhere, a page of another size is printed with the same advice; `q` stops. Nothing sizes or moves the window once the start prompt shows. On a high-density screen the page takes more screen pixels (2850 × 1603 at a scale of 1.25 with large text, a window of 2280 × 1385 of the screen's 2304 × 1440 logical pixels in Chrome), so the screen must hold that, and the window's top-left must leave room for it.
- **Start and end keys.** With the Board shown, the play waits: "start your recorder, then press a key to play". Then it runs the flow below, a caption beside the card at each cue; after the last beat, once the last caption is fully typed, it holds 4 seconds and is hidden, the play prints its time from the start key to the end of the hold and the typing speed, and checks that every card is in view with no scrolling. A key then closes the browser and its driver; Ctrl-C or an error closes them too. Keys are single keystrokes on a terminal (the next byte from a pipe).
- **The flow** runs one feature from idea to done, one beat at a time, each written over MCP by the key named for it, so every card shows its agent as the last writer, and every status change with its reason:
  1. `mac-claude` drafts the idea PA-1 "Offline sync for field notes", puts it to you (`review`, lit "Waiting for your decision") and records your acceptance (`approved`). Caption: "An agent drafts an idea and puts it to you. You accept it."
  2. `laptop-claude` drafts the plan PA-2 from it and puts it to you (lit "Waiting for your approval"), while `mac-codex` drafts another plan, PB-4, in `project-b`. Captions: "Another agent, on another machine, plans it. You approve the plan." and "Meanwhile, a third agent drafts a plan in another project."
  3. PA-2 is approved, and PB-4 goes to review, lit.
  4. `mac-claude` builds PA-2: In Progress with 🏗️ STEP-01, then STEP-02 to STEP-05; then Review, 🏗️ built, lit "Build complete: waiting for your review". Captions: "The builder takes the plan: In Progress, step by step." and "Built. The plan waits for your review."
  5. `laptop-claude` adds amendment 01 (`amendments/01-retry-on-flaky-network`), lit "Amendment 01 waiting for your approval", then approves it and moves PA-2 back to Approved. Caption: "You ask for one more change: amendment 01. You approve it."
  6. `mac-claude` builds the amendment: In Progress, fixing (01), then Review, built (01), lit "Amendment 01 built: waiting for your sign-off". Captions: "The builder makes the change: fixing (01)." and "Built again, after amendment 01. It waits for your sign-off."
  7. `laptop-claude` signs PA-2 off and closes PA-1 (`done`), and `mac-codex`'s PB-4 is rejected. Caption: "You sign it off: the plan and its idea are done. The other plan is rejected."

  Meanwhile `laptop-opencode` changes three documents in `project-b`.
- **Typed captions and timing** (JD-136). Each caption is typed at 50 ms a character (`TYPE_MS` in the example: the slowest from 50 down to 40 ms at which a play stays within 58 seconds in Chrome and in Firefox at the default pause), through the hook's `type`. A caption, once fully typed, stays at least 1.5 seconds before the next replaces it: the beat that brings the next cue's card waits for that, so no card moves on before its caption is read; the last holds 4 seconds once typed. The play prints when each caption is typed and how long each was held, and says so if a cue ever replaces one before it was fully typed. At the default pause (2500 ms) the play takes about 56 seconds from the start key to the end of the hold (55.6 s in Chrome and 56.7 s in Firefox, the latter with screenshots, when this was written); a shorter `DRIVE_PAUSE_MS` shortens it, though no beat comes before the caption before it has been read. `DRIVE_PAUSE_MS=0` waits for a keystroke before each beat, after a prompt naming it, as for `just board-drive`. A second play refuses to start until the next reset.
- **The Board** the play opens, and the address it prints at the start, select every status the flow uses, closed ones included, and a row per project, so done and rejected cards stay in view: `http://127.0.0.1:8770/admin/board?status=draft&status=review&status=approved&status=in-progress&status=done&status=rejected&group=project`.
- **Screenshots:** `SHOWCASE_SCREENSHOTS=<folder> just board-drive-showcase` saves the page a second after each caption is fully typed and at the end (`cue-1-chrome.png` and so on), and prints any card a caption covers, to check the captions' places after a change.
- **The agents' logs:** each beat line also goes to `.local/showcase/agents/<key>.log`, with the local time of day (this machine's offset from UTC, from `date +%z`). The four `tail -F` commands it prints give a terminal per agent beside the Board; start them before the play if you like, as `-F` waits for the files.
- **Kept apart from real data** as `just scratch-server` is: every `joedocs` command uses the showcase's config, none of your `JOEDOCS_*` variables and no `.env`.
- **Secrets:** the keys' tokens and `demo`'s one-time password stay in the script's shell, and `demo`'s password and authenticator secret in the play's memory; none is printed or written down.

##### Recording the master and the GIF versions

1. In one terminal: `just board-drive-showcase reset`, then `just board-drive-showcase serve`. In another: `just board-drive-showcase` (or `--browser firefox`), and float the window if asked.
2. When it waits for the start key, start your screen recorder on the browser window, or on its page area only (the 1920 × 1080 CSS pixels below the address bar; on Omarchy, its screen recording with a region; on macOS, Shift-Command-5 with a selection), then press the key in the play's terminal. Stop the recorder after the last caption has gone, then press a key to close the browser.
3. Keep the recording, as it is, as the master, in `.local/showcase/recordings/` (git-ignored) or a folder of your own; the GIFs are made from it directly. Then find what to cut:
   - **The crop.** If the recording holds more than the page (the browser's tab and address bars, a window border), find the page's edges in one frame (`ffmpeg -ss 10 -i master.mp4 -frames:v 1 frame.png`): the first row below the address bar's bottom line, and any border column at the sides. The page is 16:9, so its height is about its width × 9 / 16. The master of 2026-12-13 (2278 × 1412, with the bars) is cropped with `crop=2275:1281:1:131`: 131 rows of bars at the top, the window's border in one column at the left and two at the right.
   - **The trim.** A still stretch before the play or after the last caption has gone shows in `ffmpeg -i master.mp4 -vf "crop=W:H:X:Y,freezedetect=n=0.0005:d=0.3" -an -f null - 2>&1 | grep freeze_`; cut it with `-ss <start>` and `-t <length>` before `-i` in the commands below. Keep the last caption's 4-second hold: it is part of the play. The master of 2026-12-13 needed none (it starts on the first beat and ends as the last caption fades).
4. Make the GIF versions at 1920 (or the master's width, if less), 1280 and 960 wide, 10 frames a second, 64 colours, each with its own palette, and compare their sizes:

   ```bash
   cd .local/showcase/recordings
   crop=2275:1281:1:131   # the page area of your master (step 3)
   for w in 1920 1280 960; do
       ffmpeg -y -i master.mp4 -filter_complex "[0:v]crop=$crop,fps=10,scale=$w:-2:flags=lanczos,split[a][b];[a]palettegen=max_colors=64:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle" "board-$w.gif"
   done
   ls -l board-*.gif
   ```

   The README shows the 1280-wide version, which must be at most 8 MB (the maintainer's choice, 2026-12-13: 1280 wide, 10 frames a second, 64 colours; from the master of 2026-12-13 it is 6.1 MB, against 11.7 MB at 1920 and 3.8 MB at 960). Look at a few of its frames first (`ffmpeg -ss 20 -i board-1280.gif -frames:v 1 frame.png`): the captions readable, nothing of the browser's bars left. Then copy it to `docs/media/board.gif` (not in the crate package); the master and the other versions stay out of the repository.

### Vendored browser files

**The Rust crates' licence notices** (0.7.4, JD-153 D-01) ship with every release as `licenses/rust-crates.html` in each archive and `/usr/share/doc/joedocs/licenses/rust-crates.html` in the images: the licence of every crate compiled into `joedocs` for the release targets, made at release time by [cargo-about](https://github.com/EmbarkStudios/cargo-about) from `Cargo.lock`, `about.toml` and the template `about.hbs`, with any `NOTICE` file a crate ships added after. Nothing is committed, so a Dependabot pull request changes nothing here. `just licence-notices` makes it locally in `dist/licenses/` (git-ignored); it needs `cargo-about` (`cargo install --locked cargo-about --version 0.9.2 --features cli`, the version the release workflow pins; without `--features cli` it installs no command) and `python3`, and is not part of `just ci`. cargo-about fails on a licence `about.toml` does not accept; `about.toml`'s `accepted` list is kept equal to `deny.toml`'s `[licenses] allow` and its `targets` to the release workflow's, which `tests/licence_notices.rs` checks in `just ci`.

Third-party browser files sit in `src/web/assets/vendor/`, unmodified, each with its licence text beside it. Those texts ship with every release, with the theme palettes' notices (`src/web/themes/palettes/*.LICENSE`): in each archive's `licenses/` (the palettes' in `licenses/themes/`) and in the images' `/usr/share/doc/joedocs/licenses/`, which `scripts/image-smoke-test.sh` checks. Their npm packages are declared at exact versions in the root `package.json` (private, no scripts; nothing is installed or built from it) and pinned in `package-lock.json`, so GitHub's Dependabot alerts and `npm audit` (in `just advisories`) watch them, and Dependabot proposes new versions. `src/web/assets/vendor/vendored.toml` records each file's package, version and SHA-256, and `vendored_browser_files_match_their_manifest_and_lockfile` in `tests/web.rs` (part of `just ci`) checks the files, the manifest, `package.json` and the lockfile agree, so a Dependabot pull request stays red until the file itself is updated.

To update one: set the new version in `package.json` (and `highlight.js` with `@highlightjs/cdn-assets`), run `npm install --package-lock-only --ignore-scripts`, download the package's tarball from the npm registry, check it against the lockfile's `integrity` value, copy the file and its licence unmodified, then update `vendored.toml` and this table, and run `just advisories`. `package.json` and `package-lock.json` are not in the published crate.

| File | Version | Source | SHA-256 | Licence |
| --- | --- | --- | --- | --- |
| `htmx.min.js` | htmx 4.0.2 | `dist/htmx.min.js` from <https://registry.npmjs.org/htmx.org/-/htmx.org-4.0.2.tgz> (integrity `sha512-rt+yUQwgQXLhpMZQZmT97vP9wiThqfTyxsPy60WntlQHKyS0o4uBCbcdNWOTh6n5LCCPuI8WYSQedP1K7xaQlQ==`) | `fd25ba3fe5e44768756f23862a6daa4f928192199a121e825e882e719bc8aabd` | 0BSD, `htmx.LICENSE` |
| `pele.global.js` | Pele 1.13.0 (Mermaid diagrams) | `dist/pele.global.js` from <https://registry.npmjs.org/pele/-/pele-1.13.0.tgz> (integrity `sha512-Ie8UKY9x00MsuR3jO6AzUwzK2Z6MIV3Tf4EDdITiuk8Uaz8K7g0R082WqsqNaSU8DdgkrRvZThzhit83mi/uiw==`) | `0b0a46c57a5a6971670c09f5ec4066705bd78505f90fd11adf6260325efa0910` | MIT, with the Lucide ISC notice, `pele.LICENSE` |
| `highlight.min.js` | highlight.js 11.13.0, the common build (code highlighting; 36 languages) | `highlight.min.js` from <https://registry.npmjs.org/@highlightjs/cdn-assets/-/cdn-assets-11.13.0.tgz> (integrity `sha512-MLjGCvvXhQmBPuCFA0UWl7FGwL8mAsHASG6XJ2PdEq2ZGy/bVwEZRejnUIWzvfbtxUFR0ULNYU0jaw6pHjYJPg==`); advisories are filed against `highlight.js` 11.13.0, declared beside it | `06304a5de1d3fa5b5d4029e6036b083d061e9f023f27e1ee9cc03a504fa92aba` | BSD-3-Clause, `highlight.LICENSE` |

## Running as a service

Running JoeDocs as a systemd or `brew services` service, reaching it from other machines, and operating it are in the [deployment guide](deployment.md). When you change `src/systemd.rs`, check the rendered unit with `cargo run -- systemd install --dry-run` (and `--system --run-as USER`).

## Debugging

- `cargo run -- --log-level debug` writes debug logs to stderr.
- `cargo run -- config show` explains where every config value came from.
- `cargo run -- config paths` shows which config file was picked.
- `cargo run -- reindex` rebuilds the database index from the history and lists vault files that differ from it.
- `cargo run -- check` reports drift between the vault, the history and the index without changing anything, and says how to resolve it.

## CI

CI runs on GitHub Actions ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml)) for pushes to `main` and for pull requests:

- `just ci` on Ubuntu and macOS, with full git history (for the gitleaks scan) and `NEXTEST_PROFILE=ci`; the JUnit report is uploaded as an artifact.
- `just ci result` (job `result`), after both: [`scripts/runner-gate.sh`](../scripts/runner-gate.sh) reads the run's jobs and passes when `just ci (ubuntu-24.04)` passed and `just ci (macos-15)` passed or had no runner, which gives a warning. GitHub's macOS arm64 runners are often short: a job no hosted runner takes is cancelled after about 15 minutes, with no step run and no runner named (the annotation says "The job was not acquired by Runner of type hosted"). A macOS job that ran and failed fails the check. The `main` ruleset requires `just ci result`, `just ci (ubuntu-24.04)` and `just docker-test`, not `just ci (macos-15)`, so a pull request can merge while no macOS runner is free. macOS is optional for a release too (see Releasing).
- `just docker-test`, which builds the image and runs the deployment tests against it, then `just docker-first-run-test`, which checks the image's first run without Compose.
- `just test-browser` (job `browser`), with the Chrome, Firefox, chromedriver and geckodriver of the `ubuntu-24.04` runner image, whose versions it prints first. A failing test's screenshots are uploaded as the `browser-screenshots` artifact.

The advisory check runs on its own, in [`.github/workflows/advisories.yml`](../.github/workflows/advisories.yml) (job `RustSec and npm advisories`, `just advisories`, with Node set up for `npm audit`), on pushes to `main`, pull requests, daily and by hand. It is not one of the checks `main` requires, so an advisory does not block a merge; it shows red while one is active, and blocks a production release.

The same workflow runs as a reusable workflow (`workflow_call`) from [`.github/workflows/release.yml`](../.github/workflows/release.yml) on every release tag, before anything is published (see Releasing).

Actions are pinned to commit SHAs and tools to exact versions (the `TOOLS`, `GITLEAKS_VERSION` and `ACTIONLINT_VERSION` variables, with gitleaks and actionlint checksums per platform). Keep the tool versions in step with what `just setup` installs locally. Dependabot proposes weekly updates for actions, crates, the vendored browser files' npm packages (`package.json`) and the Dockerfile's runtime base (`debian:trixie-slim`, pinned by digest; the build stage's `rust` image follows `rust-toolchain.toml` and is left out); every proposal runs CI, including `cargo deny`.

## Releasing

Versions number the command line, the configuration and the MCP tools; the Rust library in the crate is internal. A published version can never be replaced (only yanked), so check before publishing.

Pushing a signed tag runs [`.github/workflows/release.yml`](../.github/workflows/release.yml): a `vX.Y.Z` tag makes a production release, a `vX.Y.Z-<pre>` tag (such as `v0.5.6-dev`) a GitHub pre-release (see Pre-releases). It checks the tag, then runs the full CI gate and the advisory check on the tagged commit and, alongside them, builds the release binaries: Linux x86_64 and aarch64 (static, musl) and macOS Apple silicon. Each is checked (`--version`, and on Linux no shared libraries) and kept as a workflow artifact. Then the `Release gate` job ([`scripts/runner-gate.sh`](../scripts/runner-gate.sh), as `just ci result` is) checks that all of that passed. macOS is optional (the maintainer's decision, 2026-12-23): macOS CI and the macOS binary may have had no runner, each with a warning, while a macOS job that ran and failed still stops the release. Without the binary, the release goes out without its archive, its notes say so, and [`.github/workflows/release-macos-archive.yml`](../.github/workflows/release-macos-archive.yml) adds it later (see When the release fails). Everything that publishes needs the gate. For a production release, the workflow then waits for approval in the `release` environment, publishes to crates.io with Trusted Publishing (no stored token), and asks the Homebrew tap to bump the formula. Last, it creates the GitHub release from the CHANGELOG section, with the three `joedocs-X.Y.Z-<target>.tar.gz` archives (two, when the gate let the macOS one through), their `SHA256SUMS`, and a build-provenance attestation for each archive. The binaries are built by [`scripts/release-archive.sh`](../scripts/release-archive.sh). Then, after a second approval in the `release` environment, it publishes the container images (see Container images). Release builds use no cache.

### One-time setup

1. **crates.io:** in the `joedocs` crate's Settings → Trusted Publishing, add a GitHub publisher: owner `joelee`, repository `joedocs-mcp`, workflow `release.yml`, environment `release`. After the first automated release, revoke the old `cargo login` token on crates.io.
2. **GitHub environment:** Settings → Environments → `release`, with yourself as required reviewer and deployments limited to `v*` tags.
3. **Homebrew tap:** finish the tap's setup ([`docs-release.md`](https://github.com/joelee/homebrew-oss/blob/main/docs-release.md), parts 1 and 2), then add to this repository the variable `TAP_BOT_CLIENT_ID` (the App's client ID, shown on its settings page) and, in the `release` environment, the secret `TAP_BOT_PRIVATE_KEY`. Without them the release still publishes, and the tap's daily check picks up the new version.
4. **Signing key:** release tags are signed (`git tag -s`), so git needs a signing key (`user.signingkey`, GPG or SSH with `gpg.format`), and the public key must be on your GitHub account, because the workflow refuses a tag that GitHub does not report as verified.
5. **Container registries,** before the first release that publishes images:
   - **Docker Hub:** create an access token (Account settings → Personal access tokens) with Read & Write access to `joeworks/joedocs` (create the repository first if it does not exist). In the `release` environment, add the secret `DOCKERHUB_TOKEN` (the token) and the variable `DOCKERHUB_USERNAME` (the Docker Hub user the token belongs to). Without them, `image-publish` fails before it builds, naming what is missing; the GitHub release is already out by then, so rerun only that job once they are set.
   - **GHCR:** nothing to store; the job pushes with the workflow's `GITHUB_TOKEN` (`packages: write`). A new GHCR package is private, so **after the first push**, open the package (your profile → Packages → `joedocs`), and in Package settings change the visibility to Public and connect it to the `joedocs-mcp` repository.

### Each release

No production release while a RustSec or npm advisory is active: `just advisories` (`cargo deny check advisories`, then `npm audit --package-lock-only` for the vendored browser files' packages) must pass with `ignore = []` in `deny.toml`. If it reports an advisory, of any kind (`unmaintained` included), do not release, and do not ignore the advisory or narrow the check: file an issue, and wait for or make a fixed dependency (see `AGENTS.md`, Security). Meanwhile the work can go out as a pre-release (below). The release workflow enforces this: for a `vX.Y.Z` tag its advisory check (both audits) fails before anything is published, and so does an audit that could not run; a pre-release lists RustSec and GitHub (`GHSA-`) advisories alike. `just release` runs both audits before tagging.

1. On a release branch, move the `Unreleased` entries in `CHANGELOG.md` under `## [X.Y.Z] - YYYY-MM-DD` (the day you will tag, in UTC: `just release` refuses another day's date and names the line to change), add the compare links at the bottom, and set `version` in `Cargo.toml`. On the same branch, move `just docker-first-run-test`'s default release to the newest published one (`justfile`, `scripts/docker-first-run-test.sh` and its line in the recipe table above), so the `release` target is tested against a real archive; there is no separate pull request for it after a release. Also set the release in the `README.md` install commands (`V=X.Y.Z` and the `joeworks/joedocs:X.Y.Z` image), and bring its Roadmap in step.
2. Check what would be published and that it builds on its own:

   ```bash
   cargo package --list --locked          # only src/, Cargo.*, README, LICENSE, CHANGELOG, config.example.toml
   cargo publish --dry-run --locked       # builds the packaged sources
   cargo install --path . --locked --root /tmp/joedocs-release && /tmp/joedocs-release/bin/joedocs --version
   ```

3. Run `just ci`, open a pull request, and merge it once CI passes. An agent may push the branch and open the pull request once you have reviewed and approved the work; the merge is yours (`AGENTS.md`, Release roles).
4. Dry-run the release workflow, from `main` or, before merging, from the pushed release branch. It runs the checks, CI, the binary builds and `cargo publish --dry-run`, and never publishes, releases or attests. Do this whenever the workflow changed:

   ```bash
   gh workflow run release.yml -f dry_run=true                 # from main
   gh workflow run release.yml --ref <branch> -f dry_run=true  # from a branch
   ```

5. From `main`, in your own terminal (yours: an agent never tags), dry-run the release, then run it:

   ```bash
   git switch main
   just release vX.Y.Z --dry-run      # every check, and the commands it would run; changes nothing
   just release vX.Y.Z
   ```

   `scripts/release.sh` needs `git`, `gh` (signed in as a reviewer of the `release` environment), `curl`, `cargo-deny`, `npm` and your signing key. First its quick checks: it stops at the first problem, naming the step and the reason, unless:
   - the argument is `vX.Y.Z` (a pre-release is tagged by hand, below);
   - the tree is clean and `main` fast-forwards to `origin/main` (it pulls);
   - `Cargo.toml`'s `version` is `X.Y.Z`, and `CHANGELOG.md` has `## [X.Y.Z] - <today, UTC>` (otherwise it names the line to change);
   - `just docker-first-run-test`'s default release is the newest version on crates.io before this one;
   - the tag exists neither here nor on `origin`;
   - `X.Y.Z` is not on crates.io;
   - `cargo deny check advisories` and `npm audit --package-lock-only` pass (`just advisories`).

   Then it asks once, before it waits for anything (0.7.6): it shows the version, the commit and what your answer covers, and you type `X.Y.Z` back. That answer approves the whole release: the signed tag, the crates.io publish and the container images. Anything else stops it with nothing tagged. After it you can leave the run alone, but for your signing key, which may still ask for its passphrase when the tag is made. Every check below still stops the release; run `just release vX.Y.Z` again after one, and it asks again.

   Next, CI must have succeeded on `origin/main`'s head commit. Right after a merge it waits up to 5 minutes for the run to appear, then, while the run is queued or in progress, prints its link and waits for it, up to an hour per attempt (then it stops, saying to run `just release vX.Y.Z` again when it passes). When the run fails only because jobs had no runner (no step run, no runner named, as when no `macos-15` runner is free), it re-runs the failed jobs (`gh run rerun <run-id> --failed`), saying which and the attempt, up to 3 attempts in all; a job that ran and failed is named by the run's conclusion and link, to fix on `main`. When `just ci (macos-15)` alone had no runner (`just ci result` let it through), it re-runs nothing and goes on with a warning, as macOS is optional. Once CI passes it reads `origin/main` again, and stops if another merge landed meanwhile, so the tag is on the commit CI checked. `--dry-run` looks once and never waits or re-runs.

   Then, if neither `origin/main` nor your checkout moved during the wait (it stops otherwise), it signs the tag on the commit CI checked, by its hash (`git tag -s vX.Y.Z <commit> -m "JoeDocs X.Y.Z"`), checks it with `git tag -v`, pushes it, and watches the Release run: the run of that commit, so a run left from an earlier push of the same tag name is never taken for it. When the run waits for the `release` environment, which it does only once its `Release gate` has passed, the script shows the run and approves on your answer: first the publish, and later, after the GitHub release, the container images (`image-publish`). It stops at a third wait for the environment, which the run should not have. Until the first approval nothing is published, so when the run ends because jobs had no runner it re-runs them, as for CI (up to 3 attempts), including when the `Release gate` failed only for them (a Linux job's, since the gate lets the macOS ones through); after an approval it re-runs nothing. When the gate let the macOS binary or macOS CI through with no runner, the script approves as usual, takes a run that ends with only those jobs unsuccessful as released, with a warning, and, for the binary, prints the command that adds its archive later. It reads the approvals from GitHub, so one made in the Actions tab counts too. If a job had no runner while the run waits for the approval (the image build runs beside the publish), the run cannot end by itself, so it stops, approving nothing. If, before the first approval, the approval gate itself stalls for 5 minutes (GitHub's `release` deployment for the publish job waits, the job has no runner, and there is nothing to approve, as 0.6.7's did for 15 minutes), it shows the run's link and asks you to type `cancel`: it then reads the run again and, if nothing changed while you answered, cancels it and re-runs its jobs that had no runner, as above, and approves when the run asks (if the run was approved, asks for the approval, has a runner, moved to another attempt or cannot be read, it cancels nothing and watches on); anything else stops it with the commands to run by hand, cancelling and approving nothing, and so does a stall on the last attempt, when no re-run is left; and if 5 polls in a row fail to read the run's state, jobs, approvals or pending deployments (any of them), it stops with the run's link. Otherwise it stops if a job fails or is cancelled, and never deletes or moves a pushed tag (see When the release fails). Last, it checks crates.io, the GitHub release's three archives (two without the macOS one) and `SHA256SUMS`, and the tap's pull request, and prints what is left: the container images, the backlog items, the issues and the plan.
6. Check the result (the recipe has checked the first three):
   - the version on crates.io;
   - the GitHub release, with the three archives and `SHA256SUMS`, checked with `gh release download vX.Y.Z -p '*' -D /tmp/jd-X.Y.Z && (cd /tmp/jd-X.Y.Z && shasum -a 256 -c SHA256SUMS)` and `gh attestation verify /tmp/jd-X.Y.Z/joedocs-X.Y.Z-<target>.tar.gz -R joelee/joedocs-mcp`;
   - the tap's `joedocs X.Y.Z` pull request, which merges by itself once the tap's tests pass;
   - the container images, as in Container images.

Without the recipe, step 5 by hand:

```bash
git tag -s vX.Y.Z -m "JoeDocs X.Y.Z"
git tag -v vX.Y.Z                  # check the signature before pushing
git push origin vX.Y.Z
```

then, in the Actions tab, open the Release run and approve the `release` deployment once the checks and CI pass, and after the GitHub release approve the second `release` deployment, for `image-publish` (the container images). An agent may approve both once you have pushed the tag, after checking the tag's signature and that the checks, CI and advisory check passed (`AGENTS.md`, Release roles).

### When the release fails

- **Before publishing** (a check, CI, a binary build, or the approval was rejected): nothing was published. Fix the problem on `main`, then move the tag: `git tag -d vX.Y.Z`, `git push origin :refs/tags/vX.Y.Z`, and tag and push again.
  - If a job was cancelled or failed because no runner was available, or for another GitHub fault rather than the code, nothing needs fixing and the tag stays. `just release` re-runs jobs that had no runner by itself, before the first approval and up to 3 attempts; past that, or for another fault, rerun the failed jobs (`gh run rerun <run-id> --failed`, or **Re-run failed jobs** on the run's page). That reruns the cancelled job and the jobs after it, and nothing publishes without the `release` approvals. Such a job has no steps, and its annotations name the runner (for example "The job was not acquired by Runner of type hosted", as 0.6.2's macOS arm64 binary was).
  - If the release went out without the macOS archive (the `Release gate` let the macOS binary through with no runner, and the release notes say the archive is to follow), add it when macOS runners are free: `gh workflow run release-macos-archive.yml -R joelee/joedocs-mcp --ref vX.Y.Z`, then approve its `release` deployment. Run on the tag, it uses the workflow and the code as they are there. It checks the tag (signed, on `main`, matching `Cargo.toml`) and that the release lacks the archive, builds it on macOS with `scripts/release-archive.sh`, then, after the approval, checks the release's archives against its `SHA256SUMS`, adds the new archive's line (every other line unchanged), makes its attestation, uploads the archive and the new `SHA256SUMS`, and takes the note out of the release notes. If it has no runner either, run it again later. Homebrew and `cargo binstall` build from source on a Mac meanwhile.
  - If `just release` stopped because a job had no runner while the run waited for the `release` approval, reject the deployment (or cancel the run) in the Actions tab, rerun the failed jobs, and approve the deployments there when the run asks again.
  - If `just release` stopped at a stalled approval gate (you did not type `cancel`), nothing was published or approved: cancel the run (`gh run cancel <run-id>`), rerun its failed jobs (`gh run rerun <run-id> --failed`), and approve the deployments in the Actions tab when the run asks.
- **After publishing:** the version is on crates.io and cannot be replaced, so never rerun the Publish job: `cargo publish` fails for a version that already exists.
  - If the GitHub release failed (including its checksums or attestations), rerun only the GitHub release job: it takes the binaries from the run's artifacts. Creating the release by hand (below) leaves out the binaries.
  - If `image-publish` failed (for example the Docker Hub credentials were missing), rerun only that job; the tags it pushes are the same each time.
  - If `image-publish` failed at "Check the pushed amd64 image is the tested one", its tags are already pushed, but no attestation was made for them. Rerun only that job: it builds, smoke-tests and pushes the same tags again, and checks again. If it fails again, the pushed images are not the tested ones: investigate before announcing the release.
  - If the Homebrew dispatch failed, the tap's daily check bumps the formula by itself; to bump it now, run `gh workflow run bump-formula.yml -R joelee/homebrew-oss -f formula=joedocs -f version=X.Y.Z`.
  - Fix anything else forward with a new patch version.

### Pre-releases

While a release is held back, for example by an advisory, its work can be shared as a pre-release: a version with a SemVer pre-release part in `Cargo.toml` (`X.Y.Z-dev`, `X.Y.Z-rc.1`), and a `## [X.Y.Z-dev] - YYYY-MM-DD` changelog section that says why it is not a release. A pre-release is not for production use, and goes to GitHub only, never crates.io or Homebrew.

Merge it to `main` and tag it as in Each release (`git tag -s vX.Y.Z-dev -m "JoeDocs X.Y.Z-dev"`, then `git tag -v` and push). The release workflow runs the checks, CI and the binary builds, and its advisory check reports any active advisory without failing. After approval in the `release` environment it creates a GitHub release marked **Pre-release**, never Latest, with the three archives, `SHA256SUMS` and the attestations, and after the second approval its container images, tagged with the exact version only (`X.Y.Z-rc.1`), never `X.Y` or `latest`. Its notes are the changelog section, then an "Active RustSec advisories" list with a link to each advisory, and "Not for production use." When the release goes ahead, set the version to `X.Y.Z` and rename and date the section.

### Container images

The `image` job builds the Dockerfile's `release` target from the run's Linux musl binaries (nothing is compiled for the image) and smoke-tests the amd64 image: the licence notices under `/usr/share/doc/joedocs/` (the Rust crates', which the image takes from the x86_64 archive, among them), then, with no volumes, healthy and the first-run banner. It runs in dry runs too, where it also builds both platforms without pushing. Both jobs run the same smoke test, `scripts/image-smoke-test.sh`. On a tag push, `image-publish` runs after the GitHub release. It checks the binaries against the release's `SHA256SUMS`, then builds the amd64 image and smoke-tests it again, so the image it pushes is a tested one, not the `image` job's earlier build. It then pushes `linux/amd64` and `linux/arm64` from the same builder, which reuses the tested amd64 layers. After the push, `scripts/image-layers-match.sh` checks that the pushed amd64 layers are the tested ones, before the GitHub attestation. It pushes to `docker.io/joeworks/joedocs` and `ghcr.io/joelee/joedocs`, with BuildKit SBOM and provenance attestations, and a GitHub build-provenance attestation of the image digest, stored with the GHCR image. Tags:

| Release | Tags |
| --- | --- |
| Pre-release `vX.Y.Z-<pre>` | `X.Y.Z-<pre>` only |
| Production `vX.Y.Z` | `X.Y.Z`, `X.Y`, `latest` |

A production image is a production release, so it waits on the same advisory gate: `image-publish` needs the GitHub release, which a production release creates only after the crates.io publish. Images are built only at release tags, never on a schedule; the runtime base's Dependabot updates reach images at the next release.

After a release, check the images (the digest is in `image-publish`'s summary):

```bash
docker pull joeworks/joedocs:X.Y.Z && docker pull ghcr.io/joelee/joedocs:X.Y.Z
docker run --rm joeworks/joedocs:X.Y.Z joedocs --version
docker buildx imagetools inspect joeworks/joedocs:X.Y.Z   # linux/amd64, linux/arm64, and an attestation manifest each
docker buildx imagetools inspect ghcr.io/joelee/joedocs:X.Y.Z --format '{{json .Provenance}}' | head -c 300
gh attestation verify oci://ghcr.io/joelee/joedocs:X.Y.Z --repo joelee/joedocs-mcp
```

For a production release, also check that `latest` and `X.Y` point at the same digest as `X.Y.Z` (`docker buildx imagetools inspect joeworks/joedocs:latest`).

### Releasing by hand

The same rule applies: no production release by hand while `cargo deny check advisories` fails. If the workflow cannot be used, publish from an up-to-date `main` with a crates.io token from `cargo login` (scope `publish-update`, limited to the `joedocs` crate, with an expiry date; never commit it):

```bash
cargo publish --locked
git tag -s vX.Y.Z -m "JoeDocs X.Y.Z"
git tag -v vX.Y.Z
git push origin vX.Y.Z
gh release create vX.Y.Z --title "JoeDocs X.Y.Z" \
  --notes-file <(awk -v heading="## [X.Y.Z]" 'index($0, heading) == 1 { found = 1; next } /^## \[/ { found = 0 } found' CHANGELOG.md)
gh workflow run bump-formula.yml -R joelee/homebrew-oss -f formula=joedocs -f version=X.Y.Z
```

Pushing the tag also starts the release workflow; reject its `release` deployment, since the crate is already published. A release made by hand has no binaries and no container images.
