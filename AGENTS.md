# AGENTS.md — joedocs

JoeDocs: a self-hosted MCP server where coding agents keep their plans, ideas, issues and reviews, stored as a vault of Markdown files with git history and a SQLite index, with a web interface for people.

This Rust project targets Linux and macOS and was generated from the team's cargo-generate Rust template. Keep it small, explicit, and deterministic. `CLAUDE.md` imports this file (`@AGENTS.md`), so keep instructions here; point other tools that use their own filename at this file too.

## Commands (run these before handing work back)

| Task | Command |
| --- | --- |
| List recipes | `just` |
| One-off setup (tools, lockfile, hooks) | `just setup` |
| Format | `just fmt` |
| Full local gate (same as CI) | `just ci` |
| Lint only | `just lint` |
| Lint the GitHub Actions workflows | `just actionlint` |
| Check the plugin holds only its manifest and `.mcp.json` (the skills come from the server) | `just plugin-skills` |
| Tests only (nextest) | `just test` |
| The page scripts in headless Chrome and Firefox (not part of `just ci`) | `just test-browser` |
| Coverage (fails under 80% lines) | `just coverage` |
| Secret scan of staged changes | `just secrets-staged` |
| RustSec advisories, and npm's for the vendored browser files (its own CI check; blocks production releases) | `just advisories` |
| The Rust crates' licence notices, `dist/licenses/rust-crates.html` (needs `cargo-about`; the release workflow runs it) | `just licence-notices` |
| Check a published release before the maintainer signs its checksums; changes nothing (needs `gh` and network) | `just sign-release vX.Y.Z --dry-run` |
| Pre-commit checks (what the git hook runs) | `just pre-commit` |
| Check the MSRV builds (library profile) | `just msrv` |
| Start the local Docker Compose stack (data in `.local/data`) | `just docker-up` |
| Deployment tests against Docker Compose (needs Docker) | `just docker-test` |
| The image's first run without Compose (needs Docker and network) | `just docker-first-run-test` |

`just ci` runs, in order: `fetch` → `fmt-check` → `lint` → `actionlint` → `plugin-skills` → `coverage` → `doctest` → `doc` → `deny` (licences, bans and sources) → `secrets` → `build`. RustSec advisories, and npm's for the vendored browser files' packages (`npm audit --package-lock-only`), run as their own CI check, `just advisories` (`.github/workflows/advisories.yml`): it does not block a merge, but an active advisory blocks a production release (see Security). Never weaken a gate (threshold, lint level, `--locked`) to make it pass.

## Toolchain And Tools

- The toolchain is pinned in `rust-toolchain.toml` (channel, plus `rustfmt`, `clippy`, `llvm-tools`). Do not change it unless the task is a toolchain bump.
- Edition: Rust 2024. Resolver 3 is implied by the edition; do not set an older resolver.
- `Cargo.lock` is committed. All CI commands use `--locked`.
- Required external tools: `just`, `cargo-nextest`, `cargo-llvm-cov`, `cargo-deny`, `gitleaks`, `actionlint`, `jq` (the tests of `scripts/runner-gate.sh` run it, and so does `just release-test`), and `git` (the history store runs it, and so do the tests); `npm` for `just advisories`.
- Optional, for `just test-browser`: `chromedriver`, `geckodriver`, Chrome or Chromium, and Firefox.
- Optional, for `just licence-notices` (a release-time tool the release workflow runs): `cargo-about`, and `python3`.
- Optional, for the cases of `just release-test` that sign a release: OpenSSH 10.6 or later; for those that confirm a new release key by a signed tag: `gpg`. Without them these cases are skipped, and the last line says so.
- Optional per project: `cargo-hack` (if the crate has Cargo features, to check the feature powerset), `cargo-semver-checks` (for published libraries), `insta` (snapshot tests for CLI output).

### MSRV policy

The MSRV is declared in `Cargo.toml` as `rust-version`. Do not use APIs newer than it, and do not raise it without asking. This project was generated with the **application** profile, recorded in `README.md`:

- **Application profile (default):** `rust-version` equals the pinned toolchain in `rust-toolchain.toml`; bump both together in one change. No separate MSRV CI job is needed.
- **Library profile:** `rust-version` is set below the pinned toolchain (typically latest stable minus 2, never below 1.85, which Edition 2024 requires). CI runs an extra MSRV job (`just msrv`, which runs `cargo check` on the `rust-version` toolchain). Raising the MSRV is recorded in `CHANGELOG.md`.

## Project Standards

- Layout: `src/lib.rs` holds all logic; `src/main.rs` is a thin wrapper that parses args, calls the library, and maps errors to exit codes. Integration tests live in `tests/`. See `docs/directory-structure.md` for the module map.
- CLI parsing: `clap` with the derive API.
- Web interface: follow `DESIGN.md` (JavaScript is required; every page change is checked in Chrome and Firefox; filtering pages reuse the filter parts). Plans for the web interface follow it too.
- Configuration: `serde` + `toml` for non-secret TOML; config structs use `#[serde(deny_unknown_fields)]`.
- Errors: `thiserror` for library error types; `anyhow` only in `main.rs`. No `unwrap()`/`expect()`/`panic!` in non-test code (enforced by clippy).
- Logging: `tracing` + `tracing-subscriber`; never `println!` for diagnostics. Never log secrets or whole config structs that may contain them.
- `unsafe` is forbidden (`unsafe_code = "forbid"` in `[lints]`). If a task genuinely needs it, stop and ask.
- Lints are configured in the `[lints]` table of `Cargo.toml`, not scattered `#![deny]` attributes. To silence a lint locally, use `#[expect(lint_name, reason = "...")]`, never a bare `#[allow]`.
- Formatting: `rustfmt` defaults (with `rustfmt.toml` if present). Linting: `clippy` with `-D warnings` in CI.

### Rust 2024 edition rules agents commonly get wrong

- `std::env::set_var` and `remove_var` are `unsafe` and racy in multithreaded tests. Do not use them anywhere; inject environment lookups instead (see Configuration and Testing).
- `extern` blocks must be `unsafe extern`; attributes like `no_mangle` must be written `#[unsafe(no_mangle)]`.
- `gen` is a reserved keyword. References to `static mut` are denied.

## Dependencies

- Prefer the standard library and the crates already in use. Adding a new dependency requires a one-line justification in the change summary.
- Use `default-features = false` and enable only what is needed when a crate has heavy defaults.
- `cargo deny check bans licenses sources` (`just deny`, config in `deny.toml`) must pass, and `cargo deny check advisories` (`just advisories`) must pass for a production release. The licence allow-list, banned crates, and allowed sources are set per project in `deny.toml`; never edit them without asking.

## Security

- Secrets come from environment variables. `.env` is a local-development convenience only, loaded with `dotenvy`; real environment variables always take precedence over `.env`.
- `.env` is git-ignored. `.env.example` lists every supported secret variable with safe placeholder values and is kept in sync.
- Secrets are not part of the `config.toml` schema and cannot be set through config env overrides. Hold them in `secrecy::SecretString` (or equivalent) so they cannot leak via `Debug` or logs.
- Never commit tokens, passwords, API keys, private keys, or secret-bearing connection strings.
- **No production release with an active RUSTSEC advisory.** Never make a production release (a `vX.Y.Z` tag, a crates.io publish, a Homebrew bump, the GitHub Latest release, container images tagged `X.Y.Z`, `X.Y` or `latest`, or a release by hand) while `cargo deny check advisories` reports an active RustSec advisory against the dependency tree, of any kind, `unmaintained` included, or `npm audit --package-lock-only` reports one against a vendored browser file's npm package (`package.json` declares them at their exact versions, `package-lock.json` pins them, and a test in `just ci` checks each vendored file against `src/web/assets/vendor/vendored.toml` and the lockfile). Never ignore an advisory in `deny.toml`, or narrow the advisory check, to make a release: file an issue, and wait for or make a fixed dependency. A pre-release (`vX.Y.Z-<pre>`, such as `v0.5.6-dev`, tagged from `main`) may go out with an active advisory, only as a GitHub pre-release that lists the advisory and as container images tagged with its exact version (`X.Y.Z-<pre>`), never `X.Y` or `latest`; the release workflow never publishes it to crates.io or Homebrew.
- **Post-quantum protection is a high priority** (the maintainer, 2026-12-09). When planning, building or reviewing a change, look for post-quantum cryptography (PQC) protection JoeDocs can adopt, and recommend it.
  - The risk is "harvest now, decrypt later": recorded traffic or stored copies decrypted later by a quantum computer. That risk sits in classical public-key cryptography: key exchange (X25519, ECDHE) and signatures (RSA, ECDSA, Ed25519).
  - Prefer hybrid post-quantum key exchange (X25519 with ML-KEM-768) wherever a dependency or tool offers it. Prefer ML-DSA signatures once the tools in use support them.
  - Symmetric keys, hashes and password hashing need no change at 256 bits: API token secrets, session and CSRF HMACs, SHA-256, Argon2. TOTP stays HMAC-SHA1 under RFC 6238, for authenticator apps.
  - A change that adds or changes cryptography, a TLS or SSH connection, a signature or an encrypted file says how it stands against a quantum adversary. A review raises a missed post-quantum option as a finding.
  - Record each recommendation as a JD-22 backlog item tagged `pqc`, for the maintainer to place. Never weaken a classical protection to add a post-quantum one: hybrid, not replacement.

## Configuration

Effective configuration is built from four layers, highest precedence first:

1. CLI flags (only for keys that have a flag)
2. Per-key environment overrides: `JOEDOCS__<SECTION>__<KEY>`
3. The selected config file (see below)
4. Built-in defaults (the `Default` impl), so the app runs with no config file

### Config file selection

The first source that exists wins; files are never merged.

1. `--config <path>` (error if the file does not exist)
2. `JOEDOCS_CONFIG_FILE` (error if the file does not exist; empty counts as unset)
3. `$XDG_CONFIG_HOME/joedocs/config.toml` (only if `XDG_CONFIG_HOME` is set to an absolute path)
4. `$HOME/.config/joedocs/config.toml` (used on macOS too; do not use `~/Library`)
5. `/etc/joedocs/config.toml`
6. `./config.toml`
7. None found: defaults plus overrides only

### Environment override rules

- Prefix is `JOEDOCS__` (double underscore). Each further `__` separates a table level. Names are upper case; snake_case keys keep their single underscores. Example: `[server] max_document_bytes` → `JOEDOCS__SERVER__MAX_DOCUMENT_BYTES`.
- `JOEDOCS_CONFIG_FILE` and secrets such as `JOEDOCS_ADMIN_TOKEN` (single underscore) are not overrides.
- Values are parsed as the target field's type: booleans, integers and floats use TOML scalar syntax, strings are taken literally, arrays use TOML inline-array syntax (`["a", "b"]`).
- An unknown override path, an unparseable value, or an empty value for a non-string field is a startup error that names the variable.
- Every config key's override variable name is listed in `docs/configuration.md` alongside its type, default, and example.
- A value that breaks a rule is a startup error, with three recorded exceptions: `documents.closed_statuses` (an empty list falls back to the default, an unknown status name is ignored), the deprecated `documents.index_file` (accepted with no effect until 1.0, so an older config still starts; approved by the maintainer in JD-83 Q-02), and the deprecated `admin.session_hours` (accepted with no effect until 1.0, replaced by `admin.auth_session_lifetime_expiry` and `admin.auth_session_idle_expiry`; approved by the maintainer in JD-148 D-05). Those are warnings from `Config::warnings` in `src/config/validate.rs`: `serve` logs them and still starts, and `joedocs check` (exit 1) and `joedocs status` report them. Do not add a key to this exception without asking.

### Implementation

Resolution is implemented in-house in `src/config/resolve.rs` as a pure function of the CLI values, an injected `Env` (`src/env.rs`) and an injected `FileSystem` (`src/fs.rs`). Read `HOME` and `XDG_CONFIG_HOME` through `Env`, never directly. Do not adopt config crates whose test helpers mutate the real process environment. `joedocs config show` prints the effective config with the layer that supplied each key; `joedocs config paths` prints the search order.

To add a config key: add the field with a default to the schema in `src/config/mod.rs` (no `Option` fields, so every key has a type for overrides), add it to `config.example.toml` (a test fails if the two drift), add a CLI flag in `src/cli.rs` only if needed, and document it in `docs/configuration.md`.

## Engineering Workflow

- Follow TDD: write or update a failing test before changing behaviour.
- Keep changes scoped to the active request. Do not refactor unrelated code or reformat untouched files.
- Do not overwrite user work. If the tree has unrelated changes, leave them alone.
- Update documentation in the same change that makes it true.
- Run `just ci` before handing work back and report any gate you could not run.
- **Hand web interface work back on the scratch server.** When a change adds or changes a web interface feature, start `just scratch-server` in the background before handing back, on the kept store (never `fresh` without asking: it wipes the user's `dev` sign-in), and give the user its address and what to try. Make sure its data shows the feature: when the sample data does not, add some over MCP with a temporary write key (its token only in a 0600 file, the key revoked and the file deleted afterwards), or extend `examples/scratch_seed.rs` when every new scratch store should have it.

### Testing

- Tests run under `cargo-nextest` (config in `.config/nextest.toml`). Each test runs in its own process, so tests must not rely on shared in-process state or execution order.
- nextest does not run doc-tests; `just doctest` runs them with `cargo test --doc`. Doc-tests are not counted toward coverage on stable.
- Unit tests sit next to the code in `#[cfg(test)] mod tests`. External interfaces (filesystem, network, clock, process environment, subprocesses) sit behind traits or injected parameters; unit tests use in-memory fakes. Prefer hand-written fakes; `mockall` is acceptable when a fake would be unwieldy.
- Integration tests in `tests/` drive the binary with `assert_cmd` + `predicates`, pass environment explicitly with `Command::env`/`env_clear`, use `tempfile` for filesystem state, and never hit the real network. After `env_clear`, re-add `LLVM_PROFILE_FILE` (see the `cmd` helper in `tests/cli.rs`) or coverage loses the child process.
- Line coverage stays at or above 80% (`cargo llvm-cov nextest`).
- `unwrap()`/`expect()` are allowed inside `#[test]` functions (`clippy.toml`). Helper functions in `tests/` are not covered by that allowance, so they return `Result` and the test unwraps.

## Ask Before

- Adding `unsafe`, a build script (`build.rs`), or a dependency that needs a `deny.toml` change.
- Raising the MSRV or changing `rust-toolchain.toml`.
- Changing CI thresholds, lint levels, `deny.toml`, `.config/nextest.toml`, or `.gitleaks.toml` allowlists.
- Deleting files, or a breaking change to a stable interface (see Stable Interfaces).

## Stable Interfaces

`joedocs` is published on crates.io, and its version (SemVer) covers these stable interfaces:

- the command line: commands, flags, exit codes, and output that scripts read (such as the token alone on the last line of `key create` and `key rotate`);
- the configuration: keys, defaults, `JOEDOCS__SECTION__KEY` overrides, and the config file lookup;
- the MCP tools: names, parameters, results and error codes, `list_skills` and `get_skill` among them, and the built-in skills' names (`joedocs-planner` and so on, and `joedocs-agents`). The MCP Skills extension (`skills/list`, `skills/get` and the `skill://<name>/SKILL.md` resources) follows its beta specification and is not a stable interface: it may change in any release. The MCP Events extension (`events/list`, `events/stream` and the event `document.changed`) is the same; `check_for_changes` is stable;
- the admin HTTP API (`/admin/v1/`): routes, headers, bodies, replies and error codes;
- what is stored: the vault layout, front matter keys, history commit trailers, the database (changed only by new migrations), and the backup archive format (`manifest.json` `format`).

The Rust library in the crate is internal; its API may change in any release. Record every user-visible change in `CHANGELOG.md`.

## CI/CD

The CI platform is GitHub Actions (`.github/workflows/ci.yml`, with action updates from `.github/dependabot.yml`). Every pipeline is a thin wrapper that installs the required tools and runs `just ci` on the pinned toolchain with `NEXTEST_PROFILE=ci`. Library-profile projects add the `just msrv` job. `ci.yml` runs it on Linux, and the README's badge shows that workflow. `.github/workflows/macos.yml` runs it on macOS for the newest commit on `main`, daily until that commit has passed, and by hand; no pull request, merge or release waits for it, because GitHub's macOS arm64 runners are often short and a job without one fails the whole run (the maintainer, 2026-12-29). `tests/ci_workflows.rs` keeps macOS jobs out of `ci.yml`. Two jobs run beside `just ci` in `ci.yml`, outside it: `docker` (`just docker-test`, then `just docker-first-run-test`) and `browser` (`just test-browser`, with the runner image's Chrome, Firefox, chromedriver and geckodriver, whose versions it prints first; it keeps a failing test's screenshots as an artifact). The `main` ruleset requires `just ci (ubuntu-24.04)` and `just docker-test`. The secret scan uses `gitleaks git` against full history, so CI must check out with full depth. The git hook `.githooks/pre-commit` (enabled by `just setup` through `core.hooksPath`) runs `just pre-commit`: `gitleaks git --pre-commit --staged --redact` on every commit, plus `fmt-check` and `lint` when Rust files or the Cargo manifests are staged and `actionlint` when workflows are. `.github/workflows/advisories.yml` runs `just advisories` on pushes to `main`, pull requests and daily; it is not a required check. Releases run `.github/workflows/release.yml` on a signed tag: it reuses `ci.yml` (`workflow_call`) on the tagged commit and checks advisories, then its `Release gate` (`scripts/runner-gate.sh` over the run's jobs) needs everything to have passed, but the macOS binary is optional (the maintainer, 2026-12-23): it may lack a runner, with a warning (a build that ran and failed still fails the gate), the release then going out without that archive, its notes saying so, for `.github/workflows/release-macos-archive.yml` (run on the tag, after approval in `release`) to add later. Every job that publishes needs the gate. A production tag `vX.Y.Z` then publishes to crates.io with Trusted Publishing after approval in the `release` environment, bumps Homebrew and makes the Latest GitHub release, and fails before publishing while an advisory is active. A pre-release tag `vX.Y.Z-<pre>` makes only a GitHub pre-release, after the same approval, listing any active advisories. Container images: the `image` job builds the Dockerfile's `release` target from the release's Linux musl binaries and smoke-tests it (in dry runs too); after the GitHub release and a second approval in `release`, `image-publish` checks the binaries against `SHA256SUMS`, builds and smoke-tests the amd64 image again (`scripts/image-smoke-test.sh`, as `image` does), pushes `linux/amd64` and `linux/arm64` to `docker.io/joeworks/joedocs` and `ghcr.io/joelee/joedocs`, with SBOM and provenance, checks that the pushed amd64 layers are the tested ones (`scripts/image-layers-match.sh`), then makes a GitHub attestation. A pre-release is tagged with its exact version only, a production release `X.Y.Z`, `X.Y` and `latest`. A dry run never pushes or attests (see `docs/developer-guide.md` § Releasing).

**Release roles** (the maintainer's, 2026-11-29):

- An agent may push the release branch and open its pull request once the user has reviewed and approved the work, without being asked again.
- Merging the pull request to `main`, and creating and pushing the signed version tag (`git tag -s`, checked with `git tag -v`), are the user's only. An agent never merges or tags.
- Once the user has pushed the tag, an agent may approve the release run's deployments in the `release` environment (the publish, then the container images), after checking that the tag's signature is good and that the run's checks, CI and advisory check passed. Never while a RustSec advisory is active (see Security).
- Signing a release's checksums (`just sign-release vX.Y.Z`, after the release) is the user's only, and so are the release signing key and `docs/release-signers`. An agent may run it with `--dry-run`; it never reads the private key, uses it or asks for its passphrase.

## Documentation

Follow `docs/AGENTS.md` for documentation rules. The maintained set is:

- `DESIGN.md` (the admin web interface's design rules)
- `README.md` (including the chosen MSRV profile and CI platform)
- `CHANGELOG.md` (Keep a Changelog format)
- `docs/deployment.md`
- `docs/docker.md` (the Docker installation guide)
- `docs/upgrading.md`
- `docs/theme.md` (the themes guide)
- `docs/release-signing.md` (the release signing key: checking a release, setting up a key), with the public keys in `docs/release-signers`
- `docs/reference/` (one file per section, with `index.md`; `docs/reference.md` only points to it)
- `docs/skills/` (agent skills that use JoeDocs)
- `docs/architecture.md`
- `docs/configuration.md`
- `docs/directory-structure.md`
- `docs/developer-guide.md`
- the backlog: JoeDocs document JD-22 ("Backlog", a multi-file `notes` document, one file per item), summarised in the `README.md` Roadmap section
