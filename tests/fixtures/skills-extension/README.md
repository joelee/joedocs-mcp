# Skills extension wire fixtures

These are replies captured from the JD-153 STEP-01 trial server, 2026-12-22: JoeDocs 0.7.3 with a spike of the skills work, on `rmcp` 3.15.0 with `skill-digest`, serving two synthetic skills, `spike-alpha` and `spike-beta`. Later steps test the real server's replies against them.

- **The specification:** the MCP Skills extension (SEP-2640), `io.modelcontextprotocol/skills`, at `modelcontextprotocol/ext-skills` commit `1556add740cef9fb4322ee084f6ecaa4574fdece` (2026-12-19), `specification/beta/skills.mdx`.
- **`2026-07-28/`:** under base protocol `2026-07-28`: `server/discover`, `skills/list`, `skills/get` and `resources/read`, taken from the streamed reply's `data:` line. They carry `resultType`, `ttlMs` and `cacheScope`, which the specification requires.
- **`2025-11-25/`:** under base protocol `2025-11-25`, the same requests after `initialize`. `rmcp` leaves out `resultType`, `ttlMs` and `cacheScope` there, by design. Also captured: the tools bridge, `list_skills` and `get_skill`, including a stale `digest` and an unknown name.

Each file holds the `method`, any `params` sent, and the `reply`.

**Placeholders.** Values that belong to one server are replaced:

- `serverInfo.version` by `<server-version>`;
- `instructions` by `<instructions>`.

The skill texts, URIs, sizes and `sha256:` digests are kept as captured: each digest is the SHA-256 of its skill's text.

**Not final.** The bridge's error replies (`get-skill-stale-digest.json`, `get-skill-unknown-name.json`) are the spike's text-only errors. The real tools answer with JoeDocs's error format: `conflict` with `current_digest`, and `not_found` with `skill` (JD-153 D-07).
