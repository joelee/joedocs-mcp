# Moving your agents to the served skills (0.7.4)

Before 0.7.4 you copied the JoeDocs skills into each agent's skills folder, or got them with the Claude Code plugin. From 0.7.4 the server serves them: an agent connected to it uses the skills of the server's own release, with nothing to install (see [Install](README.md#install)). This guide moves each client from the copies to the served skills.

## In short

1. **Upgrade the server first.** The 0.7.4 skills need a 0.7.4 server, and only a 0.7.4 server serves skills. Keep the copies on any agent that still connects to an older server.
2. **Reload each agent**, so that it reads the new tools and the server's instructions.
3. **Check** that it reaches the served skills (below).
4. **Give your host the permissions** the copies gave themselves: the served skills have no `allowed-tools` list.
5. **Remove the copies** and update the Claude Code plugin.
6. **Bring each project's instructions up to date**, where you copied `joedocs-AGENTS.md` into them.

## 1. Upgrade the server first

Follow [upgrading](../upgrading.md), with its backup, and read its [0.7.3 to 0.7.4](../upgrading.md#073-to-074) note. Until the server is on 0.7.4 it has no `list_skills` or `get_skill`, so an agent without its copies has no JoeDocs skills at all.

When an agent connects to more than one JoeDocs server, move it only once every server it uses is on 0.7.4. The skills use one server's tools for a whole run and ask which one when it is unclear.

## 2. Reload and check

Restart the agent, or start a new session, after the upgrade. Then ask:

> *List the JoeDocs skills.*

The agent calls `list_skills` and shows the release (`0.7.4`) and eleven entries: the ten skills and `joedocs-agents`. If it lists them from its own skills folder instead, or cannot find the tool, check that it is connected to the upgraded server (`/mcp` in Claude Code) and that it was reloaded.

Then try a skill without naming it, such as *"what JoeDocs issues are open?"*. In the trial every host fetched the matching skill on its own. On a host that does not, add the [standing line](README.md#an-optional-standing-line) to the instructions file it always loads.

## 3. Permissions

Each 0.7.3 copy listed the tools it might use in `allowed-tools`, and Claude Code ran those without asking while the skill was active. A host ignores that list in a skill a server serves, so the 0.7.4 skills have none: your host's own settings now decide what runs without asking (see [Permissions](README.md#permissions)).

To keep what the copies allowed, allow the same tools in your host's settings. Every skill reads with these JoeDocs tools, plus `list_skills` and `get_skill`:

`list_projects`, `get_project`, `list_front_matter_keys`, `list_documents`, `search_documents`, `get_document`, `get_document_history`, `diff_document`, `list_document_files`, `list_comments`, and from 0.7.7 `check_for_changes`

What each copy also allowed:

| Skill | JoeDocs writes | Other tools |
| --- | --- | --- |
| `joedocs-builder` | `edit_document`, `append_to_document`, `change_document_front_matter`, `add_comment` | Read, Grep, Glob, Edit, Write; read-only git; `git switch -c`, `git add --`, `git commit`; `date -u`, `sha256sum`, `shasum` |
| `joedocs-code-review` | `new_document`, `update_document`, `change_document_front_matter`, `add_comment` | Read, Grep, Glob, WebSearch, WebFetch; read-only git (`git diff --no-ext-diff --no-textconv` and the like, `git blame`); `gh pr view`, `gh pr diff`, `gh pr checks`, `gh pr status`, `gh pr list` |
| `joedocs-idea-architect` | `new_document`, `update_document`, `add_comment` | Read, Grep, Glob, WebSearch, WebFetch; read-only git |
| `joedocs-idea-critic` | `new_document_file`, `update_document` | WebSearch, WebFetch |
| `joedocs-issue-log` | `new_document`, `append_to_document`, `edit_document`, `change_document_front_matter`, `add_comment` | Read, Grep, Glob; read-only git, `git describe` |
| `joedocs-planner` | `new_document`, `new_document_file`, `write_document_files`, `update_document`, `edit_document`, `change_document_front_matter`, `rename_document`, `add_comment` | Read, Grep, Glob; read-only git |
| `joedocs-research-coordinator` | `new_document`, `new_document_file`, `write_document_files`, `update_document`, `edit_document`, `change_document_front_matter` | Skill, WebSearch, `date -u`, `hostname` |
| `joedocs-research-scout` | `new_document_file`, `edit_document`, `append_to_document`, `update_document`, `change_document_front_matter` | WebSearch, WebFetch |
| `joedocs-research-writer` | `new_document_file`, `update_document` | none |
| `joedocs-research-critic` | `new_document_file`, `update_document` | WebSearch, WebFetch |

The exact 0.7.3 lists are in each copy's front matter, or in the release: `git show v0.7.3:docs/skills/joedocs-builder/SKILL.md`. An allow rule holds in every session, not only while a skill runs, so allow only what you want to run unasked.

## 4. Per client

### Claude Code

**Connected with `claude mcp add`** (or a `.mcp.json`): Claude Code loads the served skills as its own, named after the server (`joedocs:joedocs-planner`), and in default mode asks once before it loads one. It shows the prompt before it fetches any text, so a denial fetches nothing. Auto mode loads them without asking.

**Connected through the `joedocs` plugin:** the agent fetches the skills with `get_skill`. In default mode Claude Code refused the native load with no prompt, and the agent asked before it turned to `get_skill`.

1. Add allow rules for the tools in section 3 to `permissions.allow` in `~/.claude/settings.json`. Name the tools as Claude Code shows them: `mcp__joedocs__get_document` when the server is called `joedocs`, `mcp__plugin_joedocs_joedocs__get_document` through the plugin. Commands go in as `Bash(...)` rules, such as `"Bash(git add --:*)"` and `"Bash(git commit:*)"`.
2. Remove `~/.claude/skills/joedocs-*`, and `.claude/skills/joedocs-*` in each repository.
3. **The plugin:** update it, so that it drops its copies (from 0.7.4 it carries only the connection), or uninstall it with `/plugin uninstall joedocs@joedocs` if you connect the server yourself. Do not keep both: together they connect two JoeDocs servers.
4. With `claude -p`, nothing can ask you, so allow the tools in `--allowedTools` or in your settings.

### Codex

Codex takes the bridge: the agent fetches each skill with `get_skill`. Your `[mcp_servers.joedocs]` table in `~/.codex/config.toml` needs no change.

1. Remove `~/.agents/skills/joedocs-*`, `~/.codex/skills/joedocs-*`, and `.agents/skills/joedocs-*` in each repository.
2. With Codex's default policy it asks nothing to read a skill, once for each JoeDocs write, and once for a commit outside its sandbox. A tool's `approval_mode` under `[mcp_servers.joedocs.tools.<tool>]` changes that for one tool.

### OpenCode

OpenCode loads the served skills as its own, and now and then takes the bridge instead. It asks nothing by default, so a served skill that writes, writes, and the builder commits, with no prompt.

1. Remove the copies from every folder you put them in, such as `~/.agents/skills/joedocs-*` and `.agents/skills/joedocs-*` in each repository.
2. To be asked first, add permission rules (`"skill": "ask"` before it loads a skill). **A rule that refuses a skill must also cover the server's `get_skill` tool:** OpenCode's `skill` rule covers only its own loader, and in the trial an agent refused a skill there fetched it with `get_skill` instead.
3. The research coordinator runs its scout, writer and critic in an isolated subagent that fetches the skill with `get_skill`, because OpenCode runs skills inline.

### Antigravity and other clients

Antigravity followed the served code review skill in a review and its re-review (2026-12-25); how it read the skill was not recorded. Any client that calls MCP tools can take the bridge. For both:

1. Remove the copies from the folders it read them from.
2. Add the [standing line](README.md#an-optional-standing-line) to the instructions file it always loads, unless the check in section 2 shows it finds the skills without it.
3. Check that it asks before writes as you want: its own settings decide.

## 5. Project instructions

`joedocs-AGENTS.md`, the instructions for a project's `AGENTS.md`, changed in 0.7.4: it no longer assumes installed skills or the `mcp__joedocs__` tool names, and it says that a local copy of a skill is out of date. Where you copied it into a repository's `AGENTS.md`, or into a JoeDocs project's own `AGENTS.md` (`update_project`), replace that copy with the new text: ask an agent to fetch `joedocs-agents` with `get_skill`.

The `JoeDocs project: <name>` line in a repository's `AGENTS.md` or `CLAUDE.md` stays as it is.

## Going back

If you take the server back to 0.7.3 (restoring the backup, see [Going back](../upgrading.md#4-going-back)), the agents lose the served skills. Copy the 0.7.3 skills back into each agent's skills folder from the `v0.7.3` tag, for example:

```bash
dir="$(mktemp -d)"
git -C joedocs-mcp archive v0.7.3 docs/skills | tar -x -C "$dir"
cp -r "$dir"/docs/skills/joedocs-*/ ~/.claude/skills/
```

Here `joedocs-mcp` is a clone of the repository. Update the plugin too: it follows `main`, so it no longer carries copies.
