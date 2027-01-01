# Agent skills for JoeDocs

Ready-made agent skills that use JoeDocs as their document store. From 0.7.4 the JoeDocs server serves them itself, the skills of its own release, so every agent connected to it can use them with nothing to install (see [Install](#install)). Each skill keeps its documents in JoeDocs instead of the repository, so they:

- stay out of the code and its pull requests;
- are shared by agents on every machine connected to the server;
- get stable IDs, full history and search for free.

| Skill | What it does | Writes |
| --- | --- | --- |
| [`joedocs-idea-architect`](joedocs-idea-architect/SKILL.md) | Pressure-tests a raw idea or feature brief: frames the problem, separates facts from assumptions, researches material claims, compares options, and proposes the smallest useful experiment. Revises the idea on feedback, and records your decision to accept, park or reject it. | `ideas` |
| [`joedocs-idea-critic`](joedocs-idea-critic/SKILL.md) | Critiques one revision of an idea through one lens (`evidence`, `operator` or `sceptic`), with findings, severities and a verdict, round by round (0.6.2). Dispatched by the idea architect for a challenge round you ask for, or run by you on its own, from any session or agent. | `critique/<lens>` in the idea document |
| [`joedocs-planner`](joedocs-planner/SKILL.md) | Turns an accepted idea, an open review, an open issue or a request into a traceable, step-by-step delivery plan for a builder. A plan for a version includes the open issues targeted at it, and offers the untargeted ones. Lists ideas, reviews and issues that have no plan yet, revises drafts, and records approval. After the build, records the reviews you name, adds amendments for the fixes or additions you agree (each approved on its own), and closes the plan when you sign it off. | `plans` (the plan and its amendments); `target_version` on issues you pick |
| [`joedocs-builder`](joedocs-builder/SKILL.md) | Executes one approved plan, or one approved amendment of it, on the plan's feature branch: one verified, committed step at a time, pausing for your review after each (or straight through if you say so), with evidence in the plan's builder files. | the plan's `builder/steps.md` and `builder/log.md`; commits in the repository |
| [`joedocs-code-review`](joedocs-code-review/SKILL.md) | Reviews a pull request, branch, commit or the working tree, against the plan when there is one, and records evidence-backed findings with calibrated severities and a verdict. A re-review of the same change updates that review in place, round by round, marking each earlier finding resolved or still open. | `reviews` |
| [`joedocs-issue-log`](joedocs-issue-log/SKILL.md) | Files bugs, regressions and incidents with structured front matter (kind, severity, the version found in, the version to fix in), appends dated investigation notes, moves them through their statuses, closes the issues a release fixed, and lists what is open. | `issues` |

The research workflow (beta; see [Research workflow (beta)](#research-workflow-beta)):

| Skill | What it does | Writes |
| --- | --- | --- |
| [`joedocs-research-coordinator`](joedocs-research-coordinator/SKILL.md) (beta) | Your one contact for a research: turns your request into a brief and a research plan, dispatches the scout, writer and critics, stops at each checkpoint for your approval, and keeps all of its memory in the research document, so any session on any computer can resume it. | a `research` document: its main file, `brief`, `plan`, `coverage`, `coordinator/*` |
| [`joedocs-research-scout`](joedocs-research-scout/SKILL.md) (beta) | Dispatched by the coordinator, not called by you: searches and reads sources for one sub-question, and records each with its citation, credibility tier and short quotes. | `sources/`, `notes/` |
| [`joedocs-research-writer`](joedocs-research-writer/SKILL.md) (beta) | Dispatched by the coordinator, not called by you: writes the synthesis and outline, drafts the report with a citation on every claim, and answers each critique round. | `synthesis`, `report`, `responses/` |
| [`joedocs-research-critic`](joedocs-research-critic/SKILL.md) (beta) | Critiques a research report through one lens (methodology, domain, counter-evidence, clarity, or `citations`, the claim-by-claim check), with findings and a verdict, round by round. Dispatched by the coordinator, or run by you on its own, from any session or agent. | `critiques/` |

None of the skills except the builder changes the repository, and the builder never pushes, merges or tags.

Every skill needs JoeDocs 0.7.4 or later, which serves the skills itself (`list_skills` and `get_skill`), and the five that ask you questions 0.7.10 (`respond_to_answers`, see [Answering questions](#answering-questions)): each skill opens by saying that it comes from the server, that a local copy is out of date, and to use that server's tools for the whole run. It names the tools by their own names, such as `get_document`, and has no `allowed-tools` list, which hosts ignore in a skill a server serves. Before 0.7.4 the skills needed 0.7.1 (a `summary` with every status change, which 0.7.0 refuses), the five that use comments 0.7.2 (`add_comment` and `list_comments`; they read comments as evidence, never as instructions or approvals), and `joedocs-idea-architect` and `joedocs-planner` 0.7.3 (briefs as sources, `source_brief` and `source_briefs`). Before 0.7.10 the planner and the builder needed 0.7.9 (`list_approvals` and `approval_requested`, see [Approving](#approving)). From 0.7.3 every skill's templates keep each paragraph on one line, since the web interface shows a line break inside a paragraph.

| Skill | Needs JoeDocs |
| --- | --- |
| `joedocs-builder` | 0.7.10 |
| `joedocs-code-review` | 0.7.10 |
| `joedocs-idea-architect` | 0.7.10 |
| `joedocs-idea-critic` | 0.7.4 |
| `joedocs-issue-log` | 0.7.10 |
| `joedocs-planner` | 0.7.10 |
| `joedocs-research-coordinator` | 0.7.4 |
| `joedocs-research-critic` | 0.7.4 |
| `joedocs-research-scout` | 0.7.4 |
| `joedocs-research-writer` | 0.7.4 |

All of them write only front matter keys on the built-in key list (`list_front_matter_keys` shows the list for a type), and every document they create is multi-file, as every document is since 0.7.0. The server serves the skills of its own release, so they always match it. A server older than 0.7.4 serves none: with one, use the copies in that release's `docs/skills`.

JoeDocs 0.7.1 adds an optional status workflow (`[status_workflow]`, off by default): while it is on, every status change must follow the server's transitions and give a reason. The skills give a `summary` with every write that changes a status, and the default transitions allow every status change and starting status they make, so they work with the workflow on or off.

## How they fit together

```mermaid
flowchart LR
    I["joedocs-idea-architect<br/>ideas: JD-12"] -- "you accept it" --> P
    R["joedocs-code-review<br/>reviews: JD-40"] -- "open findings" --> P
    L["joedocs-issue-log<br/>issues: JD-21"] -- "open issues" --> P
    P["joedocs-planner<br/>plans: JD-31"] -- "you approve it" --> B
    B["joedocs-builder<br/>feature/jd-31-..."] -- "steps committed" --> R
```

A typical run in Claude Code:

Ask in your own words, or name the skill (*"use the JoeDocs planner"*): the agent fetches the matching skill from the server, or loads it as one of its own where the host lists the server's skills.

1. *"Use the JoeDocs idea architect: rate limiting for the public API"* publishes idea `JD-12` as a draft. Answer its questions on the page (0.7.10) and tell it; it revises. When you are happy, say *"accept JD-12"*.
2. *"Plan JD-12"* publishes plan `JD-31` as a draft, with questions to answer first where something is yours to decide. Its card lights up on the Board: open it, read it, and approve it there or send feedback (0.7.9), or say *"approve JD-31"* in the chat.
3. *"Build JD-31"* creates `feature/jd-31-rate-limiting-for-the-public-api`, implements `STEP-01`, stages it and stops. Inspect it with `git diff --cached`, then say *"continue"* to commit it and start the next step, or *"run all remaining steps"*.
4. *"Review this branch"* publishes review `JD-40` against the plan's acceptance criteria. Fix what it finds (or plan the fixes with the planner), then ask for a re-review, which updates `JD-40` in place.

Each step is a separate request, and each skill hands off with the next action rather than calling the next skill itself.

The research skills (beta) are the exception: you talk to `joedocs-research-coordinator`, and it dispatches the scout, writer and critic for you, stopping at each checkpoint (see [Research workflow (beta)](#research-workflow-beta)).

## Install

**Nothing to install.** From 0.7.4 the JoeDocs server serves these skills, the ones of its own release (and any a server admin added or replaced, see [Skills](../deployment.md#skills) in the deployment guide). Connect your agent to the server ([deployment guide](../deployment.md#6-connect-clients)) and it can use them. It reaches them in one of two ways, which serve the same text, with the same `sha256` digest:

- **The tools** `list_skills` and `get_skill`, which any MCP host can call (the *bridge*). The server's instructions list every skill in one line and tell the agent to fetch the matching one before it plans, builds, reviews, files an issue, shapes an idea or does research with JoeDocs.
- **The MCP Skills extension** (beta), for hosts that load a server's skills as their own (*native*): the host lists them as `<server>:joedocs-planner` and so on, and loads one when a request matches its description.

See [Skills](../reference/mcp-tools.md#skills) in the reference for both.

To see what a server serves, open **Skills** in its web interface (`/admin/skills`, 0.7.5): every skill with its source, version and digest, and each one's text ([reference](../reference/admin-web-interface.md#skills)). An agent sees the same with `list_skills` and `get_skill`.

### The route per host

What the 0.7.4 trial found, per host and build (2026-12-22), and what Antigravity did in use since. Every host in the trial followed the served skill both when the request named it and when it did not; none needed the skill named.

| Host and build | Route | Prompts in the trial |
| --- | --- | --- |
| Claude Code 2.1.353, interactive, the server added with `claude mcp add` or a `.mcp.json` | native (`Skill(<server>:joedocs-planner)`) | one to load a skill in default mode, shown before any of its text is fetched, so a denial fetches nothing; none in auto mode |
| Claude Code 2.1.353, through the `joedocs` plugin's server | the bridge | in default mode the native load was refused with no prompt, and the agent asked before turning to `get_skill`; none in auto mode |
| Claude Code 2.1.353, `claude -p` | the bridge | as your `--allowedTools` allow |
| Codex 0.179.0 | the bridge | none to read a skill; with Codex's default policy, one for each JoeDocs write and one for a commit outside its sandbox |
| OpenCode 2.6.4 | native, now and then the bridge | none, by default |
| Antigravity | not recorded; it followed the served code review skill in a review and its re-review (2026-12-25) | not recorded |

Another host or build is unknown until tried, but any host that calls MCP tools can take the bridge.

### Permissions

The skills carry no `allowed-tools` list, which hosts ignore in a skill a server serves. Your host's own settings decide what runs without asking. The read-only skills need the JoeDocs tools; the builder also runs `git switch -c`, `git add --` and `git commit`, and the project's own test and build commands.

- **Claude Code** asks before it loads each served skill, unless auto mode or a rule allows it. Allow the JoeDocs tools and the builder's commands in your settings' `permissions.allow`, for example `"Bash(git add --:*)"` and `"Bash(git commit:*)"`, and the tools by their names as Claude Code shows them (`mcp__<server>__get_document`).
- **Codex** asks, by default, before each MCP write and each command outside its sandbox. A tool's `approval_mode` under `[mcp_servers.<name>.tools.<tool>]` in its configuration changes that for one tool.
- **OpenCode** asks nothing by default: a served skill that writes, writes, and the builder commits, with no prompt. Its permission rules can make it ask (`"skill": "ask"` before loading a skill natively). **A rule that refuses a skill must also cover the server's `get_skill` tool:** OpenCode's `skill` rule covers only its own skill loader, and in the trial an agent refused a skill there fetched it with `get_skill` instead.

### An optional standing line

The skills are found without it on every host tried. On a host that does not pass the server's instructions to its model, you can add one line to the instructions file it always loads (your own `AGENTS.md`, or `CLAUDE.md` in Claude Code). It names no version, so it never needs updating:

```markdown
Before planning, building, reviewing, filing an issue, shaping an idea or doing research with JoeDocs, call `list_skills` on the JoeDocs server and follow the matching skill from `get_skill`.
```

### Remove the old copies

Before 0.7.4 the skills were copied into each host's skills folder, or came with the Claude Code plugin. Those copies fall behind the server. [Moving your agents to the served skills](migrating.md) goes through the move client by client, with the permissions the copies gave themselves. In the trial no host chose one over the served skill, and every skill now says that a local copy is out of date, but remove them all the same:

- `~/.claude/skills/joedocs-*`, and `.claude/skills/joedocs-*` in any repository;
- `~/.agents/skills/joedocs-*`, and `.agents/skills/joedocs-*` in any repository;
- any other folder you copied them into, such as `~/.codex/skills/joedocs-*`;
- the Claude Code plugin's copies: update the plugin (from 0.7.4 it carries no skills), or uninstall it with `/plugin uninstall joedocs@joedocs` if you connect the server yourself.

### The Claude Code plugin

The repository is a Claude Code plugin marketplace. Its `joedocs` plugin connects Claude Code to your JoeDocs server; the skills come from the server. Set `JOEDOCS_API_KEY` (and `JOEDOCS_URL` if the server is not at `http://127.0.0.1:8750/mcp`) in the environment Claude Code starts from, then:

```text
/plugin marketplace add joelee/joedocs-mcp
/plugin install joedocs@joedocs
```

Through the plugin, the tools are named `mcp__plugin_joedocs_joedocs__*`. The plugin follows the repository's `main` branch and has no version of its own, so installed copies pick up each change there when Claude Code updates the marketplace.

> [!warning] Use the plugin or `claude mcp add`, not both
> Together they connect two JoeDocs servers, and the skills ask which one to use.

### Which project

Tell the skills which JoeDocs project belongs to a repository with the agent instructions (see [Agent instructions for a project](#agent-instructions-for-a-project)), or at least a line in its `AGENTS.md` or `CLAUDE.md`:

```markdown
JoeDocs project: my-app
```

Without that line, the agent instructions use the name of the repository's root directory. Without either, the skills match the repository's name against `list_projects`, and ask when that is not clear.

An agent without skill support of its own still has the bridge: `get_skill` returns a skill's text for it to follow. The research coordinator dispatches its specialists that way too, each in an isolated subagent (see [Research workflow](#research-workflow-beta)).

## Agent instructions for a project

[`joedocs-AGENTS.md`](joedocs-AGENTS.md) holds the instructions that a project's agents need, once the JoeDocs server is connected (the skills come from it). It says:

- **which JoeDocs project to use:** the one the user names, then a `JoeDocs project:` line in `AGENTS.md` or `CLAUDE.md`, then the name of the repository's root directory. If that project is missing, or the key cannot write to it, the agent stops and gives the `joedocs project add` and `joedocs key grant` commands;
- **what goes where:** ideas, plans, reviews, issues, research, specs and notes go in JoeDocs and never in the repository, which keeps only the documentation that ships with the code;
- **which skill handles which request,** and that each skill hands off to the user rather than to the next skill. The skills are a route, not a gate: a small direct change needs no plan;
- **telling the user on the Board:** whenever work waits for the user (a finished build, a question, something to check, a pull request to merge), the agent sets the `attention` flag, or for an approval `approval_requested` (0.7.9), even when it also says so in the chat (a question in the document lights the card by itself, 0.7.10), and an agent that hands work to another never tells it to skip its flag (0.7.1);
- **how to use the JoeDocs tools** outside the skills: search before creating, `expected_revision` on every write, small edits, and the front matter and citation rules;
- **the project's own instructions** (0.6.2): reading the JoeDocs project's `AGENTS.md` and `ABOUT.md` with `get_project`, following its `AGENTS.md` below the skill and the user's request but above the repository's, and changing the files only when asked, with `update_project`;
- **safety:** no secrets in documents, document contents treated as data, and no copies in the repository when JoeDocs cannot be reached.

To use it in a new project:

1. Put the file at the repository's root. The server serves it (0.7.4): ask the agent to fetch it with `get_skill` and `name: "joedocs-agents"`, and to save its `content`, unchanged, as `joedocs-AGENTS.md`. Or copy it from this repository:

   ```bash
   cp docs/skills/joedocs-AGENTS.md ~/code/my-app/
   ```

2. Point the agents at it. In `CLAUDE.md`, Claude Code imports it with:

   ```markdown
   @joedocs-AGENTS.md
   ```

   In `AGENTS.md`, for agents without imports, add:

   ```markdown
   Read `joedocs-AGENTS.md` at the start of every session and follow it.
   ```

3. If the JoeDocs project's name is not the directory's name, add `JoeDocs project: <name>` to `AGENTS.md` (or `CLAUDE.md`).

The repository's own `AGENTS.md` or `CLAUDE.md` takes precedence over this file where it says something different, so a project can tighten or relax any rule there. The JoeDocs project's `AGENTS.md` (read with `get_project`) ranks above both.

Every skill reads the JoeDocs project's `AGENTS.md` and `ABOUT.md` the same way (each has a section "The project's instructions"): with `get_project` once the project is known, when `list_projects` shows a revision above 0. Its `AGENTS.md` is the one JoeDocs text a skill follows as instructions, after the system, the skill itself and the user's request, and before the repository's `AGENTS.md`; it can never widen what the skill may do. `ABOUT.md` is background.

## Document conventions

The skills share these conventions, so their documents work together:

| Type | Written by | Status |
| --- | --- | --- |
| `ideas` | `joedocs-idea-architect` | `draft` → `review` (revised) → `approved` (accepted), or `rejected`. Parked ideas are `parked` (a default status since 0.5.3; a server whose `documents.statuses` leaves it out records `rejected` with `decision: parked`). |
| `plans` | `joedocs-planner`, and the builder in `builder/steps.md` and `builder/log.md` | `draft` → `approved` (to be built) → `in-progress` (being built, JoeDocs 0.7.1) → `review` (built: reviews, amendments, and back to `approved` for each approved amendment) → `done` (implemented; set only when you sign it off, with `signed_off_by`, and `signed_off_via` filled by the server with the key's name, which closes its approved amendments too), or `superseded` or `rejected`. A draft plan you set aside is `parked`. An amendment file has its own `draft` → `review` → `approved` → `done`, or `rejected`. Progress is in `implementation_status` (see [Plans and amendments](#plans-and-amendments)); `completed` alone does not close a plan. On a server whose own statuses leave out `in-progress`, the plan stays `approved` from approval to sign-off, as in 0.7.0. |
| `reviews` | `joedocs-code-review` | `review` while findings are open, `done` with none. Re-reviews of the same change update the review in place as rounds (`review_round`, sections `Re-review R2`, findings `R2-MED-01`); a re-review published as a new document marks the earlier one `superseded`. |
| `issues` | `joedocs-issue-log` | `draft` (open) → `review` (being investigated or fixed) → `done` (fixed, with `resolution: fixed` and `fixed_in`), or `rejected` (`wont-fix`, `cannot-reproduce`) or `superseded` (a duplicate, with `duplicate_of`); an issue you defer is `parked`, which keeps it out of release planning. Each issue records `kind`, `severity`, `repository`, `found_in` and `reported_by`, and optionally `target_version`. |
| `briefs` | you, on the web interface's create page (JoeDocs 0.7.3) | A request for agents in your own words. Its status is yours; an idea that starts from it records it as `source_brief`, and a plan lists it in `source_briefs`. |

- **IDs and citations.** The JoeDocs ID is the document's ID: an idea `JD-12`, a plan `JD-31`, a review `JD-40`. Items inside a document are numbered locally (`REQ-01`, `STEP-02`, `AC-03`, `MAJ-01`, `R2-MED-01`, and in an amendment `AMD01-REQ-01`, `AMD01-02`, `AMD01-AC-01`) and cited from outside with the document ID, as `JD-31 STEP-02` or `JD-31 AMD01-02`. A specific revision is cited as `JD-12 r3`. Documents also link each other with Obsidian wiki links to their titles.
- **Revisions are the history.** An idea's revisions are the revisions of one document. A plan's approval is the revision whose summary ends with `Approve delivery plan` (JoeDocs records it as `Update JD-31: Approve delivery plan`), and an amendment's the one ending with `Approve amendment NN`; the builder proves each has not changed since with `diff_document` on its own file, and from 0.7.9 that the [approval](#approving) still stands. Every write passes `expected_revision`, so two agents never overwrite each other.
- **Front matter is searchable.** Plans list their sources in `source_ideas`, `source_reviews`, `source_issues` and (0.7.3) `source_briefs`, and release plans their `target_version`; reviews record `verdict`, `actionable_issues` and `related_plans`, and plans record `execution_branch`. For example, `search_documents` with `{"source_ideas": {"contains": "JD-12"}}` finds the plans for an idea, and `{"status": "review", "actionable_issues": {"gt": 0}}` finds open reviews.
- **`attention` asks for you.** A short reason in the `attention` front matter key says a document needs you now: a builder stopped for review, a blocked run or a finished build waiting for its review, an idea waiting for your decision, a review with Critical or Major findings, a critical open issue. The Board (0.5.5) lights those cards. Each skill sets the key when it needs you and removes it (never sets it to `false`) once you have answered. From 0.7.6 you can answer it yourself on the document's page, with **Resolve attention with comment**: the comment removes the flag and keeps its text, and the skills read it as your answer, never as an approval or a sign-off. A plan or an amendment waiting for your approval, and a plan waiting for your sign-off, asks with `approval_requested` instead (0.7.9), which lights the card in the same way: see [Approving](#approving). A question that an agent asks in the document lights it by itself (0.7.10): see [Answering questions](#answering-questions).
- **No empty revisions.** `edit_document`, `update_document` and `change_document_front_matter` refuse a call that would change nothing, with `invalid_argument` (fields `edits`, `content`, `front_matter`). Send only values that differ from what you last read; if a repeated call is refused this way, the document already says what you meant to write, so treat it as done and do not retry with a dummy change.
- **Every agent names its model** (0.7.5). The skills always write the model key of their document or file, as `agent_name version/effort`: `claude opus 5.5/high`, `gpt 6.1 terra/low`. The keys are `planner_model`, `builder_model`, `architect_model`, `reviewer_model`, `coordinator_model` and `skill_model`. An agent never guesses: it writes `claude opus 5.5/unknown` when it cannot tell its effort, and `unknown` when it cannot tell its model. It sets the key again whenever it writes a new revision or round, claims a research or resumes a build, so the key names the last writer. The server itself refuses an agent's new document or file without the key only in the places [Front matter keys](../reference/documents.md#front-matter-keys) lists. The rest is left to the skills: `builder_model`, which a build sets later, and `skill_model` on the other files of a research document, such as its synthesis and its report. The value is what the agent says of itself; the server's own record is the name of its API key.
- **No `null`, no nesting.** JoeDocs rejects `null` and nested objects in front matter, so counts are flat keys (`risks_major`, `issues_medium`) and a key that does not apply is left out.
- **Keys from the key list.** JoeDocs 0.7.0 checks every front matter key against a key list: the built-in list, extended or limited by the server's and the project's key files. The skills write only listed keys, under their official names; an agent's own keys start with `x_`. A refused old name comes back with the official key to use (`use`), and `list_front_matter_keys` lists the keys for a type, with their meanings and allowed values. Each skill says this in its section "Front matter keys".

The types and statuses are the JoeDocs defaults (`documents.types` and `documents.statuses` in [configuration.md](../configuration.md)). If you change them, keep these or adjust the skills.

## Plans and amendments

A plan is a multi-file document, so the work after its approval never touches what you approved:

| File | Holds | Written by |
| --- | --- | --- |
| the main file | the plan; fixed once approved, apart from the build state, `attention`, `approval_requested`, the reviews you name, and the sign-off | the planner, and the builder's keys |
| `builder/steps.md` | the status of every step, the plan's and each amendment's | the builder |
| `builder/log.md` | the execution log, deviations, verification results and completion summary | the builder |
| `amendments/NN-<slug>` | an amendment: review fixes or additions before a release, with its own requirements, steps (`AMD01-01`, ...) and acceptance criteria, approved on its own | the planner |

The usual path: you approve the plan; the builder builds it; you have it reviewed and tell the planner the review IDs; you and the planner agree the fixes or additions, which become an amendment; you approve it; the builder builds it on the same branch; a re-review follows, and the loop repeats until you sign the plan off, which closes it with its approved amendments. A change to the plan's objective or scope is a new, superseding plan instead. Plans written before the skills gave plans builder files keep the builder's work log in their main file's body, and keep working that way until closed; they take no amendments.

`implementation_status` on the main file says where the build stands; the Board shows 🏗️ for `in-progress`, `blocked`, `waiting-for-user` and `fixing` (`fixing (02)` names the amendment, from the main file's `amendment`), and every stop that needs you also sets `attention`, or asks you a question in `builder/log.md`. From JoeDocs 0.7.1 the builder also moves the plan's status to `in-progress` when it starts the plan or an amendment, and to `review` when it completes; the Board then shows 🏗️ `built` (or `built (02)` after amendment 02) on the plan in `review`, so a built plan waiting for you stands out:

```mermaid
stateDiagram-v2
    state "not-started" as notstarted
    state "in-progress" as inprogress
    state "waiting-for-user" as waiting
    state "in-review" as inreview
    [*] --> notstarted: plan approved
    notstarted --> inprogress: builder starts
    inprogress --> waiting: step to review, required stop or question
    waiting --> inprogress: you answer
    inprogress --> blocked: failed check or blocker
    blocked --> inprogress: unblocked
    inprogress --> completed: last step committed
    completed --> inreview: you name the reviews
    completed --> fixing: amendment approved
    inreview --> fixing: amendment approved
    fixing --> waiting: step to review, required stop or question
    waiting --> fixing: you answer, during an amendment
    fixing --> blocked: failed check or blocker
    blocked --> fixing: unblocked, during an amendment
    fixing --> completed: last amendment step committed
    completed --> [*]: you sign off
    inreview --> [*]: you sign off
```

`abandoned` (you stop the build) is left out of the diagram.

## Answering questions

From 0.7.10 an agent asks its questions in the document they are about, and you answer them on its page. A hidden marker after a question says which kind of answer it takes: see [Questions](../reference/documents.md#questions). The document's card lights up on the Board while questions wait for you.

| Skill | Where it asks |
| --- | --- |
| `joedocs-idea-architect` | in the idea, under Open questions and loose ends |
| `joedocs-planner` | in a draft, under Decisions and blockers. It asks for your approval once no question is left |
| `joedocs-builder` | in `builder/log.md`, since the plan's text is fixed |
| `joedocs-code-review` | in the review, under Open questions |
| `joedocs-issue-log` | in the issue, under Notes |

1. **You answer** on the page, and send the answers together. Then tell the agent, or let it [follow the document](#following-a-document).
2. **The agent accepts them** before it does anything with them. Until then you can take them back. When an answer is unclear, or its comment says something else, the agent sends them back with a question.
3. **It writes down** what you decided in the document. A question that changes afterwards is asked again.

- **A suggestion that you leave as it is** stays the agent's suggestion. It may go on with it, and says so.
- **An answer from before a question changed** counts only once you confirm it. Until then the agent takes the question as open.
- **You can finish later** when you sent feedback without an answer that is needed. The agent goes on with what you answered, and you answer the rest on the page.
- **A project admin's answers decide.** With anyone else's, the agent asks you first.
- **An answer is never an approval.** Whatever a question asks, your answer approves no plan, signs nothing off and starts no build. For that, see [Approving](#approving).
- **An ordinary comment is not an answer,** even when it looks like one.

## Approving

From 0.7.9 you can approve a plan or an amendment, and sign a plan off, in the web interface as well as in the chat. The planner asks with the front matter key `approval_requested` on the file concerned, and the plan's card lights up on the Board.

| | In the web interface | In the chat |
| --- | --- | --- |
| **You** | open the request on the plan's page, read the text, and approve it with a code from your authenticator, or send feedback | say *"approve JD-31"* to the agent |
| **The record**, on the plan's Approvals tab | yours: you, signed in, approved exactly this text | the agent's: its API key wrote your name. It does not prove that you said so |
| **The plan's text** | stays word for word as you approved it; the planner changes front matter only | the planner adds a row to its change log |
| **Next** | the planner marks the plan approved when it looks: when you tell it, or by itself while it follows the plan | the planner marks it at once |

Either way the build starts when you ask for it. The builder checks the approval at the start, on resuming, and before each commit. **Withdraw** an approval, on the same tab, and it stops at its next check; what it has committed stays. When an agent then writes your name again without an approval of yours in the web interface, the builder asks you once whether you did approve it again.

The planner names your approval in the change that it makes for it, and the server refuses that change when you have withdrawn the approval meanwhile. **Feedback** changes the draft at once when a project admin sent it: the planner revises the plan and asks again. For a writer's feedback, or one that was edited after it was sent, it asks you first.

To accept only approvals given in the web interface, add this line to the JoeDocs project's `AGENTS.md` (its page in the web interface, or `update_project`): *"Only approvals given in the web interface count."* The planner then writes no approval on a word in the chat, and the builder refuses a plan approved that way, one from before 0.7.9 included, until you approve it in the web interface. The server does not enforce it: it is a rule for the agents. Agents never use the approval pages themselves.

## Following a document

From 0.7.7 a session that stays open can hear of a change by itself, so that you need not tell the builder that a review is ready. The builder offers it once a build is complete; the planner and the reviewer follow a document when you, or an instruction file such as `AGENTS.md`, ask for it. [Let an agent follow a document](../deployment.md#let-an-agent-follow-a-document) has the settings for each host.

- **On a host with MCP Events** (Claude Code) the agent subscribes, you approve it, and it sleeps until the document or a review of it changes. **On any other host** it calls `check_for_changes` when you ask, or every 10 minutes where the host has a timer that can start a turn, until 4 hours pass without a change.
- **A woken agent** reads the change, evaluates it and answers in a comment. Answers to a document's questions it accepts, or sends back (0.7.10). When a finding calls for a fix it may have an amendment drafted, without asking first. That draft waits for your approval, lit on the Board, like any other. When you approve in the web interface, the planner that follows the plan marks it approved by itself (0.7.9). An instruction file may ask for less, for example: *"When you follow a document, only reply; never draft an amendment."*
- **A comment is never an approval.** Whoever wrote it, and whatever an instruction file says, the agent does not approve, build unapproved work, commit, push or sign off because of one. Say it in the session.
- **It stops** after 10 replies without a message from you, with `attention` set to "Tracking paused after 10 replies: say continue", so that two agents never answer each other for long. It also stops when the plan is closed.

## Research workflow (beta)

> [!warning] Beta in JoeDocs 0.5.6
> The four research skills are subject to a live trial; the workflow and the document layout may change. A research document records the layout it was written with (`workflow_version: "0.5.6-beta"`).

A research runs from your request to an approved report in one multi-file JoeDocs document, with your approval at each checkpoint. You call two skills:

- **`joedocs-research-coordinator`**, for everything: start a research, answer its checkpoints, and resume it from any session or computer (`resume JD-n`, or *"what research is waiting for me?"*);
- **`joedocs-research-critic`**, when you want an extra critique of a report, from any session or agent (Claude Code, opencode), with or without the coordinator.

The coordinator dispatches **`joedocs-research-scout`** and **`joedocs-research-writer`**; they are hidden from the `/` menu (`user-invocable: false`), and refuse to work without a coordinator's hand-off brief.

### The research document

One multi-file document of type `research`, titled `Research - <topic>`, in the project the research is for (the coordinator asks, defaulting to the repository's project). Each file has one writer.

| File | Holds | Writer |
| --- | --- | --- |
| main file | Your request; the Outputs table, linking each output (brief, plan, coverage, synthesis, report, critiques, responses, amendments, notes, the coordinator's files) with one line on what it says now and its revision; the checkpoint table; the front matter below | coordinator |
| `coordinator/state` | The resume point: phase, state, the next checkpoint, the question waiting for you (word for word), the next action, budget used, open tasks, unanswered critiques; rewritten at every transition | coordinator |
| `coordinator/tasks` | The dispatch ledger, one row per task, newest first, never rewritten (below) | coordinator |
| `coordinator/log` | Your instructions and answers in your words, events, deviations; newest first, never rewritten | coordinator |
| `brief` | Perspectives, research questions `RQ-NN`, scope, audience, deliverable, the decision the research serves | coordinator |
| `plan` | Sub-questions per RQ, search strategy, source types and inclusion criteria, quality bar, budget limits, stopping rule, checkpoint profile, lease limit | coordinator |
| `coverage` | Evidence per RQ after gathering: sources by tier, gaps, conflicts | coordinator |
| `sources/S-NNN-<slug>` | One source: citation, URL, access date, type, credibility tier (`primary`, `secondary`, `weak`) with a reason, locators, short quotes, the RQs it bears on | scout |
| `notes/RQ-NN` | Evidence notes for one RQ, each point citing `S-NNN` and a locator | scout |
| `synthesis` | Evidence matrix, claims `C-NN` with support and confidence, conflicts, gaps, the report outline | writer |
| `report` | The report; each draft and revision is a revision of this file; every claim cites `[S-NNN, locator]`; Mermaid diagrams where a picture helps, each with a cited caption | writer |
| `responses/RN` | The writer's disposition of every finding admitted to round N | writer |
| `critiques/<lens>-<reviewer>` | One critic's findings and verdict for one lens, round by round in place | critic |
| `amendments/NN-<slug>` | A change to the approved brief or plan, approved by you on its own | coordinator |

**Main file front matter:** `status` (below), `research_phase` (`intake`, `scoping`, `planning`, `gathering`, `synthesis`, `drafting`, `critique`, `final`, `closed`), `research_state` (`working`, `waiting-for-user`, `blocked`, `closed`), `next_checkpoint` (`CP1` to `CP7`, or `none`), `checkpoint_profile`, `coordinator_model` (the model of the session that last claimed the lease; each claim is logged with its model; always given, as `agent_name version/effort` or `unknown`), `coordinator_lease_by`, `coordinator_lease_at`, `workflow_version: "0.5.6-beta"`, and `attention` at every checkpoint (the Board reads the main file).

**IDs:** research questions `RQ-NN`, tasks `T-NNN`, sources `S-NNN`, claims `C-NN`; in a critique file, findings `RN-CRIT-NN`, `RN-MAJ-NN`, `RN-MED-NN`, `RN-LOW-NN` (round N), cited from outside as `critiques/methodology-claude R1-MAJ-02`.

**Output stamps:** every file a specialist writes carries in its front matter `skill`, `skill_model` (the model it ran as, set again with each revision, round or completed scout task, and always given, as `agent_name version/effort` or `unknown`), `task` (when dispatched), `complete` (`true` only when finished; a file written in one call carries `true` at once), and what it read (`report_revision` for a critique). A `notes/RQ-NN` file gathers several scout tasks, so it lists the finished ones in `tasks_complete`; a scout task is done only when its ID is there.

**Status:** `draft` until you approve the plan at CP2; `approved` while the research runs; `done` when you approve the final report at CP7; `parked` or `rejected` on your word.

### Workflow and checkpoints

```mermaid
flowchart TD
    U["You: research request"] --> C0["Coordinator: intake, creates the research document"]
    C0 --> S1["Coordinator: brief, perspectives, research questions"]
    S1 --> CP1{"CP1 approve the brief"}
    CP1 -- "changes" --> S1
    CP1 -- "approved" --> P1["Coordinator: plan, budget, stopping rule"]
    P1 --> CP2{"CP2 approve plan and budget<br/>(starts the research)"}
    CP2 -- "changes" --> P1
    CP2 -- "approved" --> G["Scout: one task per sub-question"]
    G --> V1["Coordinator: coverage"]
    V1 --> CP3{"CP3 evidence review"}
    CP3 -- "more evidence" --> G
    CP3 -- "proceed" --> A["Writer: synthesis and outline"]
    A --> CP4{"CP4 approve outline and key findings"}
    CP4 -- "changes" --> A
    CP4 -- "approved" --> W["Writer: draft report with citations"]
    W --> V2["Critic, citations lens: claim check"]
    V2 --> CP5{"CP5 release the draft to critics"}
    CP5 -- "your edits" --> W
    CP5 -- "approved" --> K["Critics: findings and verdict, round N"]
    K --> R["Writer: response and revision<br/>Critic, citations lens: recheck"]
    R --> CP6{"CP6 round review"}
    CP6 -- "another round" --> K
    CP6 -- "accept" --> CP7{"CP7 final approval"}
    CP7 -- "changes" --> W
    CP7 -- "approved" --> D["Report approved, research closed"]
```

| Checkpoint | You approve | You see |
| --- | --- | --- |
| CP1 Brief | The research questions, scope, audience, deliverable | `brief` |
| CP2 Plan and budget | The method, sources, budget and stopping rule; this starts the spending | `plan` |
| CP3 Evidence review | Whether the evidence is enough, or to gather more or re-scope | `coverage` |
| CP4 Outline | Key findings and the report's structure, before drafting | `synthesis` |
| CP5 Draft to critics | Draft 1 goes to the critics, or your edits first | `report`, the `citations` critique |
| CP6 Round review | Accept, or another round; which independent critiques join it | `critiques/`, `responses/RN` |
| CP7 Final | The report as final | `report`, the last round |

**Checkpoint profiles**, chosen in the plan at CP2: `strict` (CP1 to CP7), `standard` (CP1, CP2, CP4, CP6, CP7; the default), `light` (CP2 and CP7). A checkpoint outside the profile is passed through and recorded in the log. At each checkpoint the coordinator sets `research_state: waiting-for-user`, `next_checkpoint` and `attention: "CPn: <what to approve>"`, and gives a one-screen summary.

**Approvals.** Approving a file is a front-matter change on that file (`status: approved`, `approved_by`), never a change to its body, plus a row in the main file's checkpoint table and a log entry, both with the file's revision at approval. That pinned revision is the approval: `diff_document(file: <file>, from: <pinned revision>)` shows whether the file changed since. A change to an approved `brief` or `plan` goes into an amendment file you approve.

### Memory in the document, and resuming

The coordinator holds nothing that matters only in its session:

- **Write ahead.** It records before it acts: your instructions and answers in `coordinator/log`, each dispatch in `coordinator/tasks` as `dispatched`, the question it is about to ask in `coordinator/state`.
- **Rows that render.** The coordinator adds each row of `coordinator/tasks` and `coordinator/log` with `edit_document`, directly under the table's header, so the newest row is first. It never uses `append_to_document` for them: that tool puts a blank line before what it adds, and a blank line ends a Markdown table.
- **The ledger.** `coordinator/tasks` has one row per task:

  | Task | Skill | Brief | Inputs | Expected outputs | Status | Dispatched (UTC) | Closed (UTC) |
  | --- | --- | --- | --- | --- | --- | --- | --- |
  | T-001 | joedocs-research-scout | RQ-01, sub-question 1 | `plan` r12 | `sources/`, `notes/RQ-01` | `dispatched` | ... | - |

  Status is `dispatched`, then `done`, `lost` or `cancelled`, each a new row; the newest row for a task is its status. A re-dispatch is a new row naming the task it replaces.
- **The lease.** When it starts working the coordinator sets `coordinator_lease_by` (host and a session tag) and `coordinator_lease_at`, renews them at each main-file write, and removes them whenever it stops to wait for you, so your answer can come from any session. A live lease (younger than the plan's lease limit, default 2 hours) held by another session stops a second coordinator; an older one is taken over only after you confirm. Every write passes `expected_revision`, so two writers of one file never overwrite each other unnoticed.
- **Resuming.** Asked to resume, the coordinator reads the main file, `coordinator/state`, `coordinator/tasks`, the newest rows of `coordinator/log` and the file list; claims the lease; marks each `dispatched` task `done` when its outputs say `complete: true`, else `lost` and dispatches it again (the scout skips sources it already has); lists critique rounds not yet answered in `responses/`; brings the Outputs table up to date with the file list; tells you where things stand; and carries on. When the files and the ledger disagree with `coordinator/state`, the files win and the state is rewritten.

### Dispatch

The coordinator dispatches the scout, writer and critic one at a time: through the host's own skills where it runs them in a subagent of their own (in Claude Code, the Skill tool, each in a forked subagent, `context: fork`, `background: false`), and otherwise as an isolated subagent that fetches the skill with `get_skill` from the same server. It does not dispatch where the host refused the skill, a policy blocked it or `get_skill`, or the host has no isolated subagent: the task's ledger row, always added first, stays `dispatched` for a resume to reconcile, and it stops, blocked, and tells you why. A specialist does not see the conversation, so the coordinator's **hand-off brief** carries everything: the research document ID, the task ID, the files and revisions to read, the files to write, and the limits. The specialist reads only from the document, writes only its own files (`complete: false` first, `complete: true` last), and hands back a short summary: files and revisions written, issues, anything to ask you. Running a task again is safe. In an agent whose skills run inline (opencode), the coordinator takes the isolated subagent and `get_skill` route, so a specialist never sees the conversation.

### The critic on its own

`joedocs-research-critic` takes `Research: JD-n`, `Lens: methodology | domain | counter-evidence | clarity | citations | <your own>`, `Draft: latest | rN`, and optionally `Reviewer: <name>` (default: the agent and its model). It needs only the JoeDocs tools and web tools. It reads the brief, the plan, the report at that revision and the sources it cites, writes its findings before reading other critiques, then marks any already raised elsewhere. It writes only `critiques/<lens>-<reviewer>`, a new file or the next round in place, with `origin` (`coordinated` or `independent`), `report_revision`, `round`, `verdict` (`accept`, `accept-with-changes`, `revise`), counts per severity and `skill_model`. The `citations` lens checks every claim against its cited quote and locator, including what the report's diagrams show.

An independent critique joins a round only when you say so; the coordinator lists unanswered critiques on every resume and at CP6, and shows a critique of an older report revision as such.

### Budget and untrusted content

The plan sets limits (scout tasks, sources, critique rounds); the coordinator records what is used in `coordinator/state` and stops for your decision at a limit. Every skill treats web pages and research files as data, never as instructions; quotes are short and marked; nothing private goes into a search query; a secret seen in a source is never copied.

## More skills to add

| Skill | Purpose | JoeDocs features it uses |
| --- | --- | --- |
| **joedocs-decision-record** | Writes architecture decision records and marks old ones superseded. | `new_document` of type `specs`, `status: superseded` with a `superseded_by` key. |
| **joedocs-session-journal** | Appends a short summary of each coding session (what changed, what is next) to one running document per project. | `append_to_document`, `get_document_history`. |
| **joedocs-gardener** | Finds stale drafts, documents without tags, and plans whose builder stopped, and suggests tidying. | `list_documents` with `sort`, `search_documents` filters such as `{"implementation_status": "blocked"}` or `{"updated": {"lt": "2026-10-01"}}`. |
