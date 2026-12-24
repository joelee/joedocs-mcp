# Skills extension wire fixtures

These are replies captured from the JD-153 STEP-01 trial server, 2026-12-22: JoeDocs 0.7.3 with a spike of the skills work, on `rmcp` 3.15.0 with `skill-digest`, serving two synthetic skills, `spike-alpha` and `spike-beta`. `tests/mcp.rs` serves the same two skills and compares every field of the real server's replies with them, under both protocols.

- **The specification:** the MCP Skills extension (SEP-2640), `io.modelcontextprotocol/skills`, at `modelcontextprotocol/ext-skills` commit `1556add740cef9fb4322ee084f6ecaa4574fdece` (2026-12-19), `specification/beta/skills.mdx`.
- **`skills/`:** the texts of the two skills. `spike-alpha` is the trial's. The trial's text of `spike-beta` was not kept, so 0.7.5 (JD-156) wrote a new one, with more front matter and text beyond ASCII, and put its front matter, digest and size in both `skills-list.json` files. No other reply names it.
- **`2026-07-28/`:** under base protocol `2026-07-28`: `server/discover`, `skills/list`, `skills/get` and `resources/read`, taken from the streamed reply's `data:` line. They carry `resultType`, `ttlMs` and `cacheScope`, which the specification requires.
- **`2025-11-25/`:** under base protocol `2025-11-25`, the same requests after `initialize`. `rmcp` leaves out `resultType`, `ttlMs` and `cacheScope` there, by design.

Each `.json` file holds the `method`, any `params` sent, and the `reply`.

**Placeholders.** Values that belong to one server are replaced:

- `serverInfo.version` by `<server-version>`;
- `instructions` by `<instructions>`.

Each digest is the SHA-256 of its skill's text, and each size its length in bytes.

The trial's replies of the tools bridge (`list_skills`, `get_skill`) were removed in 0.7.5: no test used them, and the real tools answer in another form, which their own tests in `tests/mcp.rs` check.
