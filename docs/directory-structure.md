# Directory structure

```text
.
├── .github/
│   ├── workflows/ci.yml    just ci on Linux, just docker-test and just docker-first-run-test, just test-browser; the README's badge
│   ├── workflows/macos.yml  just ci on macOS for main's newest commit, daily until it has passed and by hand; nothing waits for it
│   ├── workflows/release.yml  Signed vX.Y.Z tag: checks, CI and binaries, the Release gate, approval, crates.io, tap, GitHub release with binaries, container images
│   ├── workflows/release-macos-archive.yml  Run on a release's tag: builds the macOS archive a release went out without and adds it, after approval
│   ├── workflows/advisories.yml  just advisories (RustSec and npm) on pushes to main, pull requests and daily
│   └── dependabot.yml      Weekly action, crate, npm (the vendored browser files) and Docker base update proposals
├── AGENTS.md               Instructions for coding agents
├── CLAUDE.md               Imports AGENTS.md for Claude Code
├── DESIGN.md               Design rules for the admin web interface (JavaScript required, Chrome and Firefox, filter parts)
├── Dockerfile              Image: a source build (`local`, the default) or a release's binary (`release`), on debian-slim with git
├── docker/entrypoint.sh    The image's entrypoint: init, the first user and its sign-in banner, then serve
├── compose.yaml            Local server; data bind-mounted from .local/data (git-ignored)
├── .dockerignore           Sends only LICENSE, Cargo.toml, Cargo.lock, src/, templates/, dist/linux/ and docker/ to the build
├── CHANGELOG.md            Keep a Changelog
├── Cargo.toml              Manifest, MSRV, lint levels
├── Cargo.lock              Committed; CI uses --locked
├── LICENSE                 Apache License 2.0
├── README.md
├── clippy.toml             Test allowances for restriction lints
├── config.example.toml     Every config key with its default (checked by a test)
├── package.json            The vendored browser files' npm packages at their exact versions, for Dependabot and npm audit: private, no scripts, nothing installed or built, not in the crate
├── package-lock.json       Their lockfile, which npm audit --package-lock-only reads
├── deny.toml               cargo-deny: advisories, licences, bans, sources
├── about.toml              cargo-about: the licences it accepts (deny.toml's allow list) and the release targets
├── about.hbs               The template of the Rust crates' licence notices, dist/licenses/rust-crates.html
├── justfile                Local and CI entry points
├── scripts/scratch-server.sh  just scratch-server: a throwaway server from the working tree, kept in .local/scratch (git-ignored)
├── scripts/board-drive.sh     just board-drive: a scripted run of agent writes against a scratch server, the Board's demo
├── scripts/board-drive-showcase.sh  just board-drive-showcase: the Board showcase on its own store, .local/showcase (git-ignored)
├── scripts/scratch-lib.sh     Shell functions the scratch scripts share (sourced)
├── scripts/docker-first-run-test.sh  just docker-first-run-test: the image's first run without Compose
├── scripts/licence-notices.sh  just licence-notices and the release workflow: the Rust crates' licence notices with cargo-about, NOTICE files added
├── scripts/image-smoke-test.sh  The release workflow's smoke test of a built image: version, licence notices, health, banner (image, image-publish)
├── scripts/image-layers-match.sh  image-publish: the pushed amd64 layers are the smoke-tested ones
├── scripts/runner-gate.sh     The Release gate: a run's named jobs passed, or got no runner where that is allowed (a warning)
├── scripts/release-archive.sh  The release workflows: builds, checks and packages one target's archive
├── scripts/release.sh         just release vX.Y.Z: checks, asks for the version typed back once, waits for CI, signs and pushes the tag, watches the Release run and approves it on that answer (--dry-run changes nothing)
├── scripts/sign-release.sh  just sign-release vX.Y.Z: checks a published release, signs its SHA256SUMS and uploads the signature (--dry-run changes nothing)
├── .claude-plugin/marketplace.json  Claude Code plugin marketplace catalog (/plugin marketplace add)
├── plugins/joedocs/        The Claude Code plugin: .claude-plugin/plugin.json and .mcp.json only (the server serves the skills; just plugin-skills checks)
├── examples/scratch_seed.rs   The scratch server's sample data, written over MCP (not published)
├── examples/scratch/approver.rs  The sample's person, who approves and answers questions through the web interface (a module of scratch_seed.rs, not an example)
├── examples/scratch/questions.rs  The sample documents with questions, with answers in every status, and with answers to finish later (a module of scratch_seed.rs, not an example)
├── examples/board_drive.rs    The writes just board-drive makes, over MCP (not published)
├── examples/board_drive_showcase.rs  The showcase's agents and their writes, over MCP, and its reset's copy of dev (not published)
├── examples/common/drive.rs   The MCP client and pauses the drive examples share (a module, not an example)
├── rust-toolchain.toml     Pinned toolchain and components
├── .config/nextest.toml    Test runner profiles (default, ci)
├── .env.example            Supported secret variables with placeholders
├── .gitleaks.toml          Secret-scan rules and allowlists
├── .githooks/pre-commit    Git hook running `just pre-commit` (enabled by just setup)
├── templates/              Askama templates of the admin web interface (compiled into the binary); filter_parts.html holds the shared picker macro; print.html is the print page, star.html the star toggle, nav_item.html one item of the side menu with its pinned projects, pin.html the Pin button and pin_reply.html what htmx gets back from it (JD-159), overview_panels.html the Overview's Starred and Recently viewed, which an unstar there gets back alone (JD-156), suggest.html (with suggest_row.html) the top bar's suggestion list, search_tips.html the tips its empty search box shows (JD-168), link_map.html the document page's link map, and card_reason.html the attention line the Board's cards and the map's cards share; users_results.html is the Users table and project_roles_results.html a project's Roles table, each swapped by htmx when Hide inactive users changes, and user.html a user's own page; comments.html is the Comments tab, comment.html one comment on it, comment_form.html the comment page; markdown_editor.html is the Markdown editor every Markdown form includes, markdown_picker.html its quick-link picker and markdown_help.html its Markdown help dialog, both included after the form (JD-141); document_edit.html is the edit page, document_new.html the create page, file_new.html the new file page (JD-159), new_fields.html the create page's Project, Type and Status fields, tags_field.html the Tags field the three pages share, upload_dialog.html the dialog that asks for a `.md` file, uploaded.html the notice of what the file filled in and kept_keys.html the front matter keys kept and left out (JD-159), and project_file_edit.html a project's AGENTS.md or ABOUT.md in the editor; skills.html is the Skills page and skill.html one skill's (JD-156); approvals.html is the Approvals tab, approval_form.html the page that answers a request and approval_withdraw.html the one that withdraws an approval, with their shared parts approval_requests.html (the notices), approval_head.html and approval_facts.html (one approval) and approval_code.html (the code's field) (JD-173); answers_top.html, answers_side.html and answers_panel.html are what a document page has for answering its questions: the line at the top, the part of the right panel, and the bar, the panel and the check (JD-179)
├── docs/                   Maintained documentation (rules in docs/AGENTS.md)
│   ├── deployment.md       Running a server: systemd, brew services, Tailscale, operations
│   ├── docker.md           Docker installation: the published image, volumes, configuration, backups
│   ├── upgrading.md        Upgrading a server, going back, notes for each version
│   ├── release-signing.md  The key that signs a release's checksums: checking a release, setting up a key, keeping it
│   ├── release-signers     The public keys whose signature counts, for ssh-keygen -Y verify
│   ├── reference.md        Points to docs/reference/, under the old headings
│   ├── reference/          The reference, one file per section
│   │   ├── index.md        What each file covers
│   │   ├── command-line.md  Commands, flags, client mode, exit codes
│   │   ├── mcp-tools.md    MCP tools, the Skills and Events extensions, errors
│   │   ├── admin-api.md    The admin HTTP API
│   │   ├── roles.md        Global and project roles
│   │   ├── admin-web-interface.md  The web interface's pages, the Board, themes
│   │   ├── search.md       Query syntax and filters
│   │   └── documents.md    Files, comments, quick links, front matter, database, backups, history
│   ├── plan.md             JoeDocs design decisions and phased plan
│   ├── media/              Images for the README (the banner)
│   └── skills/             Agent skills that use JoeDocs (one folder per skill, with SKILL.md),
│                           and joedocs-AGENTS.md, instructions to copy into a project, and
│                           migrating.md, moving agents to the served skills; in the crate's
│                           package and the Docker build, for the skills the server serves
├── src/
│   ├── main.rs             Thin binary wrapper
│   ├── lib.rs              load, execute, Error, exit codes
│   ├── app_id.rs           App name and environment prefix
│   ├── cli.rs              clap definitions
│   ├── env.rs              Env trait, ProcessEnv, MapEnv
│   ├── fs.rs               FileSystem trait, RealFs, MemFs
│   ├── secrets.rs          Secrets from the environment
│   ├── skills/
│   │   ├── mod.rs          The skill catalogue: docs/skills compiled in, joedocs-agents, digests (JD-153)
│   │   └── overrides.rs    skills.dir: the admin's override directory and its checks
│   ├── config/
│   │   ├── mod.rs          Schema, defaults, Source, ConfigError
│   │   ├── resolve.rs      File selection, layering, override parsing
│   │   ├── save.rs         Saving client.server for joedocs login (toml_edit)
│   │   ├── show.rs         config show / config paths output
│   │   ├── validate.rs     Rule checks beyond types (slugs, membership, paths)
│   │   └── workflow.rs     [status_workflow]: starting statuses and transitions, per type
│   ├── admin.rs            Reports for init, project, key, admin-token, reindex, archive, document, check, get, backup
│   ├── agents.rs           joedocs agents: the maintenance guide filled in with this installation's facts
│   ├── agents.md           The guide's template (shipped in the crate)
│   ├── backup.rs           joedocs backup: archive format, writing, safe restore
│   ├── browse.rs           joedocs list, search, history, diff and audit: store requests, the admin API's JSON replies, tables
│   ├── client.rs           Client of a server's admin API: login, sessions, prompts, remote calls
│   ├── client_user.rs      auth login: TOTP setup, the device file, renewal with a device credential
│   ├── status.rs           joedocs status: StatusReport, the /health probe, unit state, sizes
│   ├── totp.rs             TOTP (RFC 6238), base32, otpauth URIs
│   ├── password.rs         Password rules, Argon2id PHC hashing, one-time passwords, the hashing gate
│   ├── auth.rs             API key format, hashing, grants, RandomSource
│   ├── change_signal.rs    The one watcher of the store's change marker: the live pages and the event streams listen to it
│   ├── clock.rs            Clock trait, SystemClock, FixedClock
│   ├── db/
│   │   ├── mod.rs          Connection setup, migrations, history head, index format, audit log
│   │   ├── projects.rs     Project queries
│   │   ├── keys.rs         API key and grant queries
│   │   ├── marks.rs        A user's marks on documents (stars)
│   │   ├── settings.rs     A user's web interface settings (web_ui_config): per-path saves with their limits
│   │   ├── admin.rs        Admin token and session queries
│   │   ├── users.rs        User, device, user session and sign-in lock queries (by user ID)
│   │   ├── roles.rs        Each user's global role and their project roles (users.role, project_roles; JD-148)
│   │   ├── documents.rs    Document, listing and revision queries
│   │   ├── files.rs        Files of multi-file documents and the files each revision changed
│   │   ├── comments.rs     Comment rows and their search index (comments, comment_fts, last_comment_seq; JD-137)
│   │   ├── approvals.rs    Approval rows and the kind of each (approvals, last_approval_seq; JD-173)
│   │   ├── answers.rs      The questions of live files, the sets of answers to them, and the unsent answers (questions, answer_sets, unsent_answers; JD-179)
│   │   ├── links.rs        A document's front matter links: values shaped like IDs in its files, and other documents' values naming it (JD-122); the links table of links in text, and sub-files' headings (JD-138)
│   │   ├── search.rs       Search index upkeep (doc_fts and the title index doc_titles) and the search query
│   │   ├── suggest.rs      The top bar's suggestion queries: by ID, by title (doc_titles), by text, the title word list (JD-112)
│   │   └── migrations/     Embedded .sql files (0001_core, 0002_audit, 0003_search, 0004_admin, 0005_files, 0006_web_sessions, 0007_users, 0008_sign_in_lock, 0009_user_marks, 0010_web_ui_config, 0011_key_names, 0012_titles, 0013_project_owner, 0014_status_changed, 0015_comments, 0016_doc_links, 0017_roles, 0018_file_created_key, 0019_approvals, 0020_answers)
│   ├── document/
│   │   ├── mod.rs          Slugs and re-exports
│   │   ├── id.rs           Project keys and DocumentId (JD-42)
│   │   ├── title.rs        Title rules and file stems
│   │   ├── file.rs         FilePath: paths of files inside a multi-file document
│   │   ├── headings.rs     A file's headings and their addresses on its page, and finding the one a quick link names
│   │   ├── links.rs        Wiki links in a body, by the web renderer's parser options; quick links, every link in a body for the links table, where a body writes its quick links to files, and a file's first heading
│   │   ├── questions.rs    The questions of a body: their markers, what each asks, and the mistakes a write is refused for (JD-179; tests in questions_tests.rs)
│   │   ├── signs.rs        Reads a body with a character in the place of each question's marker, so that the Markdown around it stays as it is
│   │   ├── front_matter.rs Key classes, parse, render, change rules (documents and their files)
│   │   ├── keys.rs         The front matter key list: key files, merging the layers, checking a change, the project fields' rules (JD-124)
│   │   └── keys_default.toml The built-in key list, compiled into the binary
│   ├── history/mod.rs      History trait and GitCli (commit, show, log, diff)
│   ├── mcp/
│   │   ├── mod.rs          Router, ServerOptions, serve, run, shutdown signal
│   │   ├── admin_api.rs    The /admin/v1 API: login, sessions, checks, audit, routes
│   │   ├── user_api.rs     The admin API's user routes: sign-in, setup, me, devices, users
│   │   ├── auth.rs         Bearer key middleware and Caller
│   │   ├── tools.rs        Tool parameters, results and handlers
│   │   ├── answer_tools.rs respond_to_answers' parameters and result, and the answers of a comment
│   │   ├── approval_tools.rs list_approvals' parameters and result
│   │   ├── change_tools.rs check_for_changes' parameters and result, and its position to send back
│   │   ├── comment_tools.rs The comment tools' parameters and results (add_comment, edit_comment, list_comments)
│   │   ├── event_streams.rs    The open event streams: their limits, and ending them when the server stops
│   │   ├── events_extension.rs The MCP Events extension (beta): events/list, events/stream, the event document.changed
│   │   ├── skills_extension.rs The MCP Skills extension (beta): skills/list, skills/get, the skill:// resources
│   │   └── errors.rs       ToolError: codes and structured results
│   ├── systemd.rs          joedocs systemd install|remove, ServiceManager
│   ├── web/                The admin web interface under /admin/ (admin.web_ui)
│   │   ├── mod.rs          Routes and their audit tools, request checks, rendering, security headers
│   │   ├── pins.rs         The projects a user pinned to the side menu, and their cookie (JD-159)
│   │   ├── session.rs      Session cookie, CSRF token, same-origin and HTTPS rules
│   │   ├── assets.rs       Static files, and the generated themes.css and web app manifest, under content-hashed paths
│   │   ├── assets/         app.css, app.js, board.js (the Board), filters.js (the filter parts: pills, picker, chips), document.js (a live document page), answers.js (answering a document's questions on its page, JD-179), editor.js (the Markdown editor, JD-141), the icons (favicon.svg, favicon.ico, apple-touch-icon.png and android/, the web app manifest's, from the maintainer's icon set; icons/, the side menu's SVGs), and vendor/ (htmx, Pele and highlight.js, each with its licence, and vendored.toml, their packages, versions and SHA-256, checked by a test against the files and package-lock.json)
│   │   ├── reasons.rs      Why a document needs a person now, as cards say it: its requests for approval, its questions that wait and its attention flag (JD-173, JD-179)
│   │   ├── icons.rs        The side menu's icons as one inline SVG sprite per page
│   │   ├── markdown.rs     Markdown (wiki links, callouts, embeds) to safe HTML, and the links it resolved (tests in markdown_tests.rs)
│   │   ├── markdown_help.rs  The editor's Markdown help: each example and key (each example checked against the renderer)
│   │   ├── on_this_page.rs "On this page": the headings listed beside a document and a skill, and how far in each is (JD-173)
│   │   ├── link_map.rs     The document page's link map: which linked documents a viewer sees, in full or by ID only, the drawing in a wide and a narrow layout, and each group's "+N more" pop-up list (JD-122)
│   │   ├── quick_links.rs  What a quick link opens and how it reads, inside and outside the reader's project set
│   │   ├── plantuml.rs     How PlantUML diagrams are drawn (CLI, server or source) and the server URL encoding
│   │   ├── themes/         Themes (0.6.6): mod.rs (the catalogue: the built-in, bundled and themes-directory themes, the keys' checks, themes.css), palette.rs (the palette reader), colour.rs (contrast, mixing, OKLCH), generate.rs (the tokens from a palette and the pair list), palettes/ (the bundled palettes and their licences)
│   │   └── pages/          One module per workspace: login, setup, overview, documents, document, comments (the Comments tab, the comment page, removal and restore; JD-137), editing (the editor's preview, the edit and create pages and the one check every web action asks, `may`, with the person's roles; JD-141, JD-148), upload (the create page or the new file page filled in from a `.md` file, whose front matter it reads; JD-159), attention (the page that resolves a document's attention flag with a comment; JD-159), approvals (the requests a document's page shows, the page that answers one, the page that withdraws an approval, and the Approvals tab; JD-173), answers (the routes that save, send and revoke a person's answers to a document's questions; JD-179), answering (what a document's page shows for them: the controls, the panel, the check and who gets which; JD-179), answer_cards (what the Comments tab says of a comment that holds answers; JD-179), history, search, projects (and each project's page, with its history, diffs, `AGENTS.md` notice, fields and key file), project_roles and project_keys (a project page's Roles and Keys sections, for its admins; JD-148), front_matter (the Front matter keys page, JD-124), keys (and each key's page), users (and Account), user (a user's own page, with their email and their role on every project; JD-148 amendment 01), skills (the skills the server serves, and each one's page; JD-156), audit, archive, maintenance; filters.rs, the filter parts' server side shared by the Board and Documents; text_filters.rs, what the Search page says of the filters typed in Words (JD-168); view.rs, the projects a session views under its active project set (JD-100)
│   ├── search/
│   │   ├── mod.rs          Re-exports and the Invalid error
│   │   ├── query.rs        Query grammar and FTS5 expressions (the full search's and the suggestion steps')
│   │   ├── typo.rs         Close matches for suggestions: optimal string alignment with an early exit (JD-112)
│   │   └── filter.rs       Front matter filters, SQL, value flattening
│   └── store/
│       ├── mod.rs          Store, Paths, Settings, Actor, Error, write lock
│       ├── documents.rs    Document use cases and the write path
│       ├── editing.rs      Move, exact edits, append, restore a revision
│       ├── files.rs        Multi-file documents: create, read and list files
│       ├── file_changes.rs Changing files: update, edit, append, front matter, rename, write several
│       ├── folders.rs      Folder moves, archive and unarchive, folder restore, archive one file
│       ├── identity.rs     Which file is which in a document's history: through renames and restores, and apart from another file at the same path
│       ├── admin_files.rs  convert, move-file and restore-file (admin only)
│       ├── revisions.rs    History pages and diffs
│       ├── admin_tokens.rs Admin tokens, TOTP logins, lockout, sessions
│       ├── principal.rs    Admin: who made an admin request (an admin token or a user), and the self-change rule (SelfChange)
│       ├── marks.rs        A signed-in user's private marks on documents: stars (JD-84)
│       ├── settings.rs     A signed-in user's project sets: read with defaults, the name and project rules (JD-100)
│       ├── users.rs        User administration: create, list, disable, enable, unlock, resets, remove
│       ├── roles.rs        Roles for people (JD-148): GlobalRole, Role, Capability, a person's Roles (the one check the web interface and the admin API ask), setting global and project roles, the last-admin and owner rules
│       ├── sign_in.rs      User sign-in in phases, TOTP setup, devices, user sessions, the sign-in lock
│       ├── throttle.rs     The sign-in lock of names that are no user's: in memory, by keyed hash, capped
│       ├── archive.rs      Archive list and restore
│       ├── audit.rs        Reading the audit log (joedocs audit)
│       ├── backup.rs       The consistent snapshot behind joedocs backup
│       ├── summary.rs      Counts and state for joedocs status
│       ├── check.rs        Drift report for joedocs check
│       ├── index_file.rs   INDEX.md, no longer maintained: retires the files left in a vault
│       ├── project_files.rs A project's own AGENTS.md, ABOUT.md and .joedocs.toml: their revisions from the history, writes and checks (JD-89)
│       ├── key_files.rs    The server's and projects' key files: writes, revisions, and each project's merged key list (JD-124)
│       ├── key_rename.rs   Renaming a front matter key across a project in one commit (JD-124)
│       ├── key_fix.rs      front-matter check and --fix: refused keys renamed x_<key>, one commit per project (JD-128)
│       ├── legacy_keys.rs  status_changed keys from before 0.7.1: found, and writes to their files refused (JD-128)
│       ├── project_fields.rs A project's fields: git_origin and agent_profile in its key file, owner in the database (JD-124)
│       ├── convert_all.rs  Converting every single-file document to multi-file in one commit (JD-124)
│       ├── registry.rs     Projects and API keys (renames, and the names keys gave up)
│       ├── linked.rs       Store::document_links: a document's links as edges, and the graph of the documents they name (JD-122)
│       ├── search.rs       Store::search
│       ├── search_links.rs Quick links in a search: what one names, and the files and comments that link to it (JD-164)
│       ├── text_filters.rs Filters in a search's text (type:, status:, project:, tag:): their values checked, and the conditions they give (JD-168)
│       ├── suggest.rs      Store::suggest: the top bar's suggestion steps and their limits (JD-112)
│       ├── reindex.rs      Rebuilding the index from the history
│       ├── relink.rs       Rewriting the wiki links to a renamed document, and the quick links to a renamed or moved file (rewrite_links)
│       ├── journal.rs      Undoable vault file writes
│       ├── comments.rs     Comments (JD-137): CommentId, the comment file and its commit, adding one under the write lock
│       ├── attention.rs    Resolving a document's attention flag with a comment (JD-159)
│       ├── approvals.rs    Approvals (JD-173): ApprovalId, the approval file and its commit, how each stands now, a page of them (list_approvals)
│       ├── approving.rs    What a person does with a request: approve, send feedback, withdraw, each with a code
│       ├── stated.rs       Recording the approval an API key's write states (approved_by, signed_off_by)
│       ├── approval_replay.rs Replaying approval commits in reindex, through moves and archives
│       ├── beside.rs       What comments and approvals share: moving, archiving, checking and verifying the files kept beside a document's own
│       ├── approvals_tests.rs, approving_tests.rs, stated_tests.rs Store tests of the approvals (modules of tests.rs)
│       ├── comment_changes.rs Editing (its author only), removing and restoring a comment
│       ├── answers.rs      Answers to a document's questions (JD-179): a person's form, saving, sending as a comment, accepting, returning and revoking
│       ├── answer_status.rs Whether a question is still the same, where each set of answers stands, what waits, and what a form shows
│       ├── comment_list.rs Listing a document's comments a page at a time (list_comments)
│       ├── changes.rs      What changed in some documents and their reviews since a position (check_for_changes)
│       ├── changes_tests.rs Store tests of what changed since a position (a module of tests.rs)
│       ├── comment_replay.rs Replaying comment commits in reindex, through moves and archives
│       ├── attention_tests.rs Store tests of resolving an attention flag (a module of tests.rs)
│       ├── comments_tests.rs Store tests of comments (a module of tests.rs)
│       ├── questions_tests.rs Store tests of the check on a question's marker (a module of tests.rs)
│       ├── answers_tests.rs Store tests of the answers to questions (a module of tests.rs)
│       ├── variables.rs    The server-filled ${...} variables in front matter (JD-102)
│       ├── tests.rs        Store unit tests (temp vault, real git)
│       ├── key_files_tests.rs, key_check_tests.rs, project_fields_tests.rs, convert_all_tests.rs Store tests of the key files, the key checks, the project fields and the conversion (modules of tests.rs)
│       ├── suggest_tests.rs Store tests of the suggestions (a module of tests.rs)
│       ├── linked_tests.rs Store tests of a document's links and their graph (a module of tests.rs)
│       ├── roles_tests.rs, session_expiry_tests.rs Store tests of the roles and of the session lifetime and idle limit (modules of tests.rs; JD-148)
│       └── sign_in_tests.rs Store tests of user sign-in (a module of tests.rs)
└── tests/
    ├── admin.rs            Admin commands through the binary
    ├── admin_api.rs        The admin API: off by default, login, lockout, sessions, audit
    ├── browser.rs          Ignored tests of the page scripts in headless Chrome and Firefox (just test-browser)
    ├── browser/answer_cards.rs Sets of answers on the Comments tab in the browsers (a module of browser.rs)
    ├── browser/answers.rs  Answering a document's questions, and what a live update waits for, in the browsers (a module of browser.rs)
    ├── browser/approvals.rs The approval pages in the browsers (a module of browser.rs)
    ├── browser/back.rs     Back, Forward and a reload on the pages with filters, in the browsers (a module of browser.rs)
    ├── browser/lights.rs   The Board in the browsers: cards that light up and go out, a refresh, folds, a card's menu and preview (a module of browser.rs)
    ├── browser/on_this_page.rs The indent of "On this page" in the browsers (a module of browser.rs)
    ├── browser/questions.rs The questions of a document in the browsers (a module of browser.rs)
    ├── browser/restore.rs  Restoring a renamed file in the browsers (a module of browser.rs)
    ├── client.rs           Client mode: login, sessions, prompts, parity with local commands
    ├── common/mod.rs       Shared MCP client and raw HTTP helpers
    ├── common/codes.rs     A wrong authenticator code for web.rs and browser.rs, wrong at any time
    ├── common/mistakes.rs  Each mistake that a question's marker can have, in a text of its own, for mcp.rs, web.rs and the unit tests
    ├── common/old_text.rs  Puts such a text in the vault as an older version wrote it, for mcp.rs and web.rs
    ├── common/webdriver.rs The WebDriver client and driver start-up of browser.rs
    ├── deployment.rs       Ignored black-box suite for a running server (just docker-test)
    ├── files.rs            Multi-file documents: files, conflicts, folders, history, search, reindex
    ├── fixtures/events-extension/  The MCP Events extension's example messages (README.md names the spec commit)
    ├── fixtures/questions/ A document that asks in every kind of place, for the tests of the questions
    ├── fixtures/skills-extension/  Replies of the MCP Skills extension under both protocol versions, and the two skills they serve (README.md names the spec commit)
    ├── ci_workflows.rs     ci.yml has no macOS job (its run is the README's badge), and macos.yml pins the tools ci.yml pins
    ├── cli.rs              End-to-end tests of the binary
    ├── config_example.rs   config.example.toml matches the schema
    ├── history.rs          History, diff, restore, move, edit, append, archive, check
    ├── key_fix.rs          front-matter check and --fix: the dry run, the fix, skips, missing keys, all or nothing
    ├── key_rename.rs       Renaming a front matter key across a project: documents and files, all or nothing
    ├── licence_notices.rs  about.toml agrees with deny.toml and the release targets; the template keeps its NOTICE marker; both release workflows install cargo-about with its command
    ├── mcp.rs              Every tool over HTTP, grants, Host/Origin, serve
    ├── mcp/answers.rs      Answers to questions: what list_comments gives of them, respond_to_answers, and answers in the change reports (a module of mcp.rs)
    ├── mcp/approvals.rs    Approvals: what a key's writes record, list_approvals, and approvals in the change reports (a module of mcp.rs)
    ├── mcp/events.rs       The MCP Events extension on the wire (a module of mcp.rs)
    ├── mcp/questions.rs    A mistake in a question's marker, refused by every writing tool (a module of mcp.rs)
    ├── runner_gate.rs      scripts/runner-gate.sh: a job with no runner may pass with a warning, a job that ran and failed never does
    ├── reindex.rs          Rebuilds: identical, after a lost write or database, relinking renames and moves
    ├── relink.rs           A rename or a move that rewrites the links to it: forms, scope, all or nothing
    ├── search.rs           Search over a fixture vault
    ├── skills.rs           The agent skills in docs/skills match the built-in key list, always credit their model (JD-156) and need 0.7.4
    ├── store.rs            A document's lifecycle across files, git and index
    ├── users.rs            joedocs user ... on the server, through the binary
    ├── user_api.rs         The admin API's user routes: sign-in, setup, lock, devices, users, deprecation
    ├── user_client.rs      joedocs auth ... and remote user commands: TOTP setup, devices, credential choice
    ├── web.rs              The admin web interface: pages, sessions, checks, audit, parity with the commands, accessibility
    ├── web/answer_cards.rs Sets of answers on the Comments tab: where each stands, its buttons, and the accepted ones at the top (a module of web.rs)
    ├── web/answering.rs    What a document's page has for answering its questions, by role and by state (a module of web.rs)
    ├── web/answers.rs      Answering through the routes: saving, sending and revoking, by role, and what is refused and audited (a module of web.rs)
    ├── web/approvals.rs    Requests, approving, feedback, withdrawing and the Approvals tab (a module of web.rs)
    ├── web/lights.rs       What a card says while questions wait, beside its other reasons, and on the Overview and the link map (a module of web.rs)
    ├── web/on_this_page.rs "On this page": the levels listed, their steps, and skills (a module of web.rs)
    └── web/questions.rs    A mistake in a question's marker, refused when a page saves and shown in the preview (a module of web.rs)
```

Unit tests live next to the code in `#[cfg(test)] mod tests`. Integration tests in `tests/` run the compiled binary with a cleared environment in a temporary directory, or drive the library's store against a temporary vault. Tests that touch history need `git` on `PATH`.
