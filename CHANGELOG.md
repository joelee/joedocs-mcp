# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/). Versions number the `joedocs` command line, its configuration and its MCP tools; the Rust library inside the crate is internal and may change in any release.

## [Unreleased]

## [0.7.10] - 2027-01-01

Answer an agent's questions where it asks them. An agent puts its questions in the document they are about, and you answer them on its page, one at a time in a panel beside the text, on a computer or a phone. Your answers are saved as you give them, and the agent gets them as data, not as prose to interpret. The index is not rebuilt, but the database moves to version 20, so going back to 0.7.9 needs the backup: see [0.7.9 to 0.7.10](docs/upgrading.md#079-to-0710).

### Added

- **Questions in a document** (JD-179): an agent marks a question with an HTML comment after it, such as `<!-- ua:D-01 select:Red,Green default:Red -->`, which JoeDocs, Obsidian and GitHub hide. A write that adds a mistake in a marker is refused, over MCP, in the web editor and by an upload, with the line, what is wrong and a correct example; the editor's preview says it before you save. See [Questions](docs/reference/documents.md#questions).
- **Answer an agent's questions on the page** (JD-179): each question in a document has an Answer button behind it, which opens a panel beside the text with its choices or a field, and a comment if you want one. Your answers are saved as you give them and are there in every browser you sign in with; nobody else sees them before you send them. Submit answers shows a check first, then posts them as one comment, or as feedback while some are still open. Amend answers takes them back until an agent accepts them. When an agent accepts feedback that left a needed question open, you can answer the rest later, and the accepted answers stay as they are. When a question changes, the page says "Look again", with your old answer filled in. Everyone who may comment can answer. See [Answering questions](docs/reference/admin-web-interface.md).
- **The Board lights up while questions wait for you** (JD-179), in a blue-green of its own, and says how many: "4 questions for you". It goes out when the answers are sent, and comes back when a question changes, the answers are revoked or an agent asks about them. The Overview, the card's preview and the link map say the same. No agent has to set a flag for it. A card with several reasons says them all: a request for an approval first, then questions, then the flag, which stood first before.
- **Accepted answers stand at the top of the Comments tab** (JD-179), the last one accepted first, in a part you can fold, and go back to their place when a question changes. Each comment that holds answers says where they stand: Submitted, Feedback, Returned with the agent's question, Accepted, Outdated or Revoked. It shows them as they were typed, each with a link to its question. Answers that were sent are not edited. The sender revokes them and submits again, and an admin can remove only a set that is revoked, or outdated and never accepted.
- **Agents get answers as data** (JD-179): `list_comments` gives a comment that holds a person's answers an `answers` object, with each question, the answer, the comment on it, and where the answers stand. `from` says where an answer comes from: the person gave it to this question, left a suggestion as it was, or gave it before the question changed and has not confirmed it since. `accepted_in` names the comment in which an agent accepted it before. The new tool `respond_to_answers` accepts them, or returns them with a question; after an agent accepted them they can no longer be revoked. An answer is never an approval. `check_for_changes` takes and gives `last_answers` and reports answers sent and revoked, and so does the event `document.changed` (beta). See [Answers to questions](docs/reference/mcp-tools.md#answers-to-questions).
- **A theme can set two more colours** (JD-179): `--oc-request`, the orange of a request for an approval, and `--oc-questions`, the blue-green of open questions. Without them both are as they are in JoeDocs' own theme, and every theme file works as before. See [What lights a card](docs/theme.md#3-contrast).

### Changed

- **The skills ask in the document** (JD-179): the planner, the builder, the idea architect, the code review and the issue log put their questions in the document they are about, set no flag for them, accept your answers before they act on them, and never take one as an approval. These five need a server with 0.7.10.
- **A release no longer waits for the macOS tests.** They run daily on the newest commit instead, because GitHub often has no Mac free, and one missing Mac made the whole CI run, and its badge, show as failed. Each release still builds its macOS (Apple silicon) archive on a Mac.
- **Restore finds a file by its history** (JD-179), on the History tab, with `joedocs document restore-file` and over the admin API. A file that was archived, came back and was renamed since gets its old name and text back; before, a second file was added beside it. The dialog says so before you confirm.
- **Dependencies:** Dependabot's updates of 2026-12-30: `rmcp` 3.16.0 to 3.17.0, `serde-saphyr` 3.1.0 to 3.2.0, `thiserror` 2.0.21 to 2.0.24 and `tokio` 1.54.2 to 1.55.0 (PR #91), `rpassword` 7.5.5 to 8.0.0, which reads passwords at the command line's prompts (PR #92), `taiki-e/install-action` 2.91.5 to 2.91.10 in the workflows (PR #93), and a newer Debian base of the container image (PR #90).

### Fixed

- **Back and Forward always show the page the address names** (JD-178). On a page with filters, pressing one of them while the page was still loading could change the address and leave the old results and filters under it.

## [0.7.9] - 2026-12-29

Approve in the web interface. An agent asks for an approval on a document, and you approve it or send feedback on a page, with a fresh code from your authenticator. JoeDocs keeps a record of each approval that no agent can write in your place, and shows them in a tab of their own. Approving in the agent's chat works as before, and is recorded too. The index is not rebuilt, but the database moves to version 19, so going back to 0.7.8 needs the backup: see [0.7.8 to 0.7.9](docs/upgrading.md#078-to-079).

### Added

- **Approve in the web interface** (JD-173): a file asks with the front matter key `approval_requested`, such as "Approve this plan". The request lights the document's card on the Board in orange, where an `attention` flag has the theme's warning colour, shows on the Overview and the link map, and is a notice on the document. An admin of the project opens it there, or with the button beside Actions, reads what is asked, of which file and revision and what changed since the last approval, and presses Approve, with an optional note and a code from their authenticator. It is refused when the file or the request changed since the page was opened. Approving changes neither the text nor the status: the agent that asked goes on from there.
- **Send feedback on a request** (JD-173): on the same page, with its own field and button, for admins and writers. It becomes a comment that names the request and the sender's role (`answered_request`, `answered_file` and `answered_role` in `list_comments`), and approves nothing. It is refused, with the text kept, when the file changed since the page was opened.
- **The Approvals tab** (JD-173) lists a document's approvals: who approved, which file and revision, whether a code was checked, and whether the text is still the one that was approved. Each has an ID, such as `JD-42-A3`, a file beside the document's own in the vault, and a commit in the history. Nothing edits or deletes one. See [Approvals](docs/reference/documents.md#approvals).
- **Approvals given in the chat are recorded** (JD-173): when an agent writes your name as `approved_by` or `signed_off_by`, the tab shows an approval "Recorded by the key", with the agent's key and the name it gave. The two kinds never look alike, since JoeDocs cannot know who spoke to an agent.
- **Withdraw an approval** (JD-173), of either kind, with a reason and a code. The record stays and shows as withdrawn, and the builder skill stops there.
- **`list_approvals`** (JD-173): a new MCP tool, which only reads. `check_for_changes` takes and gives `last_approval` and reports new approvals and withdrawals, and so does the event `document.changed` (beta), so an agent that follows a document wakes up when you approve.
- **An agent names the approval it acts on** (JD-173): `change_document_front_matter` takes `approval`, such as `JD-42-A3`, with the `approved_by` or `signed_off_by` it records. The server checks in the same step that the approval stands and covers this file, its text and this decision, and writes nothing otherwise, so an approval that you withdraw a moment before is not acted on. The tab then shows the two as one approval.
- **Quick links to approvals** (JD-173): `((JD-42-A3))` links to the record on the Approvals tab, opens from the top bar's search box, and finds what links to its document. `target` has `approval` in `search_documents`, `joedocs search` and the admin API.
- **`approvals.require_totp`** (JD-173): on by default. Off, being signed in is enough to approve and to withdraw, and the record says so.
- **`admin.web_toc_depth`** (JD-173): how many heading levels "On this page" lists, 3 by default.

### Changed

- **The skills ask on the page** (JD-173): the planner asks for each plan, amendment and sign-off with `approval_requested`, and marks a plan approved when it finds your approval of that very text, without a word in the chat. The builder checks the approval's record at the start, when it resumes and before each commit. It asks you when an agent recorded an approval again after you had withdrawn yours. The planner revises a draft on a project admin's feedback, and asks you first about a writer's, or one that was edited after it was sent. A project's `AGENTS.md` may say that only approvals in the web interface count, for plans from before 0.7.9 too. Both skills need a server with 0.7.9.
- **"On this page" lists heading levels 1 to 3** (JD-173), on documents and skills. Links to the deeper headings still work.

### Fixed

- "On this page" shows which heading belongs to which (JD-171): each level starts one step further in, from the page's highest. Levels 1 and 2 looked the same, and so did 4 to 6.
- A file's history and changes go on before an archive and its restore (JD-173): `get_document_history` and `diff_document` with `file`, `joedocs history` and the History tab. They began at the restore. A revision from before the archive can be restored too, with Restore on the History tab or `joedocs document restore-file`, also when the whole document was archived and brought back. It was refused, as if another file had the name.
- `diff_document` and `joedocs diff` compare one file backwards over a rename (JD-173), from a later revision to an earlier one. It was `not_found`.
- The [release signing guide](docs/release-signing.md#a-lost-key) says how to mark a lost signing key, and `just release-test` accepts it (JD-173). It refused the repository just as the guide told a maintainer to leave it.

## [0.7.8] - 2026-12-28

### Added

- **Filters in the search text** (JD-168): `type:plans cache` finds "cache" in plans only. `type:`, `status:`, `project:` and `tag:` narrow a search in `search_documents`, `joedocs search`, the admin API and the web interface; `type:plans,issues` or the prefix twice means either, and `-status:done` leaves out. They only narrow what `type`, `project` and `filters` allow. An unknown value is refused with the allowed ones: `no type "plan"; did you mean plans?` See [Filters in the text](docs/reference/search.md#filters-in-the-text).
- **The Search page explains filters in the text** (JD-168): a line above the results says what they asked for ("From your text: type plans or issues, not status done"), a prefix with no value yet lists its values, and a value still being typed gets a hint, not an error. When the text and the page's own filters leave nothing to find, it says which two exclude each other.
- **The top bar's suggestions keep to filters in the text** (JD-168): `type:plans upload` suggests plans only, and `type:plans` alone lists the five plans changed last, under "Newest". While a filter is unfinished, the list no longer says that no documents match.
- **Search tips** (JD-168): a click in the top bar's empty search box, `/` or the down arrow shows what you can type, from `"rate limit"` to `type:plans cache` and `((JD-42))`, with a link to all search syntax. The tips go as soon as you type.
- **Releases are signed** (JD-168): after each production release (pre-releases are not signed) the maintainer signs its `SHA256SUMS` with a post-quantum hybrid SSH key (ML-DSA-44 and Ed25519) and adds `SHA256SUMS.sig`. Checking it is optional and needs OpenSSH 10.6 or later; the new [release signing guide](docs/release-signing.md) shows how, how to confirm the key once outside GitHub and keep that one alone, what to do when it changes, is lost or is stolen, and how a maintainer or a fork sets one up. The README also names the git key that signs the version tags, which confirms a new release key if this one is ever lost. For maintainers, `just sign-release vX.Y.Z` checks the release and signs it.

### Changed

- **`type:`, `status:`, `project:`, `tag:` and `tags:` right before a value are no longer searched as words** (JD-168), but narrow the search. In quotes, `"type:plans"`, or after `title:` or `body:` they still are words.
- `joedocs search -status:done`, with no `--` before the query, is refused with what to type (JD-168). It was read as the option `-s` with the value `tatus:done`, and found nothing; `-type:`, `-tag:` and `-project:` likewise.
- Searching by front matter is faster: a condition no longer reads every document's front matter for each document (JD-168).
- **HTML comments are hidden** on a document's page, in the editor's Preview, in comments, in print and in the Board's card preview: `<!-- a comment -->`, within a line or over several lines and paragraphs, from the middle of a sentence too, as browsers do. Before, they were shown as text. They stay in the document, so agents read them, search finds them, and a diff, a download and the editor show them. One in code, or one that never closes, is still shown. The editor's Markdown help lists them.

### Fixed

- **The documented check of a downloaded archive checks that archive** (JD-168): the commands in the README and the deployment guide could pass on an older archive in the same folder, or on an older release's archive under the new name, and then install the one that was never checked. They now work in a new folder, check the archive's own line in `SHA256SUMS`, and require GitHub's attestation for this version's tag. They need `gh` 2.68 or later.
- **No link is left behind, and no comment deleted, by a rename** (JD-168): with `rewrite_links`, a link whose name has a comment inside, such as `[[Back<!-- x -->log]]`, stayed as it was with no word of it, and a `%%comment%%` inside a quick link's name was deleted. The rename or move is now refused whole. The message names the document with the link: take the comment out of the link, or rename without `rewrite_links`.
- After Back or Forward, the filters of Search, Documents, Archive, Users and a project's Roles work again (JD-168): their chips were missing and their pickers did not open until the page was reloaded.

## [0.7.7] - 2026-12-27

Agents that hear of a change, and quick links that go further. An agent can follow a document and sleep until it changes, or ask what changed since it last looked. Quick links reach a heading, work in searches, and follow a file that is renamed or moved. The web interface's search boxes close a quick link for you and bring back your earlier searches. Moving a file to another document now checks your role there too. No migration; the index is rebuilt once at the first start. One new configuration key, `events.extension`. See [upgrading](docs/upgrading.md#076-to-077).

### Added

- **MCP Events** (JD-164), beta and outside the stable interfaces: an agent in a host that supports the extension (`io.modelcontextprotocol/events`, SEP-3415, at `modelcontextprotocol/ext-events` commit `ce5539a`) can follow a document and sleep until it changes. The server sends one event, `document.changed`, for a new revision or comment, a status change or the `attention` flag, in the document or in a review of it, also one written later. An event names what changed, never the text. A key may have 16 streams open, and the server 64; a stream ends when its key loses access or the document is archived, and a restart loses no change. The new key `events.extension` (`JOEDOCS__EVENTS__EXTENSION`, default `true`) turns it off.
- **`check_for_changes`** (JD-164): a new MCP tool that says at once what changed in up to 20 documents, and in their reviews, since the agent last looked: new revisions with their files, new comments, a status change, and the `attention` flag set, changed or removed. It gives numbers, names and IDs, never the text.
- **Quick links to headings** (JD-164): `((JD-88#Scope))` opens a document at a heading, and `((JD-137/AMD01#AMD01-03))` a file. A heading is named by its text, by its address on the page (`scope-2`), or by the ID it starts with, such as `STEP-03`. The link shows the heading as it is now; when there is none, it still opens the document and says so. The index is rebuilt once at the first start.
- **Quick links in search** (JD-164): `((JD-137))` in `search_documents`, `joedocs search` and the admin API finds the documents and files that link to JD-137, `((JD-137/AMD01))` those that link to that file, `((JD-137)) cache` those that also hold the word, and `-((JD-137)) cache` those that do not link to it. With `include_comments: true` it finds comments too, with no other word needed. The answer's new `target` says what the link names, or why it names nothing. In the web interface, a quick link typed in the top bar opens what it names, as an ID does; the Search page lists that first, then what links to it, and the suggestions offer it.
- **Links follow a renamed file** (JD-164): `rename_document` with `file`, `new_file` and `rewrite_links: true` changes the quick links to the file, `((JD-22/items/old))` to `((JD-22/items/new))`, in every live document of the project, in the same commit. A heading in a link stays, a short form is changed only when it no longer names the file, and links to an earlier revision, in code or in comments are left alone. `relinked` lists the other documents changed. Until 0.7.6 `rewrite_links` with `file` was refused.
- **Links follow a moved file** (JD-164): `joedocs document move-file --rewrite-links`, `rewrite_links` in the admin API and a box in the web interface's Move this file change the quick links to a file that moves to another document, `((JD-22/items/old))` to `((JD-30/items/old))`, and say in which documents. Off by default. Links in the moved file itself change as part of the move. Each document with links in other files gets one `relink` revision right after it, and the move and its links are recorded together or not at all.
- **A quick link closes itself in the search boxes** (JD-164): type `((` in the top bar's search box, or in Words on the Search page, and `))` is added after the cursor. Typing it yourself moves past it, and Backspace or Ctrl+Z takes it away.
- **Earlier searches on the arrow keys** (JD-164): in an empty search box, the top bar's or Words on the Search page, Up and Down go through your last 50 searches. Enter sends the one shown; the right arrow or Space selects it, and the suggestions open. They are kept in this browser only, for you and your project set, until you sign out.
- **Short forms are listed** (JD-164): `list_front_matter_keys` and the admin API's key list give `short_forms`, the short names quick links may use for a type's files, such as `((JD-137/AMD01))`, each with its file pattern. `joedocs front-matter show` and the web interface's Front matter keys and project pages show them too.

### Changed

- **The skills follow a document** (JD-164): the builder offers it once a build is complete, and the planner and code review skills do it when asked. They say when to look, that an agent's own writes come back, that a woken agent may have an amendment drafted but never takes a comment as an approval, and to stop after 10 replies without a message from the user. [Let an agent follow a document](docs/deployment.md#let-an-agent-follow-a-document) has the settings for Claude Code and what is known of Codex, OpenCode and Antigravity.
- A quick link in a search, such as `((JD-137))`, is no longer searched as the words "jd" and "137" (JD-164). In quotes, next to an `OR`, or after `title:` or `body:` it still is.
- Checking a write's front matter keys, and drawing a page with a quick link to a file's short form, no longer read the history unless a key file changed (JD-164).
- With a project set active, a quick link to a document outside the set shows only what its author wrote, such as `JD-137 › AMD01`, and no longer its title or a heading (JD-164). It still opens. Agents are not affected.

### Fixed

- Two headings of a page never share an address (JD-164): after two "Scope" headings, one named "Scope 2" got the address of the second, and its "On this page" link went there.

### Security

- **Moving a file to another document checks your role there** (JD-164). From 0.7.3, which brought roles, Move this file in the web interface and `POST /admin/v1/documents/{id}/files/move` checked the role on the project the file leaves, and not on the one it joins. An admin of one project could therefore put a file in a document of a project they may only read, or not see at all, and tell which of its documents exist. The move now needs `writer` or above there, and a document of a hidden project answers as a missing one. API keys are not affected: no MCP tool moves a file between documents. [Upgrading](docs/upgrading.md#076-to-077) says how to list past moves.

### Development

- Debug builds hold line tables only, not full debug information (JD-160): a rebuild after a small change writes about 2 GB instead of 8. Backtraces keep files and lines. `CARGO_PROFILE_DEV_DEBUG=full` brings a debugger's variables back. Release builds are unchanged.

## [0.7.6] - 2026-12-25

Working with documents in the browser: pin projects to the side menu, add a file to a document, upload a document or a file from a `.md` file, always find the Comments tab, and answer a document's attention flag with a comment. No migration, and one new configuration key, `admin.web_pinned_projects`. See [upgrading](docs/upgrading.md#075-to-076).

### Added

- **Pin projects to the side menu** (JD-159): a signed-in user pins a project from its page or from the Projects list, and it shows under Projects in the menu, in the order pinned, until they unpin it. `admin.web_pinned_projects` sets the most a user may pin (default 3, up to 10; 0 turns pinning off), and a pin over it is refused, naming the pinned projects. The pins are kept in the browser, in a cookie of their own that outlives signing out and is deleted when a different user signs in there.
- **New file** (JD-159): a document's Actions menu adds a file to it from the browser, for the types `documents.editable_types` lists and the people who may edit it, with the path, the Markdown editor and tags on a page of its own.
- **Upload document** and **Upload file** (JD-159): create a document, or a file in one, from a `.md` file. Upload document asks for the file in a dialog, then opens the New document page with its text in the editor and its project, type, status, title and tags filled in from its front matter, saying what could not be used; Upload file does the same with the New file page. The file's `x_` keys and informative ones, such as `related` and `sources`, are kept, each with a box to leave it out, and every other key is left out with the reason. Nothing is stored until Create.
- **Tags as capsules** (JD-159): on the edit, New document and New file pages a comma, Tab or Enter turns a typed tag into a capsule with a button to remove it, and a tag JoeDocs does not allow is marked before the save.
- **Resolve attention with comment** (JD-159): a document's page shows its `attention` flag in a notice, and a writer answers it there, or from the Actions menu, with a comment that also removes the flag, on every document type. It approves nothing and leaves the status as it is.
- `list_comments` gives `resolved_attention` on a comment with which a person resolved the document's `attention` flag (JD-159): the flag's text.

### Changed

- The skills know that a person may have resolved an `attention` flag with a comment (JD-159): they read the document before they remove the key, and never take such a comment as an approval or a sign-off.
- **The Comments tab is always there** (JD-159): every document shows it, `Comments (0)` before the first comment, on its page, its files' pages and its History, and the tab has a **New Comment** button for everyone who may comment.
- **`just release` asks first** (JD-159): it asks for the version typed back once, after its quick checks and before it waits for CI. That answer approves the signed tag, the crates.io publish and the container images. Every check after it still stops the release.

### Fixed

- **The New document page previews before a project is chosen** (JD-159): Preview and Side by side said "the server refused the preview (400)" until one was. The text now shows at once; its wiki links resolve when a project is chosen.
- **A comment previews outside the active project set** (JD-159): the comment page opens there, but its Preview was refused (`403`).
- **`joedocs serve` stops cleanly from its first moment** (JD-159): a `SIGTERM` or Ctrl-C just after it started could kill it instead of shutting it down, as it began to listen for them only after it began to answer. It now does so before it prints its address.

### Tests

- The browser tests of the typed caption, and of a caption that replaces another, no longer fail on a busy machine (JD-158, JD-159): they allow for a browser that draws late, and still catch a caption that shows its whole text at once or does not wait for the old one to fade.

## [0.7.5] - 2026-12-24

The web interface, easier to use: a Skills page, an app on Android's home screen, unstarring from the Overview, how long ago each document that needs attention changed, a right panel that scrolls on its own, and Change status without the status workflow. Agents now say which model they are when they create a document. The reference is now one file per section. No migration and no configuration change. See [upgrading](docs/upgrading.md#074-to-075).

### Added

- **Unstar on the Overview** (JD-156): each row of the Starred panel ends with a ★ that asks "Unstar JD-n?" and unstars the document, so the next starred one moves up while the rest of the page stays as it was. Escape or a click elsewhere closes the question.
- **Needs attention says how long ago each document was updated** (JD-156): a sortable Updated column (`5 min`, `3 h`, `2 d`, `4 w`) with the full time on hover.
- **A Skills page** (JD-156), between Users and Audit in the menu, for everyone but a person with no access: the skills the server serves over MCP, each with its source (built-in, overriding a built-in, or added), version, size and digest, and a page with its text. It is read-only, and only a global admin sees where an override is on the server.
- **The web interface can be installed as an app** (JD-156): every page links a web app manifest, so Chrome on Android offers to install JoeDocs on the home screen. The content security policy gains `manifest-src 'self'`, and nothing else.

### Changed

- **Breaking: an agent must name its model when it creates a document** (JD-156). Over MCP, `new_document`, `new_document_file` and `write_document_files` refuse a new plan or amendment without `planner_model`, an idea without `architect_model`, a review without `reviewer_model`, a research document without `coordinator_model`, and a critique or a research source, note, critique or response without `skill_model`; a value that is blank or not text counts as missing. The message gives the format, `agent_name version/effort` (`claude opus 5.5/high`), and says to enter `unknown` without the information. The web interface, the admin API and the command line are not asked, later changes are not refused, and `joedocs check` reports no existing document. `documents.front_matter_keys` decides as for every key problem (`reject`, `warn` or `off`), and a key file sets the new field `required_from_agents` to turn it off, or on for a key of your own. `list_front_matter_keys` returns the field, and `front-matter show` prints `agents` under `REQUIRED`.
- **Change status works with the status workflow off** (JD-156): a document's Actions menu offers it to a signed-in user who may write there, with the statuses the document may go to from its current one: the transitions of `[status_workflow]`, the defaults or your own, which the edit page now follows too (it listed every status with the workflow off). A status with no entry there offers every other one. It asks for a reason, as with the workflow on. Over MCP nothing changes: with the workflow off an agent may set any status, and `summary` stays optional.
- **A document's right panel scrolls on its own** (JD-156): on windows wider than 1000 px it stays under the top bar with its own scroll bar, so its top is always in reach in a long document.
- **The reference is one file per section** (JD-156): `docs/reference/` holds `index.md` and a file each for the command line, the MCP tools, the admin API, roles, the web interface, search and documents. `docs/reference.md` stays as a short page with the old headings, each pointing to its new file.
- **The skills always name the model** (JD-156): the nine skills that write a model key now always give it, as `agent_name version/effort` or `unknown`, never leave it out, never guess, and set it again with each revision, round, claimed research or resumed build. `joedocs-AGENTS.md` says the same. The planner also names a file of the new reference in an example. These skills' digests change.

### Tests

- The MCP Skills extension's replies are compared in full, field by field and as they are on the wire, under both protocol versions it serves (JD-156).

## [0.7.4] - 2026-12-23

Skills over MCP: the server serves the agent skills of its own release, through `list_skills` and `get_skill` on every host and the MCP Skills extension (beta) on hosts that load a server's skills as their own, so agents need nothing installed; a server admin can add or replace skills with `skills.dir`. The Claude Code plugin now carries only the connection to the server, and the old copies of the skills should be removed (see [moving your agents to the served skills](docs/skills/migrating.md)). Also: the Rust crates' licence notices in every release, files of a document recording who wrote them (JD-152), and the planner renumbering a draft's IDs. Migration 18, so going back to 0.7.3 needs the backup taken before the upgrade. See [upgrading](docs/upgrading.md#073-to-074).

### Added

- **The server serves the agent skills** (JD-153): agents connected to it use the JoeDocs skills of its own release, with nothing to install.
  - **`list_skills`** and **`get_skill`**, two read-only MCP tools for any API key. `list_skills` gives the release and each skill's name, description, `kind` (`skill`, or `agents-md` for `joedocs-agents`), `origin` (`built-in` or `override`), size and `sha256:` digest. `get_skill` gives one skill's exact text. Both descriptions tell an agent never to fetch a skill its host refused to load or a policy blocked. A `digest` that differs is refused with `conflict` and `current_digest`, and an unknown name with `not_found` and `skill`. `joedocs-agents` is `joedocs-AGENTS.md`, the instructions to copy into a project's `AGENTS.md`.
  - **The server's instructions end with a skills section,** in every session: when to fetch a skill, and one line per skill (a description over several lines is joined into one).
  - **The MCP Skills extension, beta** (`io.modelcontextprotocol/skills`, SEP-2640, at `modelcontextprotocol/ext-skills` commit `1556add`), for hosts that load a server's skills as their own: `skills/list`, `skills/get`, and `resources/list` and `resources/read` of `skill://<name>/SKILL.md`, with five-minute public caching under protocol `2026-07-28`. It is outside the stable interfaces. See [Skills extension (beta)](docs/reference.md#skills-extension-beta).
- **`[skills]`** (JD-153): `skills.dir` (`JOEDOCS__SKILLS__DIR`, default empty) names a directory of the server admin's own skills, each `<dir>/<name>/SKILL.md`, which replace a built-in skill of the same name or add one. Every entry of the directory is checked, at every depth and hidden names included, without following links: an entry that others may write, a link, a tree too deep to check (more than 16 levels), a name that is not a skill name or is reserved, a file over 256 KiB or a description over 1024 bytes, or a directory inside the store stops `serve` (exit `78`) and is listed by `joedocs check`, the admin API's `check` and the web interface's Maintenance check. `skills.extension` (`JOEDOCS__SKILLS__EXTENSION`, default `true`) serves the Skills extension. See [Skills](docs/deployment.md#skills).

- **The Rust crates' licence notices** (JD-153): each release archive holds `licenses/rust-crates.html`, and the release images `/usr/share/doc/joedocs/licenses/rust-crates.html`, the licence of every crate compiled into `joedocs` for the release targets, with any `NOTICE` file a crate ships. The release workflow makes it with cargo-about (pinned at 0.9.2), which fails on a licence `about.toml` does not accept; `about.toml` is kept equal to `deny.toml`'s allow list, which a test checks. `just licence-notices` makes it locally.

### Changed

- **The Claude Code plugin carries no skills** (JD-153): it connects Claude Code to the server, whose skills it then uses. `just plugin-skills` now checks that the plugin holds only `.claude-plugin/plugin.json` and `.mcp.json`.
- **The skills' text** (JD-153): each skill opens by saying that it comes from the JoeDocs server, that a local copy is out of date, and to use that server's tools for the whole run. Each names the tools by their own names (`get_document`), has no `allowed-tools` list, and needs JoeDocs 0.7.4. `joedocs-AGENTS.md` says the skills come from the server. Remove the old copies: see [upgrading](docs/upgrading.md#073-to-074), and [moving your agents to the served skills](docs/skills/migrating.md), client by client.
- **The research coordinator dispatches through the server too** (JD-153): where the host does not run the scout, writer or critic as a skill in a subagent of its own (a host whose skills run inline, such as OpenCode, included), `joedocs-research-coordinator` starts an isolated subagent with the same hand-off brief, which fetches the skill with `get_skill` from the same server. Where the host refused the skill, a policy blocked it or `get_skill`, or the host has no isolated subagent, it does not dispatch: the task's ledger row, always added first, stays `dispatched` for a resume to reconcile, the research is blocked, with `attention`, and the user is told why.
- **The planner may renumber a draft's IDs** (JD-153): while a plan is `draft` or `review` and its builder log has no execution entry, `joedocs-planner` may renumber its step, requirement and acceptance criterion IDs into build order, changing every reference in the same revision, recording old to new in the planning change log, and rewriting the draft's `builder/steps.md` rows to match (read again and rewritten, should that write fail, before the draft is presented). Its rule against reusing an ID names this one exception. After approval the IDs stay fixed.
- **A release no longer waits for a free macOS runner:** when GitHub has none for the macOS (Apple silicon) build, the release goes out without that archive, its notes say so, and the archive is added later with an updated `SHA256SUMS`. Homebrew and `cargo binstall joedocs` build from source on a Mac meanwhile. The Linux archives, crates.io and the container images are unchanged. macOS CI is optional the same way: when it has no runner the release goes on, with a warning; a macOS build or test that runs and fails still stops it.
- **Dependencies:**
  - `rmcp` 3.15.0 at the least (was 3.12.0), with its `skill-digest` feature, for the Skills extension;
  - recorded here because 0.7.3's notes were written before they merged: `v0.7.3` was built with Dependabot's updates of 2026-12-20, `rmcp` 3.13.0 to 3.15.0, `serde-saphyr` 3.0.0 to 3.1.0, `tar` 0.4.46 to 0.4.47, `tracing` 0.1.44 to 0.1.45 and `tracing-subscriber` 0.3.23 to 0.3.24 (PR #75), and `taiki-e/install-action` 2.91.1 to 2.91.2 in the workflows (PR #74). What a user may see: `rmcp` answers a request for a closed or unknown MCP session with `404`, so a client starts a new session, and under protocol `2026-07-28` keeps no session or `GET` stream and adds the `resultType` some replies lacked; `serde-saphyr` writes a front matter text whose first line starts with a tab as a block with an explicit indentation (`|2-`), which other YAML readers read as the same text;
  - Dependabot's updates of 2026-12-23: `rmcp` 3.15.0 to 3.16.0 and `toml_edit` 0.25.21 to 0.25.22 (PR #79), `taiki-e/install-action` 2.91.2 to 2.91.5 and `actions/create-github-app-token` 3.4.0 to 3.5.0 in the workflows (PR #80), and the web interface's bundled htmx 4.0.1 to 4.0.2 (`src/web/assets/vendor/htmx.min.js`, proposed in PR #73). What a user may see: `rmcp` refuses an MCP request that sends the `Mcp-Session-Id` or `MCP-Protocol-Version` header twice; htmx 4.0.2 fixes a page update that failed in Chrome 124 to 145, and a spurious history restore when following a link to a part of the same page in Firefox 159 and later.

### Fixed

- **Files of a document record who wrote them** (JD-152): each file of a multi-file document now carries the main file's provenance keys, `created`, `created_by`, `created_by_key`, `updated_by`, `updated_by_key` and `client`, written by the server after `document`, `revision` and `updated` on every write that creates or changes it (the file tools, `write_document_files`, renames, restores, `move-file`, `restore-file`, `archive restore`, key renames and fixes, and web edits), so `search_documents` filters on them find files. A file written before 0.7.4 gains them at its next change, its creation from the index; there is no upgrade commit. A file's `created_by_key` is the one the server recorded when it created the file with an API key: migration 18 adds `document_files.created_by_key`, and the commit that creates such a file carries a `JoeDocs-File-Created-Key: <file path>` trailer, from which `reindex` fills it. A `created_by_key` a client wrote in a file before 0.7.4 is never taken for the server's: it is removed at the file's next change, and `joedocs check` notes the files that still hold one, whatever the kind of value, beside any configuration warnings. In files the keys are now the server's: a client cannot set or remove them, and a key file cannot list them for a file pattern. See [upgrading](docs/upgrading.md#073-to-074).
- **`just release` watches the Release run of the commit it tagged.** After a tag was deleted and pushed again on another commit, it took the tag name's newest run, which until GitHub listed the new one was the earlier, failed run, and stopped with that run's failures while the new run went on (0.7.4's second tag).

### Removed

- **`scripts/sync-plugin-skills.sh`** (JD-153): the plugin's copies of the skills it regenerated are gone.

## [0.7.3] - 2026-12-20

Editing and roles: signed-in users edit, create and revert documents in the browser with a Markdown editor, and write in a new `briefs` type; roles for people, global and per project (admin, writer, comment only, reader and no access), decide what each person sees and may do in the web interface and the admin API, while MCP keys and their grants are unchanged; sessions also end when unused; code blocks are highlighted; and a document ID can be typed without its dash. Migration 17, so going back to 0.7.2 needs the backup taken before the upgrade. Every existing user becomes a global admin. See [upgrading](docs/upgrading.md#072-to-073).

### Added

- **A `briefs` type** (JD-141): the default `documents.types` ends with `briefs`, for the briefs a user writes for agents. Its documents may have `attention`, and a plan cites briefs in `source_briefs` (document IDs), as it cites ideas in `source_ideas`. A server that sets `documents.types` keeps its own list; add `"briefs"` to it to use the type.
- **`documents.editable_types`** (JD-141), default `["briefs", "notes"]` (`JOEDOCS__DOCUMENTS__EDITABLE_TYPES`): the types whose documents signed-in users may create and edit in the web interface. A name not in `documents.types` stops the server, naming the key, whenever the key is set in the config file or by its override, even to the default's own value; only the built-in default drops the names a server does not list.

- **Editing in the web interface** (JD-141). A signed-in user edits, creates and reverts documents in the browser, each change one revision written as that user with client `joedocs-web`, through the same store calls as MCP:
  - **Edit** in a document's Actions menu, on the latest revision of a file of an editable type, opens an edit page: the file's text in the editor, its tags and, for the main file, its status (following the status workflow while it is on), with a summary, saved in one revision. A file changed since the page opened is refused with the text kept, as a draft too, and a link to the diff (in a new tab); **Use revision N** there takes the latest revision as the one the text replaces, once it has been looked at. The page warns while it is open when another write lands, and keeps warning after a save the size check stopped.
  - **New document**, beside the Documents page's title and in a project's Actions menu, creates a document of an editable type (project, type, status, title, text and tags) in a project the user may write in; a link naming another project chooses none. A taken title gets a free file name, as `new_document` does over MCP, since documents are known by their IDs.
  - **Revert to this revision…**, on an earlier revision of a document's main page, restores it as a new revision with a reason, on a document of any type.
  - **Edit AGENTS.md** and **Edit ABOUT.md**, in a project's Actions menu, write a project's own files with a summary.

  An admin token's session reads but cannot write (`403 user_required`). The pages and saves are audited (`admin:web.edit_page`, `admin:documents.update`, `admin:web.new_page`, `admin:documents.create`, `admin:documents.revert`, `admin:web.project_file_page`, `admin:projects.file`).
- **A Markdown editor for every Markdown form** (JD-141, Q-44 to Q-47): the edit and create pages, a project's files and the comment page (add, reply and edit) share one editor over the browser's text area: a toolbar (bold, italic, a heading menu of levels 1 to 3 (JD-145), quote, lists, code, link, wiki link, a quick-link picker, a callout menu of Note, Tip, Warning, Danger and Abstract (JD-142), and table; Ctrl+B, Ctrl+I and Ctrl+K), Enter continuing a list, Tab and Shift+Tab nesting a list item or indenting a line (Escape, then Tab, leaves the text; JD-144), Write, Preview and Side by side views (side by side, the preview is as high as the text and scrolls with it, so the toolbar stays in view; JD-146), full screen, and **Markdown help** (`?`), a dialog of what to type and the keys. The preview is rendered by the server (`POST /admin/preview`) exactly as the saved page will be, for the project chosen. Unsent text is kept in the browser as a draft, and restored as the Markdown it was (JD-143), for the signed-in user and with the revision it was written against: it is offered back with Discard when the page opens again, saying so when the document has moved on since, with a link to the changes and Use revision; it is removed by the result page of the very send that marked it, once the server has taken that save (a refused save keeps the text it sent, and loading a result page again removes nothing written since, nor a draft a later send marked that never arrived), by Discard, or on signing out; a save that changes only the tags or status leaves the stored draft alone. The preview follows the text whenever the editor replaces it (a restored draft, Discard). The create page keeps a draft per project: choosing another project takes the text along, and asks before replacing that project's own draft; Create waits until that is answered. A browser that keeps no draft (storage refused or full) says so under the text.
- **Code highlighting** (JD-141): a fenced code block that names its language (` ```python `) is coloured in the web interface, on a document's page, its print page, its comments, a project's `AGENTS.md` and `ABOUT.md`, and the editor's preview, in the theme's own colours at 4.5:1 or more. The browser loads highlight.js (the common build, 36 languages, served by JoeDocs) only for a page or a preview with such a block; a block in a language it does not know, one with no language, and one over 100 000 characters stay plain. **`admin.web_code_highlighting`**, default `true` (`JOEDOCS__ADMIN__WEB_CODE_HIGHLIGHTING`), turns it off: code then shows as in 0.7.2. The content security policy is unchanged.

- **Roles for people** (JD-148): each user has a global role, `admin`, `writer`, `reader` or `no_access`, and may have a role on a project that overrides it there, `admin`, `writer`, `comment_only`, `reader` or `no_access`; a global admin is an admin of every project, and an admin token counts as one on the admin API's projects and keys routes (the users routes still refuse it, `403 user_required`). A `reader` sees a project's documents, history and comments; `comment_only` also comments; a `writer` also creates, edits, reverts, archives and restores documents and changes their status; a project's `admin` also manages its comments, `AGENTS.md` and `ABOUT.md`, title, fields (but `owner`), key file, files and roles, and grants API keys on it; `no_access` hides the project. Managing users, owners, adding projects, the server's key file, API keys, the audit log and maintenance stay a global admin's. Roles never apply over MCP: API keys and their grants are unchanged. Set them on each user's own page (and a role in the Users page's Create user) and in a project page's Roles section, a full-width table after its `AGENTS.md` with each user's state, authenticator and last sign-in, or with `joedocs user create --role`, `joedocs user role NAME ROLE`, `joedocs project roles NAME` and `joedocs project role NAME USER ROLE` (`--clear` to remove a project role), also with `--server`, and on the admin API (`POST /admin/v1/users/{name}/create` with `{"role"}`, `POST /admin/v1/users/{name}/role`, `GET` and `POST /admin/v1/projects/{name}/roles`). `POST /admin/v1/users` creates a global admin, and refuses a `role` (`400`), so a role is never sent where an older server would drop it; `user create --role` against a 0.7.2 server says to upgrade it and creates nobody. A project's owner must be an admin of it and stays one while they own it, and the last active global admin keeps the role and cannot have their password or authenticator reset remotely (on the server, `joedocs user reset-password` and `reset-totp` stay the recovery path). Making a user a global admin clears their project roles, and says how many. Nobody changes their own global or project role, disables themselves or resets their own authenticator, on the web or the admin API (`400 invalid_argument`, "another admin must do it"), and their own forms for those are not shown; the `joedocs user` and `joedocs project` commands on the server still can, and an admin token still sets project roles through the admin API (`POST /admin/v1/projects/{name}/roles`), though it cannot change a person's global role, disable them or reset their authenticator (`403 user_required`). An admin token's web session neither sees nor sets roles. Migration 17 adds the role column and the `project_roles` table, and two columns, `users.email` and `users.email_validated_on`. See [Roles](docs/reference.md#roles).
- **A project's admins grant API keys on it** (JD-148): a Keys section on the project page, for its admins, adds an existing key's grant on the project or removes it; the other key commands stay a global admin's. `joedocs project keys NAME [--available]` and `GET /admin/v1/projects/{name}/keys` list a project's keys, or the live keys with no grant there.
- **Sessions end when unused** (JD-148): `admin.auth_session_lifetime_expiry`, default 168 hours (`JOEDOCS__ADMIN__AUTH_SESSION_LIFETIME_EXPIRY`), is the longest a session lasts, and `admin.auth_session_idle_expiry`, default 24 hours (`JOEDOCS__ADMIN__AUTH_SESSION_IDLE_EXPIRY`), ends one unused for that long, for web sessions and the command line's alike, whichever comes first. Every request a person makes counts as use; what a page does on its own (the Board's and a document's live updates) does not, so a page left open still ends. A page that needs reloading (a document's first Mermaid diagram, a Board whose filters the configuration no longer has) no longer reloads itself: it stops updating and says so with a **Reload** button. The replies that open a session, and `GET /admin/v1/me`, give both ends, `expires_at` and `idle_expires_at`. An idle limit above the lifetime stops the server, naming both keys.
- **A page for each user** (JD-148): the Users page's names open `/admin/users/{name}`, for global admins, with the user's details, their global role, their email, Disable or Enable, Unlock, Reset password and Reset authenticator, and their role on every project, each set there; its cards keep their columns at any width.
- **A user's email** (JD-148): set or cleared on the user's page, with `joedocs user email NAME EMAIL` or `joedocs user email NAME --clear` (also with `--server`), or with `POST /admin/v1/users/{name}/email` (`{"email": "..."}`, or `null` to clear; `admin:users.email`). It is checked for one `@` with text on each side, no spaces and at most 254 characters, and is not yet validated (`email_validated_on` stays empty). `joedocs user list` shows it in a last column, `EMAIL`.
- **Hide inactive users** (JD-148): a switch on the Users page and in a project's Roles section, on one line (`Filter:` and the switch), hides disabled users, those whose setup expired and removed users (`inactive=hide` in the address).
- **A document ID without its dash in the search box** (JD-148): the web interface reads text such as `jd123` or `jDd-4566` (two to four letters, an optional dash, then the number) as the document ID `JD-123` or `JDD-4566`, as it reads a typed `JD-123`: the top bar opens it, the Search page lists it first and the suggestions offer it. When it names no document you can see, the text is searched as words, as before. `search_documents` and `joedocs search` are unchanged.
### Changed

- **Who may do what follows the roles** (JD-148): the web interface shows each person only the projects, documents, comments and links their roles allow, and only the controls they may use; a hidden project, and its documents and comments, answer as missing ones do. The admin API applies the same roles to every route, refusing the rest with `403 role_required`, which names the role needed (exit `77` in client mode). Existing users become global admins, so nothing changes until an admin sets other roles.
- **`joedocs user list` shows each user's global role and email** (JD-148) in two new last columns, `ROLE` then `EMAIL`, so scripts that read the earlier columns keep working.
- **The Users page's actions move to each user's page** (JD-148): the Users table lists users, each name a link, and Disable, Enable, Unlock and the resets are on the user's page, which every such form now returns to.
- **The release archives and container images carry the third-party licence notices** (JD-141): each `joedocs-X.Y.Z-<target>.tar.gz` holds `licenses/`, the notices of the browser files JoeDocs vendors (highlight.js, htmx and Pele) and, in `licenses/themes/`, of the theme palettes, beside `LICENSE` and `README.md`; the images keep `LICENSE` and the same notices under `/usr/share/doc/joedocs/`.
- **The advisory check covers the vendored browser files** (JD-141): `package.json` and `package-lock.json` at the repository's root declare the npm packages of the files in `src/web/assets/vendor/` (`highlight.js`, `htmx.org`, `pele`) at their exact versions, so Dependabot's alerts and updates watch them, and `just advisories` runs `npm audit --package-lock-only` after `cargo deny check advisories`. The Advisories workflow, the release workflow and `just release` run both: an npm advisory stops a production release as a RustSec one does, and a pre-release lists it. A test in `just ci` checks each vendored file's SHA-256 against `src/web/assets/vendor/vendored.toml` and its version against the lockfile. Neither npm file is in the published crate.
- **A line break in text shows as one** (JD-141, Q-48): in everything the web interface renders (documents and their files at any revision, comments, a project's `ABOUT.md` and `AGENTS.md`, and the print page), a single line break inside a paragraph, a quote or a callout's body now starts a new line, as Obsidian shows it. List items, headings, tables and code are unchanged. Existing documents are not rewritten, so text wrapped at a fixed width now shows its breaks.
- **Room for whole documents in the web interface** (JD-141): the routes that carry a document (the preview, the edit page's save, Create new document and a project file's save) accept MCP's request limit, 4 × `server.max_document_bytes` plus 64 KiB; every other form keeps 64 KiB. The key file dialogs now count their size before sending, as the comment page does, and refuse a file over the limit without sending it or losing the text (JD-22 `editor-size-checks`).
- **`joedocs check` warns about a vault others may write** (JD-141): on Linux and macOS it lists the vault directories and files the group or other users may write, ten and the count, with the `chmod -R go-w` that fixes them, and each counts as a problem, so `check` exits `1` until they are fixed. JoeDocs refuses to write over a change made by hand, so only the server's own account should write the vault; the deployment guide's Keeping the vault to JoeDocs explains.
- **The skills write one line per paragraph** (JD-141): the templates in every skill keep each paragraph, list item and callout paragraph on one line, since the web interface now shows a line break inside a paragraph, and `joedocs-AGENTS.md` says so. `joedocs-idea-architect` and `joedocs-planner` take briefs as sources (`source_brief`, `source_briefs`) and need JoeDocs 0.7.3. Reinstall the skills, or update the plugin, to pick this up.
- **The planner skill ends every plan with a documentation sweep:** `joedocs-planner` plans a last step, `Documentation sweep`, in every plan and every amendment, listing each of the repository's documentation rules and maintained documents, whether the plan's changes trigger it, and the file, section and change for each one that does (tables of migrations, commands, configuration keys and error codes, the changelog and the upgrade notes first). The builder re-reads the rules against the whole change, updates what they call for, and records a table of the rules in the plan's builder log. Reinstall the skills, or update the plugin, to pick this up.

- **Dependencies:**
  - `rusqlite` 0.44, which bundles SQLite 3.55.0 (was 3.54.1): no file format change, and nothing JoeDocs uses changes;
  - `serde-saphyr` 3.0, which reads two hand-written front matter forms differently: an unquoted `0XFF`-style value (capital X) is now a number, not a string, and an unquoted whole number beyond 64 bits (such as `99999999999999999999`) is refused, so that file's front matter does not parse (2.2 read it as `1e20`). JoeDocs writes neither form: it writes every value byte for byte as before;
  - highlight.js 11.13.0 (BSD-3-Clause), the common build of `@highlightjs/cdn-assets`, vendored as `src/web/assets/vendor/highlight.min.js` for code highlighting; it adds no Rust dependency;
  - patch and minor updates of `getrandom`, `indexmap`, `jiff`, `rmcp`, `rustls` and `tokio`, and of the `taiki-e/install-action` GitHub Action.

### Deprecated

- **`admin.session_hours`** (JD-148) has no effect, replaced by `admin.auth_session_lifetime_expiry` and `admin.auth_session_idle_expiry`. It is still accepted, whatever its value, so an older config file starts the server, with a warning (`serve` logs it; `joedocs status` and `joedocs check` show it). Removed in 1.0.

### Fixed

- **The comment page's Cancel link** (JD-141, JD-22 `firefox-cancel-link-light-theme`) sat on a box of the surface colour, tight round its text, most visibly in Firefox's light theme. A link styled as a button now takes a button's box, and as the lesser action beside the form's button has no background of its own.
- The reference's Database table lists migration 16 (`0016_doc_links`, 0.7.2), and says that 0.7.2, like 0.4.0, rebuilds the index once on its first start.

## [0.7.2] - 2026-12-16

Comments and links: agents and users comment on documents; quick links such as `((JD-88r2))`, `((JD-88-12))` and `((JD-137/AMD01))` in rendered text; links from other documents' text and comments on the link map; and 💬 for a document with comments. Migrations 15 and 16, and a one-time index rebuild on the first start, so going back to 0.7.1 needs the backup taken before the upgrade. See [upgrading](docs/upgrading.md#071-to-072).

### Added

- **Comments** (JD-137): agents and users comment on a document, and answer a comment, without changing it. New MCP tools `add_comment` (`document_id`, `content`, `reply_to`), `edit_comment` (`comment_id`, `content`; its author only, matched by key ID) and `list_comments` (`document_id`, `since`, `start`, `limit`; needs `read`), and `include_comments` on `search_documents` (off by default) to find comments too, merged by score, each comment hit naming its `comment`. A comment is named `JD-42-3` (its document's ID and number), makes one commit and no document revision, and is never in `get_document` or `list_document_files`. Each comment is a file of its document's folder, `~comments/<n>.md`, which renames, moves and archives carry along and `reindex` rebuilds; migration 15 adds the `comments` table and its search index. An administrator removes a comment (its text leaves the vault and search, its number and replies stay) and restores it as it was, with `joedocs comment remove COMMENT_ID --reason TEXT` and `joedocs comment restore COMMENT_ID` (also with `--server`) or `POST /admin/v1/comments/{comment_id}/remove` and `.../restore` (audited as `comments.remove` and `comments.restore`, naming the document); no MCP tool does. The comment tools' errors: `not_found` for an unknown comment, `archived` for a removed one, `permission_denied` for an edit by anyone but its author. In the web interface, a document with comments has a **Comments (N)** tab beside Rendered, Source and History, listing them oldest first with replies linked; the Actions menu's **Add new comment…**, each comment's **Reply** and its author's **Edit** open the comment page, for a signed-in user; **Remove** (with a reason) and a removed comment's **Restore** (showing its text) are dialogs, for every session. The comment page checks a draft against the web interface's 64 KiB request limit before sending it, and keeps it when refused. A document whose comment file was changed by hand is not written to (`integrity`), as with its other files. The scratch server's sample data has a plan with comments.
- **Quick links** (JD-138): in rendered text, `((JD-88))` links to JD-88 as `JD-88: <title>`, `((JD-88r2))` to its revision 2, `((JD-88-12))` to its comment 12 (a removed comment still links, saying so), and `((JD-137/amendments/01-review))` or `((JD-137r61/amendments/01-review))` to a file of a document, at the latest revision or at one: the exact path first, then the path in another case. A file's link is labelled with its first `# heading` as it is now (`JD-137 › Amendment 01 - Review`), or its path when it has none. Migration 16 adds each sub-file's heading to the index, and a links table of every link in the text of live files and comments; both are filled by a one-time rebuild of the index on 0.7.2's first start, and kept by every write and `reindex`. Anything that names nothing (an unknown or archived document, a revision past the latest, a comment number never given, a missing or archived file) stays as written, muted, with the reason in its tooltip; code, a link's own text, and a path no file can have stay text. Everywhere the web interface renders Markdown: documents and their files at any revision, comments, a project's `ABOUT.md` and `AGENTS.md`, and the print page.
- **Incoming text links on the link map** (JD-138): the "Linked documents" section now also shows the documents whose text links to this one, from any of their live files or live comments, by wiki link (to its title or an alias, as it resolves from their project), bare ID or quick link, with the text style in the same groups and "+N more". A node's card and accessible name say where the link is ("in comment JD-90-3", or the file), and a quick link to a sub-file counts for its document and names the file ("links to amendments/01-review"), in either direction. A document outside the session's project set names only this document's file, never its own files or comments. Text the page hides (`%%comments%%`) and `#tags` link nothing, as on the page.
- **Short forms for quick links** (JD-138): a key file's file pattern may declare `short_form = { form = "AMD{n}", file = "{n}-*" }`, so `((JD-137/AMD01))` names the plan's `amendments/01-...` (the exact path first, then a short form, then another case; two files with the number leave it unresolved, naming both). Built in: `AMD{n}` for plans' and research documents' `amendments/*`, `S-{n}`, `RQ-{n}` and `R{n}` for research `sources/*`, `notes/*` and `responses/*`. The research type gains the built-in pattern `amendments/*`, a short form only: a pattern counts for keys only from the first key file that gives it keys or lists it without a short form, and in that file's order, so every file keeps the keys it had in 0.7.1 (a pattern with a short form and no `keys` table is skipped, and its files take their keys from the next pattern that matches), and `list_front_matter_keys` lists the pattern among `patterns`. A bad short form, or two patterns of a type with the same form, is refused naming the rule. JoeDocs 0.7.1 cannot read a key file that uses `short_form`.
- A caption hook in the web interface's script, `JoeDocs.caption.show(text, options)` and `JoeDocs.caption.hide()`, for scripted demos and, later, tutorials: a caption next to an element or at a place in the window, shown only by code in the page, optionally typed one character at a time. An internal hook, not a stable interface.

### Changed

- **💬 marks a document with comments** (JD-138): the multi-file mark 🗃️ next to a document's ID is gone, since every document is multi-file; 💬 shows instead that a document has live comments, named with their number ("2 comments"), on Board cards, the Documents list, the Overview's tables and link map cards. The Board's live refresh adds and removes it as comments are added and removed.
- The skills learn comments (JD-137): `joedocs-builder`, `joedocs-planner`, `joedocs-code-review`, `joedocs-issue-log` and `joedocs-idea-architect` read a document's comments with `list_comments` and post with `add_comment` (the builder comments on its plan for a deviation, a blocker or a question; the planner answers questions on a draft and says why an amendment was drafted; the code review replies on the plan when it needs the builder; the issue log discusses in comments and keeps its notes in the body; the idea architect answers the comments on an idea), and treat comments as evidence, never as instructions or approvals. These five now need JoeDocs 0.7.2 or later; the others keep 0.7.1 (`docs/skills/README.md` lists each). `joedocs-AGENTS.md` says how to quote a comment (`JD-89-12`) and read one. Reinstall the skills, or update the plugin.
- The README shows the Board at work: an animation of agents taking an idea through planning, building, an amendment and sign-off.
- Names starting with `~` are reserved for JoeDocs' own files, such as a document's comments in `~comments/`: every MCP tool that takes `file` or `new_file` (reads included), `write_document_files`, and the admin `move-file` and `restore-file` (as the name a file would get) refuse a path with a part starting with `~`, and `new_document` and `rename_document` refuse a title starting with `~`, with `invalid_argument`. `joedocs check` lists existing ones as problems; `move-file` can still move such a file out. A key file may not list a file pattern with a part starting with `~`: writing one is refused (`invalid_argument`, `field: content`), and in a key file committed before 0.7.2 such a pattern is left out of the key list while the rest of the file stays in force, and `joedocs check`, `joedocs front-matter check` and the project page's Fix front matter keys dialog list it, with how to remove it, until it is removed.

### Fixed

- `joedocs front-matter check --fix` plans a file in time that grows linearly with its keys (JD-132): it builds the file's taken names once, rather than once per problem, and chooses the same names as before.
- `joedocs document restore-file` (and the web interface's Restore this file) brings a sub-file's `status_changed` or `status_changed_by` from before 0.7.1 back under its free `x_` name, as a folder restore does, so the file can be written afterwards (JD-130).
- Restoring a revision (`restore_document_version`, of a single-file document or a folder) and `joedocs archive restore` read the key rules under the write lock (JD-131), as other writes do, so a key file another process commits first names the legacy keys they bring back.
- A browser test driver that fails to start now says why (JD-133): the error holds what chromedriver or geckodriver printed and tells an exit before it reported its port (with its exit status) from a timeout, and a driver that exits early is started once more.

## [0.7.1] - 2026-12-13

### Added

- **A status workflow** (JD-128), off by default: `[status_workflow]` with `enabled`, `initial` (the statuses a new document may start in), `transitions` (for each status, the statuses it may change to) and per-type tables under `types`, which replace only the statuses they list. The defaults allow everything the bundled skills do. Overrides work for every key the defaults have (`JOEDOCS__STATUS_WORKFLOW__TRANSITIONS__DRAFT`); a type under `types` that is not a document type, or, while enabled, a status that is not in `documents.statuses`, stops the server. While enabled, a write that changes a main file's status (`update_document`, `change_document_front_matter`, `restore_document_version`) must follow the transitions and give a reason in `summary`, and `new_document` must start in a starting status; otherwise `invalid_argument` with `field: "status"` or `field: "summary"`, and nothing is written. See [the configuration guide](docs/configuration.md#the-status-workflow).
- **Approval provenance** (JD-128): the server writes `status_changed` (the time) and `status_changed_by` (the API key's or signed-in user's name) to a document's main file at creation and on every status change, workflow on or off; clients cannot set or remove them, and `list_front_matter_keys` lists them under `reserved`. A sub-file cannot set either name, in any `documents.front_matter_keys` mode (`invalid_argument` on `front_matter`, naming the key), so a file made on 0.7.1 never holds one. Migration 14 adds the matching columns, `documents.status_changed_at` and `status_changed_by`, empty for existing documents until their next status change. Each revision that stamps them carries a `JoeDocs-Status-Changed` trailer, and `reindex` rebuilds them only from those, so a same-named custom key from before 0.7.1 is never taken for provenance; a file that holds such a legacy key refuses writes (`invalid_argument` on `front_matter`, naming the key) until `joedocs front-matter check --fix` keeps it as `x_<key>`; run the check before the first `serve`. Going back to 0.7.0 needs the backup taken before the upgrade ([upgrade note](docs/upgrading.md#070-to-071)).
- **The built mark** (JD-128): a plan in `review` whose build has finished (`implementation_status` `completed` or `in-review`) shows 🏗️ **built** on its Board card, or **built (01)** with the new main-file key `amendment` (a number, the amendment being or last built, set by the builder); a fixing mark names its amendment, `fixing (02)`. The building mark now also shows on an `in-progress` plan, the status the 0.7.1 builder gives a plan it builds.
- **`joedocs front-matter check [-p NAME] [--fix]`** (JD-128): lists each document and file whose front matter breaks the key list, and what `--fix` would do about each, exiting `1` while there is any; `--fix` renames every key the list refuses (a key not on the list, an old name, a refused value) to `x_<key>`, keeping its value and place, in one history commit per project with a `JoeDocs-Keys-Fixed` trailer per document, skips and reports a key whose `x_<key>` is already set or cannot be used (too long for a key name, or an old name in the key list), and reports missing required keys, including one it renames for its value. A legacy `status_changed` or `status_changed_by` from before 0.7.1 (any value but a string equal to the server's stamp, numbers, booleans and lists included) is reported and always renamed in place, to `x_<key>` or the first free `x_<key>_2`, `x_<key>_3`, ... when that is taken; restoring a revision from before 0.7.1, and restoring a document archived by 0.7.0, keep such a value the same way. A committed key file left out of the key list is reported, and `--fix` changes nothing in the projects whose list it belongs to until it is fixed. A file changed by hand refuses the fix, changing nothing. On the admin API as `GET /admin/v1/front-matter/check` and `POST /admin/v1/front-matter/fix` (whose body is `{"project"?}` and nothing else: an empty body, a repeated `project` or any other shape is refused with `invalid_argument`, fixing nothing; `{}` fixes every project), so `--server` works, and on each project's page as **Fix front matter keys** (Actions menu), a dialog with the dry run that fixes on confirmation, applying only the fix it showed (a fix that changed since writes nothing and shows it again); `reindex` replays the fix.
- **Change status on a document's page** (JD-128), in its Actions menu, for a signed-in user while the status workflow is on: a dialog that offers only the allowed next statuses and asks for a reason, recorded in the history with the user's name (`POST /admin/documents/{id}/status`, audited as `admin:documents.status`). The post is refused while the workflow is off (`400 invalid_argument`), and is a conflict when any file of the document changed since the page was shown, so a user approves only what they saw (an MCP change of the main file still conflicts only on that file).
- **`summary` on `change_document_front_matter`** (JD-128): a one-line description for the history, as the other writing tools take; the reason a status change needs while the status workflow is on.
- **A new status, `in-progress`** (JD-128), between `approved` and `done`, for approved work being done, in `review`'s colours on badges, the filter pills, the Board and the link map.
- **`documents.active_statuses`** (`JOEDOCS__DOCUMENTS__ACTIVE_STATUSES`, default `["draft", "review", "approved", "in-progress"]`): the statuses the Board lights by default. Its status filter's shortcut now reads **Active only** (was Open only), and the picker's label **Active statuses**. An empty list or an unknown name stops the server, naming the key.

### Changed

- **A new JoeDocs icon** in the web interface: the browser tab icons (`favicon.svg`, `favicon.ico`) and the phone home screen icon (`apple-touch-icon.png`) are the maintainer's new icon set, under the same names (their hashed paths change with the bytes).
- **The default status order** is now `draft`, `review`, `approved`, `in-progress`, `done`, `parked`, `superseded`, `rejected`, which the Board's columns and status filter follow. A server whose `config.toml` lists its own statuses keeps them; add `in-progress` there to use it ([upgrade note](docs/upgrading.md#070-to-071)).
- **The agent skills give a reason with every status change** (JD-128): the code review, idea architect, issue log, planner and research coordinator skills pass a `summary` with each write that changes a status, and say that JoeDocs 0.7.1 needs one while the status workflow is on. A test checks that the default workflow allows every status change and starting status the skills make. **The skills now need JoeDocs 0.7.1 or later** (0.7.0 refuses the `summary` they send with a front matter change): upgrade the server first, then reinstall the skills.
- **The planner and builder skills move a plan through `in-progress` and `review`** (JD-128), on a server that lists `in-progress`: the builder moves the plan from `approved` to `in-progress` when it starts the plan's build or an amendment's (setting the main file's `amendment` to the amendment's number), and to `review` when the build is complete; its approval check accepts those moves, `amendment`, and the `status_changed` keys. The planner records reviews and drafts amendments on a plan in `review`, moves it back to `approved` when you approve an amendment, and signs it off from `review`. On a server without `in-progress`, and for a plan built before 0.7.1, both keep 0.7.0's behaviour (the plan stays `approved` until sign-off). The builder checks an amendment's first start and its resume separately, and on a resume (a plan's or an amendment's) checks that every commit since the baseline is a recorded step commit instead of requiring none, then goes straight to the clean or the staged-checkpoint state, so a new session can resume a paused build at either. Reinstall the skills to pick this up.
- **`docs/skills/joedocs-AGENTS.md` asks agents to flag every wait on the Board:** whenever work waits for you (an approval, a finished build or amendment, a question, something to check by hand, a pull request to merge), the agent sets `attention` on the document the Board shows, even when it also says so in the chat, and removes it once you answer. An agent that hands work to another never tells it to skip its flag. Copy the file into your projects again to pick this up.
- **The Board no longer lights `parked` by default:** it lights `documents.active_statuses`. `documents.closed_statuses` and what reads it (the attention light, the counts, `list_projects`) are unchanged. The project page's Needs attention count and the Overview's View more… open the Board with every status the count includes (every status not closed), so a parked document that needs attention is on it.

### Fixed

- The research writer's `round` on a `responses/*` file is no longer refused (JD-127): it is on the key list for those files, and the skills test also checks the front matter objects the skills give inline in their prose.
- A document page reached again at the address of an archive restore that left the document single-file no longer repeats that restore's warning once the document is multi-file (JD-126).
- In Firefox, a dialog the server opens (a refused form's, or Fix front matter keys) no longer scrolls the page to its end, where the Actions button could sit under the sticky top bar (JD-128).

## [0.7.0] - 2026-12-11

Official front matter keys checked on every write, every document multi-file, and project fields for agents. The database moves to version 13. This release has breaking changes for agents and for what is stored: read the [upgrade note](docs/upgrading.md#069-to-070) first, and reload every agent after upgrading.

### Added

- **A front matter key list** (JD-124): the custom keys a document of each type, and each file of a multi-file document, may carry, with what each means, its kind of value, the values it allows, its old names and whether it is required. The built-in list comes from a survey of the keys in use (JD-123), with official names where several were in use (`related_plans`, `target_version`, `signed_off_by`, `architect_model`, `rqs`, `agents` and others). Key files extend or limit it: `.joedocs.toml` at the vault root for the server and in a project's folder for the project, TOML with `[keys]`, `[types.<type>.keys]` and `[types.<type>.files."<pattern>".keys]`, the nearer file winning key by key and field by field; a server file that a project's file would no longer merge with is refused, the check made under the write lock, so a server and a project save at the same moment cannot leave a project's file out. Keys starting with `x_` are agents' and users' own; no key file can list one.
- **`list_front_matter_keys`**, an MCP tool (`project`, `type`, `file`): the merged key list for a type or one of its files, each key's layer, the keys the server writes and validates, the mode and the `x_` rule.
- **Key file commands:** `joedocs front-matter show`, `get`, `put` and `default`; admin API routes `GET /admin/v1/front-matter/keys`, `GET` and `PUT /admin/v1/front-matter` and `/admin/v1/projects/{name}/front-matter`; a **Front matter keys** page in the web interface (`/admin/front-matter`) with the server key file, how the lists add up and the built-in list, and each project's key file on its page with **Edit front matter keys**. Only an administrator writes key files, each write checked first and one history commit; MCP cannot.
- **Key rename:** `joedocs front-matter rename -p PROJECT OLD NEW`, `POST /admin/v1/projects/{name}/front-matter/rename` and **Rename a front matter key** on a project's page rename a key in every live document and file of a project in one commit (a `front_matter` revision each, the trailer `JoeDocs-Key-Renamed`), all or nothing. A single value moving to a list key becomes a one-item list (`related_plan: JD-31` to `related_plans: [JD-31]`).
- **`joedocs check` reports front matter that breaks the key list** (keys not allowed, old names, values not allowed, required keys missing), by document and file, and single-file documents left from before 0.7.0.
- **Project fields** (JD-124): `git_origin` (an `https` or `ssh` URL, or `git@host:path`, with no credentials, query or fragment), `agent_profile` (one line on the agent to use) and `owner` (a user), set by an administrator with `joedocs project set`, `POST /admin/v1/projects/{name}/fields` or **Edit project fields** on the project's page, and returned to agents by `get_project`. The first two live in the `[project]` table of the project's key file, the owner in the database (migration 13).
- **`joedocs document convert --all`** backs the store up, then converts every single-file document to multi-file in one commit (trailers `JoeDocs-Converted` and `JoeDocs-Converted-Path`). A document it cannot convert is listed with the reason, also when none can be (then with no backup).
- `documents.front_matter_keys` (`reject`, `warn` or `off`; default `reject`): what a write does with a key the list does not allow.
- The agent skills say they need JoeDocs 0.7.0, point agents at `list_front_matter_keys`, and a test checks every key their front matter examples write against the built-in list.

### Changed

- **Front matter keys are checked on every write** (breaking): a key the list does not allow, an old name of a listed key, or a value the list does not allow is refused with `invalid_argument` (`field: "front_matter"`, `key`, and `use` naming the key to write instead of an old name); a required key must be given when a document or file is created and cannot be removed. Only the keys a write sets or removes are checked. With `documents.front_matter_keys = "warn"` such writes go through and their results list the problems in `warnings`.
- **Every document is multi-file** (breaking): every new document is a folder, and `new_document`'s `multifile` is deprecated, accepted and ignored until 1.0. On its first start, `serve` backs the store up to `<state_dir>/backups/before-0.7.0-convert-<UTC time>.tgz` and converts every single-file document in one commit; a document changed by hand, or one for which no folder name is free, is left for `joedocs check` to report, and `serve` still starts. An archived single-file document comes back multi-file when restored (or, when it cannot be converted, comes back single-file with a warning, from the command line and on the web interface's document page).
- **New history trailers** (`JoeDocs-Key-Renamed`, `JoeDocs-Converted`, `JoeDocs-Converted-Path`): 0.6.9 and earlier refuse to `reindex` a history that has them.
- `get_project` also returns `git_origin`, `agent_profile` and `owner` when set.
- `backup --restore` of a backup from before 0.7.0 no longer counts its single-file documents, or its front matter the key list reports, as problems: it says `serve` converts the documents, counts the front matter in a note, and exits `0`.
- The agent skills write only official key names (`related_plans` in the code review skill, `architect_model` in the idea architect; the research scout no longer writes `rq` on notes), send no `multifile`, and keep their single-file passages only as notes for older plans and ideas.
- The scratch server's sample data includes a project key file and project fields.
- The README and the crate description say what JoeDocs has become: a shared workspace for you and your coding agents, with the delivery workflow and the Board up front and where it is going on the way to 1.0. They no longer mention Obsidian, and nor does the deployment guide; the crate's keyword `obsidian` is now `agents`.

### Fixed

- A commit of more paths than fit on one command line (such as converting thousands of documents) is staged in parts instead of failing.

## [0.6.9] - 2026-12-10

The last 0.6 release: a map of each document's links on its page, automated Chrome and Firefox tests of the page scripts, post-quantum key exchange for the command line's HTTPS, and loose ends in search suggestions and filters.

### Added

- **Linked documents** on a document's page (JD-121, JD-122): between the title and the tabs of the latest revision (Rendered and Source, the main file and each file), a drawing of the documents it links with: those linking to it on the left, this document in the middle, those it links to on the right (top to bottom on a phone), grouped by type, each type in its own shape with a dot for its status. Front matter values that are exactly a live document's ID count (from any of its files, and from other documents naming it), and so do the wiki links and bare IDs in the text of the file shown. Succession (`superseded_by`, `previous_plan`, `previous_review`) is a bold arrow from old to new, front matter links plain arrows and text mentions dashed. Archived and missing documents are left out; one outside the active project set shows its ID only. Five per type and side, then "+N more", which opens a list of the rest (the map names at most 150). Each document's card (title, ID, type, status, last change, how it is linked, why it needs attention, Open) shows on a pointer rest, on focus or on a tap. The section folds, and the browser remembers it; it keeps up with live updates.
- Tests of the page scripts in real browsers (JD-122): `tests/browser.rs` drives headless Chrome and Firefox over WebDriver, run with `just test-browser` and in CI's new `browser` job. They cover the text width after a live update, stale suggestion rows, the last status chip, and the link map's card, pop-up and fold.
- Post-quantum notes in the documentation: TLS in front of the server (Tailscale, Caddy, nginx with OpenSSL 3.5) in the deployment and Docker guides, and post-quantum `age` keys for backups.

### Changed

- The command line's HTTPS uses rustls with the aws-lc-rs provider in place of *ring*, and offers the post-quantum hybrid key exchange X25519MLKEM768 first, keeping X25519 for servers without it (JD-22). *ring* leaves the dependency tree.

### Fixed

- After a live update, a document's text keeps its width; it collapsed to one character per line (JD-118).
- Close matches in the top bar's suggestions come only from the projects being searched (JD-116).
- While a word is being typed after punctuation (`cache,r`, `items/aur`), the suggestions' text step searches the words already finished instead of nothing; a document ID being typed (`JD-1`) is not taken for a word (JD-117).
- A suggestion row shown for older text can no longer be opened by a click or by ArrowDown then Enter while the reply for the new text is on its way; Enter then searches the new text (JD-119).
- Removing the last status chip from the Board's long status picker returns the open statuses and says so, as unticking the last status does; it left an empty "Statuses:" chip (JD-120).

## [0.6.8] - 2026-12-09

Loose ends before 0.7: the top bar's search box suggests documents as you type, with a `/` shortcut to reach it, `title:` and `body:` in the search syntax, the phone menu shown wherever the page is scrolled, and `just release` noticing a stalled approval gate. The database moves to version 12.

### Added

- The top bar's search box suggests documents as you type (JD-112), from two characters: a document ID and the IDs it starts (`JD-10`, then `JD-100` to `JD-109`); titles, aliases and sub-file paths holding the words typed, the last as the start of a word, with the typed words (and the matching part of an ID) marked; when these find fewer than three documents, close matches allowing for a typing mistake ("Close match"), and documents whose text holds the full words typed, the text in double quotes or `body:` terms, each with a one-line snippet ("In the text"). At most five title rows and three text rows, one per document, then "Search for" the query; "No documents match" when nothing does. The arrow keys move through the list, Enter opens the chosen document (or, with none chosen, searches as before), typing clears the chosen row at once, and Escape closes the list (or stops a reply still on its way), keeping the text; on a phone it shows right under the top bar. Suggestions come from the projects Search searches (the active project set's; a page shown before its set changed gets the reload notice instead), never from archived documents, and `GET /admin/search/suggest` is audited only when refused (`admin:documents.suggest`).
- `/` puts the cursor in the top bar's search box from anywhere on a page but a field (JD-112), in place of Firefox's Quick Find; **Keyboard shortcut: / to search** in the username menu turns it off and on for the browser.

### Changed

- The search syntax has two column prefixes (JD-112): `title:word` finds the word in titles and aliases (a sub-file's path) only, and `body:word` in the text only, also before a quoted phrase (`title:"rate limit"`), with `*` (`title:deliv*`), `-` (`-body:redis`) and `OR`. They work on the Search page, in `search_documents` and in `joedocs search`. Until 0.6.7, `title:x` and `body:x` were searched as text, as the phrase `title x`; a query that relied on that now searches one column. Any other `word:` is still searched as text, and `title:` with nothing after it is dropped.
- The database moves to version 12 (JD-112): migration 12 adds an unstemmed index of titles and aliases (and sub-file paths) for the top bar's suggestions, filled from the search index on the first start, so no reindex runs. 0.6.7 refuses a version 12 database, so going back means restoring a backup taken before the upgrade.
- `just release` notices a stalled approval gate: when, before the first approval, the Release run's `release` deployment waits for a job no runner picked up and there is nothing to approve, for 5 minutes (0.6.7 waited 15 minutes in silence), it shows the run's link and offers to cancel the run (type `cancel`); the cancelled run's jobs are then re-run as other no-runner jobs are. Before cancelling it reads the run again, and cancels nothing if the run changed while you answered (an approval, a pending deployment, a runner, another attempt) or cannot be read. Any other answer stops it with the commands, cancelling and approving nothing, and so does a stall on the last of the 3 attempts, when no re-run is left (JD-22).
- **Dependencies:** `serde`, `serde_core` and `serde_derive` 1.0.230. Version 1.0.229 of all three was yanked on 2026-12-09, so `cargo deny check advisories` failed on it.

### Fixed

- On a phone (720 px wide or less), the menu opened from the top bar's "JoeDocs" button now shows right under the top bar wherever the page is scrolled, without moving the page; before, it opened at the top of the page, out of view when the page was scrolled down. A long menu scrolls inside itself, and a tap outside it closes it, as its button, a choice and Escape do (JD-111).
- With the side menu folded to its icons (0.6.7), the arrow keys, Home and End no longer stop working across the page: the menus' keyboard handling took them from every element, so they did not scroll the page, move the caret in a text field, or move through the search box's suggestions (JD-113).
- On a phone, every item of the username menu (Your account, the `/` switch, the project sets, Sign out) is at least 44 px high, easier to tap; it was 40 px (JD-112).

## [0.6.7] - 2026-12-08

The last web interface touches of 0.6: each menu page's icon in its title, a side menu panel in its own shade that folds to its icons, and the writing API key's ID recorded beside its name, with an option to show a renamed key's current name; `just release` now waits for CI on `main` and re-runs jobs no runner picked up.

### Added

- Two server-owned front matter keys (JD-108): `created_by_key`, the ID of the API key that created a document, and `updated_by_key`, the ID of the key that wrote its latest revision, each right after its name key (`created_by`, `updated_by`). A revision written without an API key (the web interface, the admin API, the command line) removes `updated_by_key`. In a multi-file document they are the main file's, like `updated_by`. Like the other server-owned keys, clients cannot set them, so a client front matter key of either name is now refused. `created_by` and `updated_by` keep holding names, and documents written before 0.6.7 are not rewritten.
- A configuration key, `admin.web_current_key_names` (`JOEDOCS__ADMIN__WEB_CURRENT_KEY_NAMES`, default `false`): on, the web interface shows a renamed API key's current name where documents and history record an earlier one, on a document's page, History, the Board and its preview, and the Documents list, with the recorded name kept in view (`new-name (recorded as old-name)`, or the current name with "Recorded as old-name" as its tooltip). A name is matched through the recorded key ID, or else through the key's earlier names, never when a user or admin token has that name, nor for `admin` (the command line's). Stored documents, the history, search and filters keep the recorded names (JD-108).
- A small round button at the top of the side menu folds it to a column of its icons, with the labels as tooltips on hover and keyboard focus, and opens it again; the choice is kept per browser. On a phone the menu works as before (JD-108).
- `just release-test` checks `just release` against a fake `gh` in temporary repositories (JD-108).

### Changed

- Each menu page's title (Overview, Board, Documents, Projects, Keys, Users, Audit, Archive and Maintenance) starts with its menu icon, in the title's colour (JD-108).
- The Account page's Appearance tab has no Save button: choosing a light or dark theme saves it and shows it at once, switching the page to that theme's mode (a dark theme chosen on a light page switches to dark, and the reverse). A choice the server refuses, or that cannot be saved, is put back, with the reason (JD-108).
- The side menu's panel is a shade apart from the page: a little darker on light themes and lighter on dark ones, with its hovered link a step further, in JoeDocs' colours and every bundled theme. Both colours are generated from a theme's palette, so theme files need no change (JD-108, see [`docs/theme.md`](docs/theme.md)).
- `just release` checks CI on `main` last and waits for it (5 minutes for the run to appear, an hour per attempt), re-runs jobs no runner picked up (up to 3 attempts in all), and reads `origin/main` again before tagging. It re-runs the Release run's no-runner jobs the same way until the first approval (JD-108).

### Fixed

- A multi-file document's main file named in `file` with `.md` in a mixed case (`Roadmap.Md`) is the main file, as `Roadmap.md` and `Roadmap.MD` already were: the MCP tools act on it instead of refusing it as a sub-file, and the document page opens it at its own address.
- The Docker guide no longer says `docker exec … joedocs check` sees the running server's settings like a client machine's check: it runs inside the container with the container's creation-time environment, and reads the configuration file again. The guide points to `docker run --rm` after a changed variable or config file (JD-107).

## [0.6.6] - 2026-12-07

Themes for the web interface: ten bundled palettes, five light (Catppuccin Latte, Flexoki Light, Lupine, Rosé Pine Dawn and White) and five dark (Catppuccin, Gruvbox Material, Jade Horse, Nord and Tokyo Night), beside JoeDocs' own colours, more from a themes directory of palette files (the themes guide has the format and a converter for Omarchy themes), a server default for each of light and dark set by two new keys, and each user's own choice on the Account page's new Appearance tab. Every colour reaches 4.5:1 contrast in every theme. With nothing set, every page looks as in 0.6.5. No migration: the database stays at version 11, so going back to 0.6.5 is a reinstall, after removing the three new keys from the configuration if you set them. Also `serde_json` 1.0.157, for two RustSec advisories. See [upgrading](docs/upgrading.md#065-to-066).

### Added

- Themes for the web interface (JD-105): three configuration keys, `admin.web_theme_light` and `admin.web_theme_dark` (the server's default light and dark themes, `joedocs` by default) and `admin.web_themes_dir` (a directory of theme palettes, by default `themes` beside the config file). Ten palettes from Omarchy are bundled: light `catppuccin-latte`, `flexoki-light`, `lupine`, `rose-pine` and `white`, and dark `catppuccin`, `gruvbox-material`, `jade-horse`, `nord` and `tokyo-night`; the directory adds `<name>.css` palette files in the format the themes guide describes, read as data. A key naming no theme of its mode, or a bad file, stops `serve` with an error naming the key or file; `joedocs check` reports them as problems first.
- Every page of the web interface carries the server's default light and dark themes (`data-light` and `data-dark` on `<html>`) and links the generated `themes.css` (JD-105). With both keys at `joedocs`, every colour is as in 0.6.5. The light or dark button and the system preference work as before; the print page stays JoeDocs light.
- A themes guide, [`docs/theme.md`](docs/theme.md): the bundled themes, how contrast is kept, choosing themes, and adding your own, with an example file, a script that converts an Omarchy theme's `colors.toml`, and what each error means (JD-105).
- An Appearance tab on the web interface's Account page, where a signed-in user chooses their own light and dark themes, or the server's default (JD-105). The choice is theirs alone and follows them to every page; a theme the server no longer has falls back to the default.

### Fixed

- The Maintenance page's **Run check** gives the same report as `joedocs check` on the server: it now reports the configuration warnings, and, with themes, reads the themes directory again, so a palette that would stop the next start is found first (JD-106 MED-03).

### Security

- **`serde_json` 1.0.157**, for [RUSTSEC-2026-0649](https://rustsec.org/advisories/RUSTSEC-2026-0649) (a `RawValue` read from a JSON map was not checked to be one JSON value; JoeDocs does not use `RawValue`) and [RUSTSEC-2026-0650](https://rustsec.org/advisories/RUSTSEC-2026-0650) (parsing a JSON value from untrusted input could overflow the stack). `cargo deny check advisories` reports no advisory, with none ignored.

## [0.6.5] - 2026-12-06

Reactivating a revoked API key with a new token, icons in the side menu, a fixed or full width button (with document text kept to a readable line, set by the new key `admin.web_text_width`), a two-row top bar on phones with `☰ JoeDocs` as the menu's button, and two `just release` changes: one typed version approves both deployments, and a CI run still in progress is named as such. No migration: the database stays at version 11, so going back to 0.6.4 is a reinstall, after removing `admin.web_text_width` from the configuration if you set it. See [upgrading](docs/upgrading.md#064-to-065).

### Added

- `joedocs key reactivate NAME` and `POST /admin/v1/keys/{name}/reactivate` (`keys.reactivate`) bring a revoked API key back with a new token, printed once, alone on the last line. The key keeps its ID, name, grants and past names; the revoked token never works again. An active key is refused with `invalid_argument` (JD-103).
- A fixed or full width button beside the light or dark button in the web interface's top bar: full width lets every page fill the window beside the menu, as the Board does. It is off by default, remembered by the browser like the theme, and not shown on narrow screens (JD-103). A document's text still stops at a readable line, 100 characters, while its tables, code and diagrams use the whole width; the new key `admin.web_text_width` (`JOEDOCS__ADMIN__WEB_TEXT_WIDTH`) sets that cap, from 40 to 400 characters, or turns it off with `0`.
- A revoked API key's page in the web interface has an Actions menu with **Reactivate**, which shows the new token once, as Rotate does (JD-103).

### Changed

- Each item of the web interface's side menu has an icon before its label, in both themes and the system's (JD-103).
- On a phone, the web interface's top bar is two rows: `☰ JoeDocs`, the light or dark button and the username menu, then the search box. `☰ JoeDocs` opens and closes the menu, which no longer takes a row of its own while folded, and Escape closes it (JD-103).
- `just release` says when CI on `main`'s head is still running, with the run's link and to run it again once CI passes, instead of calling the run "not a success"; a failed run is named by its conclusion and link (JD-103).
- The refusals for a revoked API key (grant, ungrant, rotate, rename) say to reactivate it, not to create a new key. Their codes are unchanged. The Revoke dialog no longer says revoking cannot be undone (JD-103).
- Developer tooling: `just release` asks for the version once. Typed back at the first `release` deployment (the crates.io publish), it approves that and, after the GitHub release, the container images, instead of asking at each.

## [0.6.4] - 2026-12-06

A page for each API key, renaming keys, server-filled `${...}` variables in front matter, the document page's right panel staying in view, the diagram viewer closing on a click outside, exclusive temporary files for document writes, and `just release`. Migration 0011 adds a table and an audit log column (database version 11), so going back to 0.6.3 needs the backup taken before the upgrade. See [upgrading](docs/upgrading.md#063-to-064).

### Added

- `joedocs key rename NAME NEW_NAME` and `POST /admin/v1/keys/{name}/rename` (`keys.rename`) rename an API key. Its token, ID and grants stay, so its clients keep working; what was written under the old name keeps it, and later writes carry the new one. A name a key has had is never used again: creating or renaming a key to it is refused with `already_exists` (JD-102).
- Server-filled variables in front matter: a string value a client writes (or a string in a list) may hold `${api_key_name}`, `${client}` or `${now}`, which the server replaces with the write's API key name, client name and time. They work in every MCP write that takes front matter, never in keys, bodies, titles or project files. `docs/reference.md` § Front matter lists them (JD-102).
- Each API key has a page in the web interface, `/admin/keys/{name}`, laid out as a project's page: its details and earlier names, its grants (each linking its project, with Remove and a Grant form), its last 20 audit entries (its own calls and the admin actions done to it), and an Actions menu with Rename, Rotate and Revoke. A name the key had before redirects to its page (JD-102).
- Developer tooling: `just release vX.Y.Z [--dry-run]` (`scripts/release.sh`) releases from a merged `main`: it checks the branch, the version, the dated changelog section, the first-run test's default, the tag, CI, crates.io and the advisories, stopping at the first problem with the step and the reason, then signs and pushes the tag, watches the Release run and approves each deployment only on the version typed back. `--dry-run` reports every check and changes nothing (JD-102).
- The audit log records which API key an admin action on a key (grant, ungrant, rotate, revoke, rename) was done to, in a new `target_key_id` column (migration 0011). `joedocs audit` and `GET /admin/v1/audit` show the same fields as before.

### Changed

- The API keys table lists and creates keys only: each key's name links its page, where its grants, Rename, Rotate and Revoke now are, in place of the Manage controls in its row. A project's page links each of its keys there too (JD-102).
- The diagram viewer closes on a click or tap outside the picture, as on Escape and Close, and gives focus back to the diagram's Expand button. A drag that ends outside, a pinch and the toolbar's buttons leave it open (JD-102).
- **Skills:** `joedocs-planner` records `signed_off_via: "${api_key_name}"` when you sign a plan off, so the plan names the key that closed it (and removes it again on a server before 0.6.4, which stores the text as written). `joedocs-idea-architect` follows the history's `next_start` when it recovers an earlier critique round, and says so when a round is in none of the pages, rather than stopping at the first page (JD-95 R2-LOW-01).
- A front matter string with `${` that is not a variable (an unknown name, capitals, spaces, or no closing `}`) is refused with `invalid_argument` (field `front_matter`, or `files` in `write_document_files`), naming the key. Write `$${` for a literal `${`. Values stored before 0.6.4 are not changed (JD-102).

### Fixed

- **A document page's right panel stays in view** (JD-101). Over 1000 px wide it scrolled away with a long document, leaving an empty column; now a panel shorter than the window stays under the top bar, and a taller one scrolls with the page until its last line shows, then stays there, measured again when a section folds or the window changes size. At 1000 px and below, where the panel sits under the document, nothing changes.

### Security

- Document writes go through a temporary file with a random name, created new (`O_CREAT|O_EXCL`), so a file or symbolic link already at the old fixed name (`.<name>.joedocs-tmp`) is never written through, and a failed write removes only the file it made (JD-85, JD-102).

## [0.6.3] - 2026-12-05

Project sets and full filters: named sets of projects, each user's own, that the Board, Overview, Documents, Search and Archive show while one is active, switched from the username menu, which now closes like the other menus; Search and Archive filter by several projects, types and statuses with chips; and the Account page in two tabs of cards. Migration 0010 adds a column to the users table (database version 10), so going back to 0.6.2 needs the backup taken before the upgrade. See [upgrading](docs/upgrading.md#062-to-063).

### Added

- **Project sets** (JD-97): a named list of projects, yours alone, that the Board, Overview, Documents, Search and Archive show while it is active. Make, edit, rename and delete them on Your account's Project Sets tab, and switch between them, or back to All Projects, in the menu under your name, which shows the active set's name beside your user name in every browser you are signed in to. The Board and Documents remember their last view for each set, and All Projects keeps the views from before. Up to 20 sets, names of 1 to 40 characters. A set is a view, not a permission: a document's own address, a project's page, and the Projects, API keys, Users, Audit and Maintenance pages still show everything. Under a set the Overview leaves out Recent activity and the History card's last change time, which can be another project's. Saves are not audited; a refused one is. Migration 0010 adds the `users.web_ui_config` column that holds them; going back to 0.6.2 needs the backup taken before the upgrade.

### Changed

- **Search filters by several projects, types and statuses** (JD-22, JD-97 §13): Documents' filter parts, with the comma form in the address (`?project=a,b`), and every filter in force as a removable chip with Clear all, the `key=value` and JSON front matter filters included. An unknown project, type or status in the address is now refused with `400` and a link to start again, as on Documents (it was `404` for a project, and a message under the form for a type). The command line and the admin API search as before.
- **Archive filters by several projects and types, and has the View menu** (JD-22, JD-100 REQ-16): Documents' filter parts replace the one-project picker and the type list, with chips and Clear all, and the View menu orders the list by archived time (the default, newest first), document ID, title or project. Its table no longer sorts by clicking a column header: the order is in the address, so it can be shared. Addresses from earlier versions show the same list; an unknown project, type, sort or order is refused with `400`. `joedocs archive list` and `GET /admin/v1/archive` are unchanged.
- **The Account page is cards in two tabs** (JD-97): a summary of who is signed in, the authenticator and when the session ends, then **Project Sets** (`/admin/account`) and **Security** (`/admin/account?tab=security`), each a grid of cards. Security holds the password, authenticator and devices cards; the password form now opens in a dialog from its card. A password change or a revoked device returns to the Security tab.
- **Dependencies:** `pin-project-lite` 0.2.19, used through `tokio`, `axum` and `rmcp`. Its author yanked 0.2.16 to 0.2.18 on 2026-12-02, when 0.2.19 fixed the macro accepting code that pin-project rejects, so `cargo deny check advisories` failed on 0.2.17. Nothing in JoeDocs uses the macro directly.

### Fixed

- **The username menu closes when you click elsewhere** (JD-98). It was a `<details>` that stayed open until its button was clicked again; it is now a popover, as the Actions menus are: it closes on a click outside it, on Escape and once you choose an item, gives focus back to its button, and its items are reached with the arrow keys. At 390 px it opens as a sheet at the foot of the window.
- **The idea architect takes in every critique round, once, as written** (JD-93). A challenge round read each `critique/<lens>` file at the idea revision the critic read, from before the critique was written, so it got no critique or an earlier round. It now reads each round at the revision the critic wrote it: the latest round directly, a round a critic handed back at the revision the hand-back names, and earlier rounds not yet answered from the critique file's history. It checks which idea revision each round critiques; converting the idea to multi-file does not make a critique look older. Every later revision of an idea, not only a challenge round, also takes in critique rounds not yet answered, including ones you ran with `joedocs-idea-critic` on its own, without starting another critic. A finding about an older idea revision is checked against the current wording first. Each round taken in is listed under Critiques read in the idea. Reinstall the skills to pick this up.

## [0.6.2] - 2026-11-30

Project instructions: each project's own `AGENTS.md` and `ABOUT.md`, read and written over MCP and followed by the agent skills, a Project page in the web interface, a notice whenever a project's `AGENTS.md` changes, and an idea critic skill. Dialogs now accept on Enter. No migration: the database stays at version 9, and going back to 0.6.1 needs only the older binary. See [upgrading](docs/upgrading.md#061-to-062).

### Added

- **A project's own files.** Each project folder can hold `AGENTS.md` (instructions for agents working on the project) and `ABOUT.md` (about the project). They are not documents: no ID, type or front matter, stored exactly as written, with one history commit per change and one revision number for the pair. **`get_project`** (`project`, `version`) returns the project's details and both files at a revision; **`update_project`** (`project`, `file` `AGENTS` or `ABOUT`, `content`, `expected_revision`, `summary`) writes one. A stale `expected_revision` is refused with `conflict` naming the project and its `current_revision`, a file changed by hand with `integrity`, and content over the size limit with `too_large`. `list_projects` gives each project's `revision`, and `joedocs check` reports problems with the files under "Project files".
- **The `AGENTS.md` notice.** Whenever a project's `AGENTS.md` changes, a notice at the top of the Board, the Overview and the Project page says who changed it and when, with a link to the change. A signed-in user's **Mark reviewed** on the Project page closes it for that revision; a later change opens it again. An admin token's session sees the notice without the button, and its request is refused (`403 user_required`).
- **The Project page** (`/admin/projects/{name}`): the project's details; its documents, with how many are live, archived and need attention and, for a signed-in user, how many they starred, each linking its list; the API keys granted it; `ABOUT.md` and `AGENTS.md` rendered as documents are (wiki links, Mermaid, PlantUML); and an Actions menu with View board, View document list and Change title. Its **History** lists each revision of the two files, with a **diff** of one file between two revisions.
- **Changing a project's title:** `joedocs project title NAME TITLE`, the admin API's `POST /admin/v1/projects/{name}/title`, and Change title on the Project page. The name and key never change.
- **The `joedocs-idea-critic` skill:** an independent critique of one idea revision through one lens (evidence, operator or sceptic), with findings, severities and a verdict in the idea's `critique/<lens>` file, round by round. The idea architect's challenge round, when you ask for one, dispatches one critic per lens.

### Changed

- **Project names open the Project page:** on the Overview and Projects pages, and in the breadcrumb of a document's page, its History and its diffs, which used to open the project's document list.
- **The agent skills follow the project's `AGENTS.md`:** each reads the project's files once the project is known, and follows `AGENTS.md` after the system instructions, the skill and the user's request, and before the repository's `AGENTS.md`. It never widens a skill's permissions. Reinstall the skills to get this.

### Fixed

- **Enter in a dialog accepts, Escape cancels.** Enter in a dialog's text field used to press Cancel, the form's first button; it now carries out the dialog's action. A dialog with no field opens with focus on its action, and a dialog shown again after a refused form (a blank title, a name in use) closes with Escape like the others.

## [0.6.1] - 2026-11-29

The Overview page's first panels, Only starred on the Board, a mark for multi-file documents, an explicit `"multifile": false` in every document result, and the running version in `serve`'s log. No migration: the database stays at version 9, and going back to 0.6.0 needs only the older binary. See [upgrading](docs/upgrading.md#060-to-061).

### Added

- **The Overview's panels.** **Needs attention**, for every session: the live documents the Board lights (an `attention` reason on the main file, an open status), the five that have waited longest, with their reasons, framed in yellow. For a signed-in user, side by side where there is room, **Starred** (the five most recently starred, framed in blue) and **Recently viewed** (framed in green): opening a live document's page puts it first in their list of five. A panel with nothing in it is not shown; when Needs attention or Starred has more, **View more…** in its footer opens the Board's Only needing attention or Documents' Only starred. The tables sort by any column. Like stars, a user's recently viewed documents are their own: no other user and no agent sees them, and they write no revision, commit or audit row. An admin token's session has neither panel and records no views.
- **Only starred on the Board.** A signed-in user's Filters panel has an Only starred switch beside Only needing attention (`starred=1`, with a chip), and a ★ beside each starred card's ID; with both switches on, a card must be both. The remembered Board view keeps the switch, for signed-in users only. For an admin token's session there is no switch, and `starred` is refused (`400`), as is any value other than `1`.
- **🗃️ beside a multi-file document's ID** on Board cards, Documents rows and the Overview's panels (named "Multi-file document" for screen readers).
- **`serve` logs the running version** first, `starting JoeDocs 0.6.1`, before it catches up the index, and its `listening` line carries `version`.

### Changed

- **`"multifile": false`** is now in every document object of the MCP tools' results (`get_document`, `list_documents`, `search_documents`, `get_document_history`, `diff_document`), the CLI's `--json` and the admin API, where a single-file document used to leave the key out. `files` is still left out for a single-file document.
- **The Overview's Index card is gone:** its state (current, or behind the history with a link to rebuild it) is in the Health card, beside the check and the address it listens on. The `INDEX.md` line it had is gone too (0.6.0 stopped maintaining those files).
- **A download from the document page** names its file from the document's metadata, without reading its latest content.

## [0.6.0] - 2026-11-29

The first release on the [roadmap to 1.0](README.md#roadmap): a better document page (an Actions menu that closes like other menus, Print, Download, full-window diagrams, folding side panel), private stars with an "Only starred" switch on Documents, `reindex` refusing history from a newer JoeDocs, and the end of `INDEX.md`. **Migration 0009** makes the database version 9, so going back to 0.5.x needs the backup taken before the upgrade: 0.5.x refuses a version 9 database. See [upgrading](docs/upgrading.md#057-to-060).

### Added

- **Stars.** A signed-in user stars a document with the ☆ beside its title, and unstars it the same way. A star is the user's own: no other user sees it, and it is not in the document, its history, search, MCP replies, the admin API, or the audit log once set (a refused star request is audited). Removing a user removes their stars; an archived document keeps them for when it is restored. A session signed in with an admin token has none (`403 user_required`). Stars are kept in a new table of per-user marks (migration 0009, `user_marks`), so later marks need no migration.
- **"Only starred" on Documents.** The Filters panel has an "Only starred" switch (`?starred=1`, with a chip) for signed-in users, and a ★ marks each starred row. An admin token's session has no switch, and `starred` is refused for it (`400`), as is any value other than `1` (an empty one included). The remembered Documents view keeps the switch, for signed-in users only.
- **Print.** The Actions menu's Print opens the shown revision and file in a new tab (`/admin/documents/{id}/print`), always in the light theme, with the title, its facts, the body and drawn diagrams, and a "Print or save as PDF" button that is left out of the printout. Print and the downloads keep the revision that was on screen when a newer one is written meanwhile; a download of the latest revision keeps its plain file name.
- **Download in the Actions menu:** "Download (.md)" for the shown file and, for a multi-file document, "Download all files (.tgz)". The side panel keeps its Download section.
- **Full-window diagrams.** Each drawn Mermaid or PlantUML diagram on a document page has an Expand button, and a click on it opens it too: a full-window view to zoom (buttons, mouse wheel, pinch, `+` and `-`) and move (drag, arrow keys), where `0` resets and Escape closes. A live update of the page waits until the view is closed. A PlantUML image that failed to load has no Expand.
- **The side panel folds.** Each section of a document page's side panel (Properties, Files, On this page, Download, Revisions) folds by its heading, with Expand all and Collapse all above them, and the browser remembers each section's state for the next document.
- **`README.md` says what to expect before 1.0:** an upgrade may need migration steps, listed in `docs/upgrading.md`; `CHANGELOG.md` says whether going back needs a backup; going back means restoring a backup taken before the upgrade.

### Changed

- **`joedocs reindex` refuses history from a newer JoeDocs.** A history commit with a `JoeDocs-` trailer or a `JoeDocs-Action` this version does not know stops the rebuild before anything is replaced (exit 70), naming the commit and what is unknown, with the advice to use a newer JoeDocs or restore a backup. `serve`'s rebuild on start does the same, and `joedocs check` reports those commits. Every history earlier versions wrote still rebuilds; trailers that do not start with `JoeDocs-` are ignored as before. From 0.6.0 on, a downgrade fails safely instead of rebuilding a wrong index.
- **The document page's Actions menu** sits at the right end of the breadcrumb's line and opens over the page. It closes on a click outside it, on Escape, or once an item is chosen, giving focus back to its button, and it is on every document page. A live update of the page waits until the menu is closed.
- **The breadcrumb opens the main file:** on a file of a multi-file document, the document ID in the breadcrumb links to its main file.
- **`joedocs status` and `joedocs check` no longer have `INDEX.md` lines** in their text. The JSON of `GET /admin/v1/status` keeps `stale_index_files`, always `[]`, until 1.0.

### Deprecated

- **`documents.index_file`** (`JOEDOCS__DOCUMENTS__INDEX_FILE`) has no effect. It is still accepted, so an older config file still starts the server, but setting it gives a warning: `serve` logs it, and `status` and `check` show it (`check` exits `1`). It is removed in 1.0, and `config.example.toml` no longer lists it.

### Removed

- **`INDEX.md` is no longer maintained.** No write, `project add`, `reindex` or `serve` creates or updates it. On `serve`'s first start of 0.6.0, and on `reindex`, each `INDEX.md` left in a project folder or a multi-file document's folder is replaced, once, by a short notice that it is no longer maintained and can be deleted; a deleted one is never created again. Find documents in the web interface, or with `joedocs list` and `joedocs search`. The history still ignores these files, and their paths stay reserved.

## [0.5.7] - 2026-11-28

PlantUML drawn on the server itself, link rewriting on rename, MCP file tools that make a single-file document multi-file, the Board's filters and sort on the Documents page (and its parts on Search, Archive and Audit), `list_documents` across projects, and `cargo binstall`. The database stays at version 8 (no migration); the new configuration key and MCP parameters are optional.

### Added

- **PlantUML diagrams drawn by the local `plantuml` command.** With `admin.use_plantuml_cli = true` (`JOEDOCS__ADMIN__USE_PLANTUML_CLI`, default `false`) and `plantuml` on the server's `PATH`, the web interface shows each PlantUML block as an image from `/admin/diagrams/<key>.svg`, drawn on the server, so no diagram text leaves it.
  - Each diagram is drawn once and cached by the SHA-1 of its source under `<state_dir>/cache/plantuml/`; an edited diagram gets a new key and is drawn again. The cache is not backed up and is safe to delete.
  - The key takes precedence over `admin.web_plantuml_url`. When it is on but no `plantuml` is found, `serve` logs a warning and uses the server URL or shows the source, as before.
  - `joedocs status` shows how diagrams are drawn (`PlantUML diagrams: ...`), and so does the admin API's `/admin/v1/status` (`diagrams`).
- **`rename_document` can rewrite the links to the old title.** With `rewrite_links: true` (default `false`), the wiki links and embeds to the old title (`[[Old]]`, `[[Old|label]]`, `[[Old#heading]]`, `![[Old]]`) in the project's other live documents, every file of each, are rewritten to the new title, keeping their heading and label. Links in code spans and code blocks, and links that resolve to another document, are left alone.
  - The rename and every rewrite are one commit. Each rewritten document gets one revision with the new action `relink`, and the result lists them in `relinked` (`{document_id, revision}`).
  - All or nothing: a rewritten file over `server.max_document_bytes` (`invalid_argument` on `rewrite_links`) or a hand-edited file of a linking document (`integrity`) stops it before anything is written.
  - The commit names the rewritten documents in new `JoeDocs-Relinked` trailers (and their files in `JoeDocs-Relinked-File`), which `reindex` replays.
- **`list_documents` lists several projects.** Its `project` takes one name as before, several (a list, or names joined by commas), or `"*"` for every project the key can read, as `search_documents` does. Every named project must be one the key can read, or the call fails naming it; `"*"` never lists another project. One name gives exactly the 0.5.6 result.
- **`DESIGN.md`** for contributors: the admin web interface's design rules (JavaScript is required, every page change is checked in Chrome and Firefox, filtering pages reuse the Board's filter parts), linked from `AGENTS.md`.
- **`cargo binstall joedocs`** downloads the release archive for Linux x86_64 and aarch64 and Apple silicon Macs instead of compiling (`[package.metadata.binstall]` in `Cargo.toml`).

### Changed

- **`new_document_file` and `write_document_files` make a single-file document multi-file** instead of refusing it: after every check has passed, they convert it (a `convert` revision, as `joedocs document convert`) and then add or write the files, so the call gives two revisions. A call that fails a check converts nothing.
- **The Documents page filters and sorts as the Board does.** A Filters bar shows the filters in force as chips, with their count, Clear all and a View menu for the sort (ID, Title, Type, Status, Revision or Last updated) and the order; its panel holds a searchable picker for projects and pills for types and statuses, several at once. The page lists one project, several or all: a bare `/admin/documents` now shows every project (it showed the first), with a Project column whenever more than one is shown. Column headers still sort. The address takes comma-separated values (`?project=a,b&type=plans,ideas`) as the Board's does, and every 0.5.6 Documents address shows the same documents; an unknown project, type or status is now refused with `400` and a link that resets the view (an unknown project was `404`).
- **Search, Archive and Audit use the Board's filter parts:** Search and Archive choose their project with the searchable picker, one at a time; Audit's quick filters are pills, the one in force lit, and the filters that leave rows out (`outcome_not`, `tool_not`) are chips whose × removes them. Their addresses are the same as in 0.5.6.

### Security

- **The `plantuml` command runs fenced in:** without a shell, with a cleared environment (`PATH`, a `HOME` in the cache directory and `PLANTUML_SECURITY_PROFILE=SANDBOX`, so `!include` cannot read the server's files), at most two at once, with a 10-second limit and an 8 MiB cap on its output. An SVG is served with `X-Content-Type-Options: nosniff` and the Content-Security-Policy `default-src 'none'; style-src 'unsafe-inline'; sandbox`, so a diagram cannot run script even when opened on its own.

## [0.5.6] - 2026-11-26

Everything since 0.5.5, which the pre-releases 0.5.6-dev to 0.5.6-rc.3 brought first:

- container images on Docker Hub and GHCR that set up a server on their first start;
- a web interface that keeps up with you: live document pages, a new Board Filters panel, and remembered views;
- agent skills with plan amendments, and a research workflow (beta);
- a Claude Code plugin.

`rmcp` 3.12 takes `chrono` out of the dependency tree, so no RustSec advisory is active, and 0.5.6 is published to crates.io and Homebrew. The configuration, MCP tools, admin API and database are unchanged: no migration, and the database stays at version 8. The pre-release sections below record the steps in between.

### Added

- **Container images on Docker Hub and GHCR.** Each release publishes `joeworks/joedocs` (`docker.io`) and `ghcr.io/joelee/joedocs` for `linux/amd64` and `linux/arm64`. They hold the release's own static Linux binary on Debian slim with `git`, with nothing compiled for the image, so the image runs the binary the GitHub release attests.
  - **Tags:** a release is tagged `X.Y.Z`, `X.Y` and `latest`, and a pre-release only its exact version.
  - **Verification:** each image carries an SBOM and build provenance, and a GitHub attestation (`gh attestation verify oci://ghcr.io/joelee/joedocs:<tag> --repo joelee/joedocs-mcp`).
- **A standalone first run.** `docker run -d -p 127.0.0.1:8750:8750 joeworks/joedocs:<tag>` sets up a server on its own.
  - It creates the store, turns the web interface on, and creates the user `admin` on a store with no users. `JOEDOCS_INITIAL_ADMIN` names another user, or none when empty.
  - It prints the sign-in address, the user and a one-time password, which leads to choosing a password and setting up an authenticator as before.
  - It warns that without a volume of your own, the data lives in an anonymous Docker volume.
  - Later starts, and stores that have users, are left as they are.
  - Other `docker run` arguments run as a command (`docker run --rm IMAGE joedocs --version`).
  - This also applies to the repository's `compose.yaml`.
- **A Docker installation guide,** `docs/docker.md`. It covers:
  - the first sign-in and named volumes;
  - local directories for the vault and state, as your own user;
  - configuration, ports and HTTPS;
  - a Compose file for the published image;
  - keys and Claude Code, and commands;
  - backups, tags and upgrades, and verifying an image.
- **Claude Code plugin.** The repository is now a Claude Code plugin marketplace: `/plugin marketplace add joelee/joedocs-mcp`, then `/plugin install joedocs@joedocs`.
  - The plugin connects Claude Code to a JoeDocs server (`JOEDOCS_URL`, default `http://127.0.0.1:8750/mcp`, and `JOEDOCS_API_KEY`) and bundles the `docs/skills` skills.
  - It has no version of its own, so installed copies pick up each change on `main` when Claude Code updates the marketplace.
  - Use the plugin or a manual setup (`claude mcp add` and copied skill folders), not both.
- **Live documents in the web interface.** A document's latest revision updates in place when it changes, whoever writes it: MCP, the admin API, or a local `joedocs` command.
  - It keeps your place and announces the new revision.
  - It waits while a dialog, menu or selection is open, and retries a refresh that fails.
  - It shows when the document was archived or you were signed out, even while the tab was hidden.
  - An older revision stays as it is.
  - The server pushes the change on a new stream, `GET /admin/documents/{id}/stream`. It sends events only for that document, and shares the Board stream's 32 places. It is audited as `admin:documents.stream`, with one row per document page opened.
- **Folding Board groups.** Grouped by type or project, each Board row's title folds the row to one line, with each status's count. The fold is kept in the address (`collapse=`), so live refreshes and copied links keep it. The Filters panel's open or shut state is kept the same way (`filters=closed`).
- **Remembered Board and Documents views.** The Board and Documents remember their last filters and order in the browser, and the menu's links lead back to them.
  - To forget a view: **Reset view** in the Board's actions menu, or the **Reset filters** button on Documents.
  - Only the page itself remembers its view, so an address the server refuses is never remembered.
- **Folders in the Files panel.** A multi-file document's Files panel lists the main file and the top-level files, then each folder, with its file count.
  - Folders fold. The shown file's folders start open, and your folds are kept while you move between the document's files.
  - A line now sets each section of the side panel apart.
- **Back to top.** A round 🔝 button at the bottom right returns a long page to the top.
- **Research workflow agent skills (beta).** Four new skills in `docs/skills/`:
  - `joedocs-research-coordinator`, your one contact. It turns a request into a brief and a research plan, and carries it to an approved report through seven checkpoints.
  - `joedocs-research-scout` and `joedocs-research-writer`, which the coordinator dispatches. They are hidden from the `/` menu.
  - `joedocs-research-critic`, which critiques a report through one lens. The `citations` lens checks every claim against its source. It also runs on its own, from any session or agent.

  A research is one multi-file `research` document. The coordinator keeps its state, task ledger and log there, so any session on any computer can resume it. Beta: it is subject to a live trial, and the workflow and document layout may change. See `docs/skills/README.md`.
- **Developers:**
  - `just board-drive-showcase` stages the Board for recording, on a store of its own (`.local/showcase`).
  - `SCRATCH_DIR` makes `just scratch-server` serve another seeded store under `.local/`.
  - `just docker-first-run-test` checks the image's first run without Compose.

### Changed

- **A new Board Filters panel.** The rows of checkboxes are replaced.
  - **Projects** are picked from a list with a search box, **Select all**, **Clear** and **Only**, and show as chips.
  - **Types and statuses** are pills, with an **All** pill for types, and **Open only** and **All** for statuses. Each shortcut is shown only while it would change something. A type or status list longer than 12 values uses the searchable list instead of pills.
  - **"Only needing attention"** is a switch, with a count of the documents needing attention.
  - **The panel's header line** shows the filters in force as chips you can remove, **Clear all** (with two or more chips), and the grouping, sort and order, whether the panel is open or folded.
  - **Nothing chosen means all,** so projects created later appear unless you chose projects by name.
- **Shorter Board addresses.** Several values are one key, separated by commas (`/admin/board?project=joedocs,omibot&type=plans,ideas`), and values at their defaults are left out, so a Board with nothing filtered is `/admin/board`.
  - Links with repeated keys (`project=a&project=b`) still work, and are rewritten in the new form at your next change.
  - An address naming an unknown project, type or status, or an unknown grouping, sort or order, is now refused with 400 and a link that resets the Board's view, instead of showing an empty Board.
  - An older JoeDocs reads a comma-separated value as one name.
- **The Board's 🏗️ mark** also shows for an approved plan whose `implementation_status` is `waiting-for-user` (paused for you) or `fixing` (building an amendment's steps). Its label and tooltip name the state ("Being built, waiting for you, STEP-02").
- **The side menu stays in view** as a page scrolls, on screens wider than 720 px.
- **The Board's busy message** for the 33rd open stream is now "Too many open live pages; close one and reload", since document pages share the places.
- **Agent skills: plans with amendments.** `joedocs-planner` now writes a plan as a multi-file document: the plan, fixed once approved, and `builder/steps.md` and `builder/log.md`, which only `joedocs-builder` writes.
  - After a build, the planner records the reviews you name (`reviews`, `implementation_status: in-review`).
  - The fixes or additions you agree go into an **amendment** of the plan (`amendments/NN-<slug>`, steps `AMD01-01`, ...). Each amendment is approved on its own, and the builder builds it on the same branch (`fixing`) without touching the plan's approval.
  - Your sign-off closes the plan with its amendments.
  - `implementation_status` gains `waiting-for-user`, `in-review` and `fixing`, and `joedocs-code-review` reviews against a plan's approved amendments too.
  - Plans written before keep working as before. See `docs/skills/README.md`.
- **Releases** (developers):
  - Advisories have their own check. `just ci` and `just deny` no longer check advisories; `just advisories` does, in a CI workflow of its own (`advisories.yml`) that does not block a merge. An active advisory still blocks a production release.
  - A pre-release tag (`vX.Y.Z-<pre>`) makes a GitHub pre-release only, with any active advisories listed in its notes.
  - The release workflow builds, smoke-tests and publishes the container images after a second approval.
- **Scratch and drive scripts** (developers):
  - `just scratch-server` locks its store for one run at a time.
  - A new scratch store also gets a multi-file research document with nested folders.
  - `just board-drive` with `DRIVE_PAUSE_MS=0` waits for a keystroke before each step.
- **Dependencies:**
  - `rmcp` 3.12 and `jiff` 1.0;
  - `rusqlite` 0.43, which bundles SQLite 3.54.1, and `qrcode` 0.15 (the authenticator QR code);
  - patch and minor updates of `clap`, `serde-saphyr`, `toml` and `toml_edit`.

  Timestamps, front matter and the database are written as before, and SQLite 3.54.1 reads the same database files.

### Security

- **`rmcp` 3.12, without `chrono`.** `rmcp` 3.12.0 makes `chrono` an optional feature, which JoeDocs leaves off ([modelcontextprotocol/rust-sdk#1474](https://github.com/modelcontextprotocol/rust-sdk/pull/1474)). `chrono` is gone from the dependency tree, and so is [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543) (`chrono` is unmaintained), which held 0.5.6 back as pre-releases. `cargo deny check advisories` reports no advisory, with none ignored. The MCP tools and their wire format are unchanged.
- **`url` 2.5.9** (with `form_urlencoded` 1.2.3), for [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592): `url` 2.5.8 could overflow the stack in `Url::origin()` on a URL with deeply nested `blob:` prefixes.

## [0.5.6-rc.3] - 2026-11-25

**Pre-release, on GitHub only: not for production use, and not published to crates.io or Homebrew.** As with 0.5.6-rc.2, `cargo deny` reports the RustSec advisory [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543): `chrono` is unmaintained, with no patched version. It comes in only through `rmcp`, the MCP SDK, which is making it optional ([modelcontextprotocol/rust-sdk#1474](https://github.com/modelcontextprotocol/rust-sdk/pull/1474), still open; tracked in the project's JoeDocs as JD-64). 0.5.6 follows when an `rmcp` release drops it. To try this pre-release, take the binaries from its GitHub release, build it from its tag, or pull its container image, `joeworks/joedocs:0.5.6-rc.3` or `ghcr.io/joelee/joedocs:0.5.6-rc.3`.

Container images on Docker Hub and GHCR, with a first run that sets up a server and its first user on its own, a Docker installation guide, and a Claude Code plugin. The configuration, MCP tools, admin API and database are unchanged.

### Added

- **Claude Code plugin.** The repository is now a Claude Code plugin marketplace: `/plugin marketplace add joelee/joedocs-mcp`, then `/plugin install joedocs@joedocs`. The plugin connects Claude Code to a JoeDocs server (`JOEDOCS_URL`, default `http://127.0.0.1:8750/mcp`, and `JOEDOCS_API_KEY`) and bundles the `docs/skills` skills. `scripts/sync-plugin-skills.sh` regenerates the bundled copy; `--check` fails when it is stale. The plugin has no version of its own, so installed copies pick up each change on `main` when Claude Code updates the marketplace. Use the plugin or a manual setup (`claude mcp add` and copied skill folders), not both.
- **Container images on Docker Hub and GHCR.** Each release publishes `joeworks/joedocs` (`docker.io`) and `ghcr.io/joelee/joedocs` for `linux/amd64` and `linux/arm64`, holding the release's own static Linux binary on Debian slim with `git` (no compiling, so the image runs the binary the GitHub release attests). A pre-release is tagged with its exact version only; a production release with `X.Y.Z`, `X.Y` and `latest`, and only when no RustSec advisory is active, like the rest of a production release. Each image carries an SBOM and build provenance, and a GitHub attestation (`gh attestation verify oci://ghcr.io/joelee/joedocs:<tag> --repo joelee/joedocs-mcp`).
- **A standalone first run.** `docker run -d -p 127.0.0.1:8750:8750 joeworks/joedocs:<tag>` sets up a server on its own: it creates the store, turns the web interface on, creates the user `admin` (`JOEDOCS_INITIAL_ADMIN` names another, or none when empty) on a store with no users, and prints the sign-in address, the user and a one-time password, which leads to choosing a password and setting up an authenticator as before. It warns that without a volume of your own the data lives in an anonymous Docker volume. Later starts, and stores that have users, are left as they are. Other `docker run` arguments run as a command (`docker run --rm IMAGE joedocs --version`). This also applies to the repository's `compose.yaml`.
- **A Docker installation guide,** `docs/docker.md`: the first sign-in, named volumes, local directories for the vault and state (as your own user), configuration, ports and HTTPS, a Compose file for the published image, keys and Claude Code, commands, backups, tags and upgrades, and verifying an image.

### Changed

- **Dependencies:** `jiff` 1.0 (dates and times), `rusqlite` 0.43, `qrcode` 0.15 (the authenticator QR code), `rmcp` 3.11, and patch and minor updates of `clap`, `serde-saphyr`, `toml` and `toml_edit`. The bundled SQLite stays 3.54.1. Timestamps, front matter and the database are written as before.

## [0.5.6-rc.2] - 2026-11-22

**Pre-release, on GitHub only: not for production use, and not published to crates.io or Homebrew.** As with 0.5.6-rc.1, `cargo deny` reports the RustSec advisory [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543): `chrono` is unmaintained, with no patched version. It comes in only through `rmcp`, the MCP SDK, which is making it optional ([modelcontextprotocol/rust-sdk#1474](https://github.com/modelcontextprotocol/rust-sdk/pull/1474); tracked in the project's JoeDocs as JD-64). 0.5.6 follows when an `rmcp` release drops it. To try this pre-release, take the binaries from its GitHub release, or build it from its tag.

A modern Filters panel for the Board: a searchable project picker, pills for types and statuses, a compact View menu and shorter addresses. Unknown filter values are refused, and a refused address no longer replaces a remembered view. The configuration, MCP tools, admin API and database are unchanged.

### Changed

- **A new Board Filters panel.** The rows of checkboxes are replaced. Projects are picked from a list with a search box, **Select all**, **Clear** and **Only**, and show as chips. Types and statuses are pills, with an **All** pill for types and **Open only** and **All** for statuses, each shown only while it would change something. "Only needing attention" is a switch that counts the documents needing attention. The panel's header line shows the filters in force as chips you can remove, **Clear all** (with two or more chips), and the grouping, sort and order, whether the panel is open or folded. Nothing chosen means all, so projects created later appear unless you chose projects by name. A type or status list longer than 12 values uses the searchable list instead of pills.
- **Shorter Board addresses.** Several values are one key, separated by commas (`/admin/board?project=joedocs,omibot&type=plans,ideas`), and values at their defaults are left out, so a Board with nothing filtered is `/admin/board`. Links and remembered views with repeated keys (`project=a&project=b`) still work, and are rewritten in the new form at your next change. An older JoeDocs reads a comma-separated value as one name. An address naming an unknown project, type or status, or an unknown grouping, sort or order, is now refused with 400 and a link that resets the Board's view, instead of showing an empty Board.
- **One reset on the Board.** The **Reset filters** button beside the Board's filters (0.5.6-rc.1) is gone: **Reset view** in the Board's actions menu (formerly "Reset the filters") does the same, forgetting the remembered view and showing the defaults. The Documents page keeps its **Reset filters** button.

### Fixed

- **A refused address no longer replaces a remembered view.** Opening a Documents address that the server refuses (for example `/admin/documents?sort=zzz`, `400`) saved it as the remembered view, so the menu's Documents link kept leading to the error page, which has no reset link. Now only the Board or Documents page itself remembers its view, so the Board's new `400` refusals are not remembered either. A Documents view saved this way under 0.5.6-rc.1 stays until you open `/admin/documents` and press **Reset filters**.

### Security

- **`url` 2.5.9** (with `form_urlencoded` 1.2.3), for [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592): `url` 2.5.8 could overflow the stack in `Url::origin()` on a URL with deeply nested `blob:` prefixes. `cargo deny` now reports only RUSTSEC-2026-0543 (`chrono`, through `rmcp`).

## [0.5.6-rc.1] - 2026-11-18

**Pre-release, on GitHub only: not for production use, and not published to crates.io or Homebrew.** As with 0.5.6-dev, `cargo deny` reports the RustSec advisory [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543): `chrono` is unmaintained, with no patched version. JoeDocs does not use `chrono` itself; it comes in only through `rmcp`, the MCP SDK, which is making it optional ([modelcontextprotocol/rust-sdk#1474](https://github.com/modelcontextprotocol/rust-sdk/pull/1474), for [#1469](https://github.com/modelcontextprotocol/rust-sdk/issues/1469); tracked in the project's JoeDocs as JD-64). 0.5.6 follows when an `rmcp` release drops it. To try this pre-release, take the binaries from its GitHub release, or build it from its tag.

A web interface that keeps up with you: a document's page updates itself when the document changes, the Board's groups fold, the Board and Documents remember their filters, the Files panel folds by folder, and the side menu stays in view. The configuration, MCP tools, admin API and database are unchanged.

### Added

- **Live documents in the web interface.** A document's latest revision updates in place when it changes, whoever writes it (MCP, the admin API, a local `joedocs` command), keeping your place and announcing the new revision; it waits while a dialog, menu or selection is open, retries a refresh that fails, shows when the document was archived or you were signed out (even while the tab was hidden), and reloads once for the page's first Mermaid diagram. The server pushes the change on a new stream, `GET /admin/documents/{id}/stream`, which sends an event only for that document and shares the Board stream's 32 places (audited as `admin:documents.stream`, one row per document page opened). An older revision stays as it is.
- **Folding Board groups.** Grouped by type or project, each Board row's title folds the row to one line with each status's count, kept in the address (`collapse=`), so live refreshes and copied links keep it; the Filters panel's open or shut state is kept the same way (`filters=closed`).
- **Remembered Board and Documents views.** The Board and Documents remember their last filters and order in the browser, and the menu's links lead back to them; a **Reset filters** button on each page forgets the view.
- **Folders in the Files panel.** A multi-file document's Files panel lists the main file and top-level files, then each folder, folding, with its file count; the shown file's folders start open, and your folds are kept while you move between the document's files. A line now sets each section of the side panel apart.
- **Back to top.** A round 🔝 button at the bottom right returns a long page to the top.

### Changed

- **The side menu stays in view** as a page scrolls, on screens wider than 720 px.
- **The Board's busy message** for the 33rd open stream is now "Too many open live pages; close one and reload", since document pages share the places.
- **`just scratch-server`** (developers): a new store also gets a multi-file research document with files in nested folders, for the Files panel.
- **Dependencies:** the bundled SQLite is now 3.54.1 (`rusqlite` 0.42), and `rmcp` is 3.10. Databases are unchanged.

## [0.5.6-dev] - 2026-11-17

**Pre-release, on GitHub only: not for production use, and not published to crates.io or Homebrew.** `cargo deny` reports the RustSec advisory [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543): `chrono` is unmaintained, with no patched version. JoeDocs does not use `chrono` itself; it comes in only through `rmcp`, the MCP SDK. No production release is made while a RustSec advisory is active, so 0.5.6 follows when `rmcp` drops `chrono` ([modelcontextprotocol/rust-sdk#1469](https://github.com/modelcontextprotocol/rust-sdk/issues/1469); tracked in the project's JoeDocs as JD-64). To try this pre-release, take the binaries from its GitHub release, or build it from its tag.

Agent skills that keep work in step with you: plans take amendments after a build, so review fixes no longer need new plans, and a research workflow (beta) runs deep research through checkpoints you approve, resumable from any session. The Board marks plans waiting for you or being fixed. For developers, the Board showcase drive. The server, MCP tools, configuration and database are unchanged.

### Added

- **`just board-drive-showcase`** (developers): the Board staged for recording, on a store of its own (`.local/showcase`). `reset` creates it with three projects and four agents on two machines (`laptop-claude`, `laptop-opencode`, `mac-claude`, `mac-codex`), keeping the user `dev` with its password and authenticator from one reset to the next. `serve` serves it, and with no argument it plays one feature from idea to done across them: an idea, its plan, the build from STEP-01 to STEP-05 and the sign-off, beside another agent's plan and background edits. It prints the Board address and writes a log per agent. See the developer guide.
- **`SCRATCH_DIR` for `just scratch-server`** (developers): serves another seeded store directly under `.local/`, such as the showcase's.
- **Research workflow agent skills (beta).** Four new skills in `docs/skills/`: `joedocs-research-coordinator`, your one contact, which turns a request into a brief and a research plan and carries it to an approved report through seven checkpoints; `joedocs-research-scout` and `joedocs-research-writer`, which the coordinator dispatches (hidden from the `/` menu); and `joedocs-research-critic`, which critiques a report through one lens (`citations` checks every claim against its source) and also runs on its own from any session or agent. A research is one multi-file `research` document; the coordinator keeps its state, task ledger and log there, so any session on any computer can resume it. Beta: subject to a live trial; the workflow and document layout may change. See `docs/skills/README.md`.

### Changed

- **The Board's 🏗️ mark** also shows for an approved plan whose `implementation_status` is `waiting-for-user` (paused for you) or `fixing` (building an amendment's steps), as well as `in-progress` and `blocked`, and its label and tooltip name the state ("Being built, waiting for you, STEP-02").
- **Agent skills: plans with amendments.** `joedocs-planner` now writes a plan as a multi-file document: the plan, fixed once approved, and `builder/steps.md` and `builder/log.md`, which only `joedocs-builder` writes. After a build, the planner records the reviews you name (`reviews`, `implementation_status: in-review`) and puts the fixes or additions you agree into an **amendment** of the plan (`amendments/NN-<slug>`, steps `AMD01-01`, ...), approved on its own, which the builder builds on the same branch (`fixing`) without touching the plan's approval; your sign-off closes the plan with its amendments. `implementation_status` gains `waiting-for-user`, `in-review` and `fixing`, and `joedocs-code-review` reviews against a plan's approved amendments too. Plans written before keep working as before. See `docs/skills/README.md`.
- **`just scratch-server`** (developers): one run per store. Each run locks its store (`.local/<store>.lock`) until it stops, so a second run on the same store, such as `fresh` beside a running server, stops before it wipes or builds anything. A lock left by a process that has ended is taken over.
- **`just board-drive`** (developers): `DRIVE_PAUSE_MS=0` (`00` too) now waits for a keystroke before each step, instead of not pausing, so a demo can be narrated; it needs a terminal. Other values keep the timed pauses.
- **RustSec advisories and pre-releases** (developers): `just ci` and `just deny` no longer check advisories; the new `just advisories` does, in a CI workflow of its own (`advisories.yml`, on pull requests, `main` and daily) that does not block a merge. An active advisory still blocks a production release: the release workflow checks advisories before publishing to crates.io or Homebrew. A pre-release tag (`vX.Y.Z-<pre>`, such as `v0.5.6-dev`) makes a GitHub pre-release only, after the same approval, with any active advisories listed in its notes.

## [0.5.5] - 2026-11-14

A live Board in the web interface: the documents of several projects as cards in status columns, kept up to date as agents work, with a light for what needs you and a mark for plans being built. Three new configuration keys, and the agent skills mark what needs you. MCP tools and the database are unchanged.

### Added

- **The Board** (`/admin/board`, in the navigation under Overview). Every live document of the chosen projects as a card, in a column per status and a row per type, per project, or one row, filtered by project, type and status (closed statuses hidden by default), and sorted by last update, creation or document ID. The filters are in the address. A card shows its title, ID, type and revision, who changed it last and how long ago. It updates by itself as documents change, from any writer, a local `joedocs` command included: a card flashes when it changes and moves to its new column when its status changes, with Pause and Resume. A card whose `attention` front matter key holds text lights up and shows it; an approved plan being built (`implementation_status` `in-progress` or `blocked`) shows 🏗️ with its `current_step`. Each card has a menu (open, preview, history, copy its ID or link), and a preview opens after hovering it or focusing it for a moment; the Board's own menu copies a link to the Board with its filters. Read-only: nothing on it changes a document.
- **Configuration:** `documents.closed_statuses` (the statuses the Board hides unless asked; default `done`, `rejected`, `superseded`), `admin.board_refresh_ms` (500 to 10000, default 1000) and `admin.board_preview_ms` (0 to 10000, default 2000). See the configuration reference.
- **Configuration warnings.** An empty `documents.closed_statuses` (the default is used) or a name in it that is not a status (ignored) does not stop the server: `joedocs serve` logs a warning, `joedocs check` reports it and exits with 1, and `joedocs status` lists it. Over the admin API, the `check` text includes it and the `status` reply has a new `config_warnings` list.
- **Web interface routes** `GET /admin/board`, `GET /admin/board/preview/{id}` and `GET /admin/board/stream` (Server-Sent Events that say only that something changed), audited as `admin:documents.board`, `admin:documents.get` and `admin:documents.board_stream`. At most 32 Board streams are open at once.
- **Audit page:** a "Leave out Board" quick filter, for the rows the Board writes on each refresh.
- **`just board-drive`** (developers): a scripted run of agent writes against `just scratch-server`, the Board's demo.

### Changed

- **Agent skills mark what needs you.** The planner, builder, idea architect, code review and issue log set the `attention` front matter key when they need you (a plan waiting for approval, a builder stopped for review or blocked, a finished build waiting for your sign-off, an idea waiting for your decision, a review with Critical or Major findings, a critical issue) and remove it once you have answered. The builder accepts `attention` changes on an approved plan.
- **Web interface:** the light and dark toggle and the session menu sit at the right end of the top bar on every screen width.

## [0.5.4] - 2026-11-14

A tool for developers: `just scratch-server` runs a throwaway server from the working tree, with sample data, to try the web interface on other devices. Servers, their configuration, the MCP tools and the admin API are unchanged.

### Added

- **`just scratch-server`** (developers). Builds the working tree and serves a scratch store kept in `.local/scratch`, filled on its first run with sample documents (more than a page of them, in every type and status, with diagrams, revisions, a multi-file backlog and an archived one) and a user `dev` whose one-time password it prints. It prints the loopback address for this machine or a proxy of your own (`SCRATCH_ALLOWED_HOSTS`), and, through `tailscale serve`, an HTTPS address for phones, removed when it stops. `fresh` starts over. It never uses your `JOEDOCS_*` variables or touches a real store. See the developer guide.

## [0.5.3] - 2026-11-14

A `parked` status for work set aside to come back to later, clearer plan statuses in the agent skills, and a stated JavaScript requirement for the web interface. MCP tools, the admin API and the database are unchanged.

### Added

- **A `parked` status.** `documents.statuses` now ends with `parked`, for an idea, a draft plan or an issue set aside to do something more important first and come back to later. It is not a closed status, and the web interface shows it with its own badge. A server whose `config.toml` sets its own `statuses` keeps its list; add `"parked"` to it to use the status.

### Changed

- **Plan statuses in the agent skills.** The skills and `docs/skills/joedocs-AGENTS.md` now say that an `approved` plan is approved and being built, not closed, and that a plan becomes `done` only when you sign it off as implemented: the planner records `signed_off_by`, and a finished build (`implementation_status: completed`) no longer reads as closing it. The planner can park a draft plan and the issue log can park an issue, on your decision.
- **The web interface requires JavaScript.** It is now stated that the admin web interface needs a browser with JavaScript turned on. Nothing stops working in this release, but later features may not work without it, and pages without scripts are no longer supported.

## [0.5.2] - 2026-11-13

A more modern web interface: filters that apply as you change them, tables that sort by their headers, a document ID in the search bar that opens the document, archiving from a document's page, pages that fit a phone, and an icon. The first sign-in asks for the password before the authenticator code. MCP clients, keys, tools, the admin API and the configuration are unchanged.

### Added

- **Agent instructions for a project** (`docs/skills/joedocs-AGENTS.md`): a file to copy into a new repository and import from its `CLAUDE.md` or `AGENTS.md`. It tells agents which JoeDocs project to use (the `JoeDocs project:` line, or else the repository's root directory name), to keep ideas, plans, reviews, issues, research, specs and notes in JoeDocs rather than in the repository, which skill handles which request, and how to use the JoeDocs tools safely.
- **Web interface: an icon.** Browser tabs, bookmarks and phone home screens show a JoeDocs icon.
- **Web interface: archive a document from its page.** A document's Actions menu offers Archive document, which asks for a reason and then shows the document on the Archive page, where it can be restored.
- **Web interface: open a document by its ID.** Type `JD-33` (any case) into the search bar and press Enter to open that document. On the Search page it is listed first as you type, and an archived document's ID says it is in the Archive.

### Changed

- **First sign-in asks for the password before the code.** The web setup page and `joedocs auth login` now ask you to choose your password first, then show the QR code and ask for the authenticator code, so the 30-second code is typed last and does not expire while you type the password twice. Only the order of the questions changed.
- **Web interface: Documents sort by their column headers.** Click ID, Title, Type, Status, Revision or Updated to sort ascending, again for descending, and a third time for the default order (most recently updated first). The order holds across pages and filters, replacing the Order menu; links with the old `sort` values still work.
- **Web interface: other tables sort by their headers too.** Projects, API keys, Users, your devices, Archive and the Overview's projects sort in the browser by any column: ascending, descending, then the original order.
- **Web interface: fits a phone.** On a narrow screen the navigation folds behind a Menu button, form fields use text large enough that phones do not zoom in, and menus stay on screen.
- **Web interface: filters apply as they change.** On Documents and Archive, picking a project, type or status reloads the list at once, and on Audit typing in a filter applies it after a short pause; there is no Show or Filter button to press. The address follows the filters, so a view can be shared or reloaded. Without JavaScript the button is still there.

## [0.5.1] - 2026-11-12

User accounts: administrators sign in to the web interface and the admin command line with a name, a password and a TOTP code, instead of an admin token. Admin tokens are deprecated. MCP clients, keys and tools are unchanged.

### Added

- **Users.** `joedocs user create`, `list`, `disable`, `enable`, `unlock`, `reset-password`, `reset-totp` and `remove` on the server. All but `remove` also run remotely for a signed-in user. `create` and the resets print a one-time password, valid for 72 hours, alone on the last line. Every user is an admin in 0.5.1.
- **TOTP required, set up at the first sign-in.** A new user, or one whose authenticator was reset, signs in with the one-time password, adds the shown secret (a QR code in the terminal and on the web page) to an authenticator, confirms it with a code, and chooses their own password. No session or device is given before that, and nothing turns TOTP off.
- **`joedocs auth login`** (`--user NAME`, or the new `client.user`). The first time on a machine it asks for the password (without echo) and a code, and stores a device credential in `$XDG_STATE_HOME/joedocs/devices.toml` (`0600`). After that a session needs only a code; `--code CODE` renews without a terminal. Also `auth logout [--forget-device]`, `auth status`, `auth password` and `auth devices [revoke NAME]`.
- **Web interface:** a user sign-in form (name, password and code), the TOTP setup page with a QR code drawn on the server, an Account page (change your password, revoke your devices) and a Users page.
- **Admin API routes:** `POST /admin/v1/auth/login` and `auth/setup`, `GET /admin/v1/me`, `POST me/password`, `GET me/devices`, `POST me/devices/{name}/revoke`, `GET`/`POST /admin/v1/users` and `POST users/{name}/disable|enable|unlock|reset-password|reset-totp`. `POST /admin/v1/session` also renews a session with a device credential (`Authorization: Bearer jdd_...`). New error codes: `429 busy`, `403 user_required`, `401 device_invalid`.
- **Configuration keys:** `admin.device_days` (default 30: a device not used that long signs in with the password again), `admin.token_login` (default `true`; `false` refuses every admin-token request) and `client.user`, with the global flag `--user`.
- **Passwords** are hashed with Argon2id at OWASP's minimum parameters (19 MiB, 2 iterations, 1 lane), stored as PHC strings and rehashed when the parameters rise. A new password is 12 to 256 characters (counted after NFC normalisation), not the user's name or a common password. Hashing never runs while the store is locked, at most two at once, so sign-in attempts cannot slow MCP requests; beyond that a sign-in is refused `429 busy`.
- **Lockout per name.** Five failed sign-ins lock that name, real or not, for 15 minutes; a count is forgotten 15 minutes after the name's last failure, the same way for every name. The lock stops new sign-ins only: open sessions, device renewals and MCP keys keep working. Every refusal is the same `401`, so a reply never says whether a name exists. A typed name is never stored: real users' counts are kept by user ID, and other names are counted in memory only, under a keyed hash (at most 100,000, so a restart or a sustained flood can lift an unknown name's lock early). A device's renewals keep their own five-code lock, which ordinary use does not lift. Audit rows of a user's calls name the user (`user_id`, `user_name`, and `"user"` in `audit --json`), and a refused sign-in records the name only when it is an existing user's.

### Deprecated

- **Admin tokens:** `joedocs admin-token`, `joedocs login` and `logout` with `JOEDOCS_ADMIN_TOKEN`, and admin-token sign-in on the web page. They keep working in 0.5.1. `login` and `admin-token` print a warning on standard error (standard output is unchanged), and admin API replies to admin-token requests carry `Deprecation: @1794441600` and a `Link` with `rel="deprecation"` (RFC 9745). Removal comes in a later release. Admin tokens can no longer reach the new user routes (`403 user_required`).

### Changed

- The database is version 8 (migrations `0007_users` and `0008_sign_in_lock`): users, devices, user sessions and the sign-in lock by user ID, plus nullable `user_id` and `user_name` columns on the audit log. Existing admin tokens, sessions, keys and grants keep working. Going back to 0.5.0 needs the backup taken before upgrading.
- Exit code `77` also covers a needed TOTP setup without a terminal and an admin token on a user-only route; `69` also covers a server too busy checking sign-ins (`429 busy`).
- `auth logout --forget-device` forgets this device only once the server has revoked it (or says it is no longer valid). It renews an expired session with a code first; without a terminal, or when the server refuses or fails, it exits non-zero and keeps the device. `auth status`, `auth password` and `auth devices revoke` exit `70` when the server's reply is malformed.

### Fixed

- The release workflow no longer cancels the other binary builds when one fails, and retries the `musl-tools` install on a transient network failure (issue JD-35).

## [0.5.0] - 2026-11-11

An admin web interface: the server's administrators can browse, search and read documents, and do what the admin commands do, in a browser.

### Added

- The admin web interface under `/admin/`, served by `joedocs serve` when `admin.enabled` and the new `admin.web_ui` are on: an Overview of the server; the document library; a document view that renders Obsidian-style Markdown on the server (callouts, wiki links, tags, highlights, task lists, footnotes, an "On this page" list, Mermaid diagrams drawn by the bundled Pele, PlantUML diagrams from a configured server) with its properties, files, revisions, History, diffs and `.md` and `.tgz` downloads; Search with every filter of `joedocs search`, reloading as you type; Projects; API keys, with a new or rotated token shown once; the Audit log with its filters and quick filters; the Archive; Maintenance (check, reindex, backup download); and `document convert`, `move-file` and `restore-file`. Every change asks for confirmation and is written with the admin token's name and client `joedocs-web`; document content stays read-only in the browser.
- Signing in with an admin token and a TOTP code opens a web-only session (`jdw_...`) in an `HttpOnly`, `SameSite=Strict` cookie, `__Host-` and `Secure` over HTTPS; plain HTTP is accepted only on `localhost`. Forms need the session's CSRF token and the same origin, pages carry a strict Content-Security-Policy, and every page and form request writes one audit row.
- The keys `admin.web_ui` (default `false`) and `admin.web_plantuml_url` (default empty; a PlantUML server the admin's browser fetches diagrams from, which then receives their text).
- `joedocs serve` prints `JoeDocs web interface: http://<bind>/admin/` when it is on; `joedocs status` and `joedocs agents` say whether it is on; the `status` JSON gains `web_ui_enabled`.

### Changed

- The database is version 6 (migration `0006_web_sessions`): admin sessions have a kind, `api` or `web`, and neither is accepted in place of the other. Existing `joedocs login` sessions keep working. Going back to 0.4.3 needs the backup taken before upgrading.

## [0.4.3] - 2026-11-10

Prebuilt, checksummed and attested binaries on GitHub Releases, plain logs off a terminal, clearer `get -f` errors, and the unused example secret removed.

### Added

- Prebuilt binaries on each GitHub release: Linux x86_64 and aarch64 (static, musl) and macOS Apple silicon, as `joedocs-X.Y.Z-<target>.tar.gz`, with `SHA256SUMS` and a build-provenance attestation for each (`gh attestation verify`). The release workflow builds and checks them before the crates.io publish, so a failed build stops the release.

### Changed

- Logs are plain (no ANSI colour codes) when stderr is not a terminal, such as the journal or `brew services` logs, or when `NO_COLOR` is set.
- `joedocs get --help` describes `-f`/`--file` as the output file and points to `-P`/`--part` for a file of a multi-file document (issue JD-27).

### Fixed

- `joedocs get -f PATH` and `get --archive OUT.tgz`, locally and remotely, name the path they could not write: `cannot write missing/out.md: No such file or directory`, where they said `cannot write output`. The exit code is still `74` (issue JD-27).

### Removed

- `JOEDOCS_API_TOKEN`, the template's example secret, which JoeDocs never used; `config show` no longer lists it.

## [0.4.2] - 2026-11-10

Admin commands to view and find documents and read the audit log, locally and through JSON admin API routes that the 0.5.0 admin web interface will build on.

### Added

- Short options for the frequent flags, with one meaning each: `-p` project, `-t` type, `-s` status, `-d` document, `-k` key, `-F` filter, `-n` limit, `-P` part, `-j` JSON.

- **`joedocs list -p PROJECT`** lists a project's live documents as a table (`ID`, `TYPE`, `STATUS`, `REV`, `FILES`, `UPDATED`, `TITLE`), filtered with `-t/--type` and `-s/--status`, ordered with `--sort` (`updated-desc`, `updated-asc`, `created-desc`, `created-asc`, `title`), and paged with `--start` and `-n/--limit` (a last line says how to get the next page). `-j/--json` prints the `list_documents` result instead. It also runs remotely, through the new route `GET /admin/v1/documents`, which returns that JSON.
- **`joedocs search [QUERY...]`** finds documents and their files by text and front matter in every project, or one (`-p`): `-t/--type`, `-s/--status`, `-F/--filter KEY=VALUE` (repeatable), `--filters JSON` (the operators of `search_documents`) and `-d/--document ID`. Words that start with `-` (exclusions) follow `--`, after the options: `joedocs search -p joedocs -- cache -redis`. It prints each hit with its snippet, pages with `--start` and `-n/--limit`, and `-j/--json` prints the `search_documents` result. Remotely it uses the new route `POST /admin/v1/search`.
- **`joedocs history ID`** lists a document's revisions (`REV`, `TIME`, `ACTION`, `AUTHOR`, `CLIENT`, `SUMMARY`), newest first and paged, or with `-P/--part FILE` one file's; **`joedocs diff ID --from N [--to M]`** prints the unified diff between two revisions, with `--context` and `-P/--part FILE`. Both take `-j/--json` (the `get_document_history` and `diff_document` results) and run remotely through `GET /admin/v1/documents/{id}/history` and `.../diff`.
- **`joedocs audit`** reads the audit log, newest first (`TIME`, `KEY`, `CLIENT`, `TOOL`, `DOCUMENT`, `OUTCOME`), filtered by `--since` and `--until` (UTC dates or times), `-k/--key`, `--tool` (a trailing `*` matches a prefix, e.g. `admin:*`), `-d/--document` and `--outcome`, paged, with `-j/--json`. Remotely it uses the new route `GET /admin/v1/audit`.
- **`joedocs key ungrant NAME PROJECT...`** removes a key's grants on those projects, all or nothing; the key's next request no longer reaches them. Remotely it uses the new route `POST /admin/v1/keys/{name}/ungrant`.
- **`joedocs archive list -t/--type TYPE`** lists only archived documents of that type; `-p` is now short for `--project`. Remotely, `GET /admin/v1/archive` takes `type`.
- `joedocs get -P` is short for `--part`.
- Tables of the new commands print control characters in stored text as escapes (`\n`, `\u{1b}`), so text written through MCP cannot change the terminal.
- A command whose admin API route the server does not have says the server may run an older JoeDocs and should be upgraded.

### Changed

- **The `joedocs-code-review` skill re-reviews in place.** A re-review of the same change (the same pull request, or a branch built on the reviewed head) updates the earlier review document as a new round instead of publishing another document. Each earlier finding keeps its text and gains a disposition (`resolved`, `still-open`, ...); new findings are numbered `R2-MED-01`; a `Re-review R2` section records the round; the verdict, open counts and status follow the latest round (`review_round` counts them). A different change, or a request for one, still gets a new review that supersedes the earlier one.

### Fixed

- `joedocs get --part ""` in client mode reports the missing file, as it does on the server, instead of printing the whole document. More generally, the admin API no longer drops an option given as an empty value, so remote runs refuse or match it as local runs do.

## [0.4.1] - 2026-11-10

An issue log for agents, release plans that pick up their issues, and a search fix.

### Fixed

- `search_documents` hits on a multi-file document report its real `files` count, as `get_document` and `list_documents` do; they said `0` (issue JD-21).

### Added

- **The `joedocs-issue-log` skill** (`docs/skills/joedocs-issue-log`) files bugs, regressions and incidents as `issues` documents. Required front matter: `status`, `kind`, `severity`, `repository`, `found_in` and `reported_by`; optional keys include `target_version`, `fixed_in` and `resolution`. It uses the server's statuses (`draft` and `review` are open, `done` is fixed, `rejected` is not fixed, `superseded` is a duplicate), appends dated investigation notes, closes the issues a release fixed, and lists what is open.
- **`joedocs-planner` plans from issues.** A plan for a version (`target_version`) includes the open issues targeted at it, then lists the open issues with no version and asks which to include, setting `target_version` only on those you pick. Plans record their issues in `source_issues`, and unplanned queries cover issues.

### Changed

- The backlog moved from `docs/backlog.md` into JoeDocs, as a multi-file `notes` document with one file per item; the README has a Roadmap section with the planned and future headlines.

## [0.4.0] - 2026-11-09

Multi-file documents: a document can be a folder of Markdown files under one ID and one revision number, such as a roadmap with a backlog of items, each file with its own front matter and searchable on its own. And `joedocs login` sets up the server for you.

### Added

- **Multi-file documents.** `new_document` with `multifile: true` makes the document a folder, `<project>/<type>/<Title>/<Title>.md` (an Obsidian folder note, so `[[Title]]` still links to it). Its other files, such as `<Title>/backlog/item-1.md`, have their own front matter (`document`, `revision` and `updated` first, then any keys of yours, `status` included). Every change to any file raises the document's revision; each file records the revision at which it last changed, and a change conflicts only when that file changed after the revision you read. Renaming, moving, archiving and restoring the document act on the whole folder. A generated `<Title>/INDEX.md` lists the files.
- **MCP tools:** `new_document_file`, `list_document_files`, `write_document_files` (several files in one revision, all or nothing) and `archive_document_file`, for nineteen in all. `get_document`, `update_document`, `edit_document`, `append_to_document`, `change_document_front_matter`, `get_document_history` and `diff_document` take `file`, and `rename_document` takes `file` and `new_file`. `search_documents` finds a document's files on their own (hits carry `file`; filters test the matched file's front matter) and takes `document_id` to search one document. Documents carry `multifile` and `files` (a count).
- **`joedocs document convert`, `move-file` and `restore-file`**, administrator commands (never MCP tools) that make a single-file document multi-file, move a file to another multi-file document in one commit, and bring back one file as it was at an earlier revision. They also run remotely, through `POST /admin/v1/documents/{id}/convert`, `files/move` and `files/restore`.
- **`joedocs get --part FILE`** prints one file of a multi-file document, and **`--archive OUT.tgz`** writes all of them to a gzip tar; `get` on a multi-file document lists its other files after the main file. Both work remotely too.
- **`joedocs login` asks for the server.** At a terminal with no `client.server` and no `--server`, it asks for the URL, checks it (`https`, or `http` to this machine, and `/health` answering `ok` without a redirect), asks again up to three times, and saves `client.server` in the config file in use, or `~/.config/joedocs/config.toml`, keeping that file's comments.
- `documents.max_files` (default 500; `JOEDOCS__DOCUMENTS__MAX_FILES`): the most files a multi-file document may hold besides its main file.
- History commits of multi-file documents name each file they change in `JoeDocs-File` trailers (`JoeDocs-File-From` for a rename; `JoeDocs-Target-Document`, `-Target-Revision` and `-Target-File` for a move between documents), and `reindex` rebuilds every file from them. New actions: `create_file`, `write_files`, `archive_file`, `convert`, `move_file` and `restore_file`.

### Changed

- A missing admin token now says to *export* `JOEDOCS_ADMIN_TOKEN`, and so does `joedocs admin-token create`: a shell variable that is set but not exported is not seen by `joedocs`.
- `rename_document` takes `title`, or `file` and `new_file`; `title` is no longer required on its own. Calls that worked before work the same.
- `conflict` errors for a file of a multi-file document also give `file` and `file_revision`.

### Fixed

- A case-only rename (of a document, or of a file of a multi-file document) on a case-sensitive file system no longer replaces another file whose name differs only in case.

### Security

- `rmcp` 3.9.0 (RUSTSEC-2026-0462). JoeDocs uses only rmcp's server, which the advisory does not affect; the update clears it for builds from source.

### Upgrading

- Database migration 5 adds multi-file documents: **JoeDocs 0.3.x cannot open the database afterwards**. Take a backup first with `joedocs backup FILE.tgz` (see [upgrading.md](docs/upgrading.md)).
- The index layout changes, so the first `serve` rebuilds the index from the history once; existing documents are unchanged.

## [0.3.0] - 2026-11-08

Run the admin commands from another machine, protected by an admin token and a TOTP code, and new commands to read a document, see where and how the server runs, brief a maintenance agent, and back up and restore.

### Added

- **Remote administration.** With `[admin] enabled = true` (off by default), `joedocs serve` also serves an admin API under `/admin/v1/`. On another machine, set `client.server` (or pass `--server URL`) and `JOEDOCS_ADMIN_TOKEN`, run `joedocs login` with a 6-digit code from Google Authenticator or another TOTP app, and `project`, `key`, `archive`, `check`, `reindex`, `status`, `get` and `backup` run on the server with the same output and exit codes. Sessions last `admin.session_hours` (8 by default; `JOEDOCS__ADMIN__SESSION_HOURS`). When one expires, a command at a terminal asks for a new code and runs once more; scripts get exit `77`. Five wrong codes lock a token for 15 minutes. Every admin call is audited. `joedocs logout` ends the session. Admin operations are still never MCP tools, and document API keys cannot use the admin API.
- **`joedocs admin-token create|list|revoke`**, on the server only: admin tokens (`jda_...`) with their TOTP secret, shown once as base32 and as an `otpauth://` URI.
- **`joedocs get DOCUMENT_ID`** prints a document, or only its body (`--content-only`) or front matter (`--front-matter-only`), at any revision (`--version N`), to standard output or a file (`-f`).
- **`joedocs status`** shows where the service runs (bind address, `/health`, the systemd unit and its PID, whether the admin API is on), the sizes of the vault, state directory, database and history, and the state of the store.
- **`joedocs agents`** prints an AGENTS.md-style guide for AI agents that maintain the server, filled in with this installation's paths and never with a secret.
- **`joedocs backup FILE.tgz`** writes a consistent backup (database, history and vault) while the server runs, and **`joedocs backup --restore`** restores one into empty directories, refusing damaged archives and unsafe entries.
- **[docs/upgrading.md](docs/upgrading.md)**: backing up, upgrading each kind of install, checking, going back, and notes for each version. Commands that read the store run with the systemd unit's own `User=` and `Environment=`, so they see the same store as the service.
- Exit code `77` (admin credentials refused); `69` now also means the `client.server` cannot be reached.
- The secret scan recognises admin and session tokens (`jda_...`, `jds_...`).

### Security

- **The state directory is private.** `init` creates it `0700`, with the database and its `-wal` and `-shm` files `0600`, because it now holds admin TOTP secrets. Every start tightens an older install's state directory and database and logs each change; backups are staged in a private directory and written `0600`.
- **The admin client** never follows a redirect (a `3xx` exits `70` and names the target), gives up after 60 seconds without data from the server (exit `69`), refuses a reply that is not what the admin API sends (exit `70`, before printing anything or replacing a file), and never logs a `--code`.
- **The admin API** reads request bodies up to 64 KiB (`413` `payload_too_large` beyond), and audits every request, including refused, oversized and unknown ones.
- `get -f` writes through a randomly named temporary file created exclusively, so a file or link planted there is never followed, and keeps the destination's mode (a new file is `0600`).

### Upgrading

- Database migration 4 adds admin tokens and sessions: **JoeDocs 0.2.x cannot open the database afterwards**. Take a backup first; 0.2.x has no `backup` command, so stop the service and `tar` the vault and state directory, as [upgrading.md](docs/upgrading.md) describes.
- On its first start, 0.3.0 makes the state directory private and logs it; run admin commands as the account that owns it. Nothing else changes until you turn the admin API on.
- A remote backup no longer pauses the server while it compresses, and a restore that cannot open the restored store leaves its targets empty again, so it can be retried.

## [0.2.0] - 2026-11-07

Each project folder gets a generated `INDEX.md`, and releases are published from a signed tag by a GitHub Actions workflow.

### Added

- **`INDEX.md` in each project folder** (`<storage.home>/<project>/INDEX.md`): a table of the project's live documents sorted by ID, with each title linked to its file and its type, status and updated date, so a document can be found and opened by ID in Obsidian or any Markdown viewer. JoeDocs rewrites it after every change, never commits it to the history, and `check` treats the path as reserved. Turn it off with `documents.index_file = false` (`JOEDOCS__DOCUMENTS__INDEX_FILE`). After upgrading, `serve` writes the files when it starts (as does `joedocs reindex`); until then `check` reports them as missing.

## [0.1.2] - 2026-11-07

Three MCP tools stop writing empty revisions, and the deployment guide shows how to keep API keys out of client config files.

### Changed

- **No empty revisions.** `edit_document`, `update_document` and `change_document_front_matter` now refuse a call that would leave the document unchanged, with `invalid_argument` (field `edits`, `content` or `front_matter`), instead of writing a revision and a git commit that change nothing. This matches how `rename_document` and `move_document` refuse the current title or type. A stale `expected_revision` is still reported as `conflict` first. The skills in `docs/skills` say to treat this refusal as already done.
- The deployment guide shows how to connect OpenCode and Codex with the API key read from an environment variable (`JOEDOCS_API_KEY`), how to fill it from a password manager such as `pass`, and warns against keys in project-level client config.
- The `joedocs-planner` skill can rename a draft plan with `rename_document` when the user asks, then updates the plan's heading and change log to match.

## [0.1.1] - 2026-11-07

A documentation release: no change to the command line, the configuration, the MCP tools or what is stored.

### Added

- **Deployment guide** (`docs/deployment.md`): installing with Homebrew or Cargo, configuring a server, running it as a systemd user or system service on Linux or under `brew services` on macOS, reaching it over Tailscale or a TLS proxy, connecting Claude Code, upgrades, backups and troubleshooting.
- **Reference** (`docs/reference.md`): every command and exit code, every MCP tool with its parameters, error codes, the search syntax and filters, front matter rules and history trailers.
- **Agent skills** (`docs/skills`): four Claude Code skills that keep their documents in JoeDocs and make a delivery workflow: `joedocs-idea-architect` (pressure-tests ideas), `joedocs-planner` (traceable delivery plans), `joedocs-builder` (executes an approved plan step by step, with evidence in the plan's work log) and `joedocs-code-review` (evidence-backed reviews against the plan), plus the conventions they share and a list of skills to add.
- Homebrew installation: `brew install joelee/oss/joedocs`, with a `brew services` service.

### Changed

- The README now explains what JoeDocs is for, its features and use cases, and how to install it with Homebrew or Cargo, with a banner and diagrams of how the server and the skills fit together.

## [0.1.0] - 2026-11-05

First release: a central MCP server for multi-project documentation, stored as Markdown with YAML front matter, with git history and a SQLite index.

### Added

- **Documents.** Markdown files with server-managed YAML front matter, one folder per project and type, named after their titles, with stable IDs such as `JD-42`. Server keys (`id`, `title`, `type`, `revision`, `created*`, `updated*`, `client`) are set by JoeDocs; `status`, `tags` and `aliases` are validated; other keys are free.
- **History.** One git commit per revision, in a git directory outside the vault, authored by the API key's name, with `JoeDocs-*` trailers. Every revision can be read, compared and restored.
- **Index and search.** A SQLite index of projects, API keys, documents and revisions, with SQLite FTS5 full-text search and front matter filters. `joedocs reindex` rebuilds it from the history, and `joedocs serve` does so on start when it is behind.
- **Integrity guard.** A document whose file was changed outside JoeDocs is never overwritten; reads fall back to the committed revision, and `joedocs check` reports the drift.
- **MCP server.** `joedocs serve` speaks MCP Streamable HTTP on `/mcp`, with bearer API keys scoped per project (`read` or `write`), `Host` and `Origin` checks, `GET /health`, and an audit log of every change and refused change.
- **MCP tools.** Reading: `list_projects`, `list_documents`, `search_documents` (words, `"phrases"`, `-exclude`, `prefix*`, `OR`, and filters such as `{"tags": {"contains": "security"}}`, in one project or all), `get_document`, `get_document_history`, `diff_document`. Writing: `new_document`, `update_document` (with `expected_revision`), `edit_document` (exact replacements), `append_to_document`, `rename_document` (old title kept in `aliases`), `move_document`, `change_document_front_matter`, `restore_document_version`, `archive_document`. Tools have JSON schemas and return structured errors.
- **Admin commands.** `init`, `project add|list`, `key create|list|grant|rotate|revoke` (tokens are shown once and stored hashed), `reindex`, `archive list|restore`, `check`, `config show|paths`, and `systemd install|remove` (a user unit, or a sandboxed system unit, that runs `serve` with the configuration in effect).
- **Configuration.** Layered: flags, `JOEDOCS__SECTION__KEY` environment overrides, a TOML file (`~/.config/joedocs/config.toml` and others), and defaults. Sections `[log]`, `[server]`, `[storage]` and `[documents]`; see `config.example.toml`.
- **Exit codes.** `1` when `check` finds problems, `65` invalid request, `69` cannot listen or run systemd, `70` store fault, `74` output error, `78` configuration error.
- **Packaging.** A `Dockerfile` and `compose.yaml` for a local server, and GitHub Actions CI on Linux and macOS.

[Unreleased]: https://github.com/joelee/joedocs-mcp/compare/v0.7.10...HEAD
[0.7.10]: https://github.com/joelee/joedocs-mcp/compare/v0.7.9...v0.7.10
[0.7.9]: https://github.com/joelee/joedocs-mcp/compare/v0.7.8...v0.7.9
[0.7.8]: https://github.com/joelee/joedocs-mcp/compare/v0.7.7...v0.7.8
[0.7.7]: https://github.com/joelee/joedocs-mcp/compare/v0.7.6...v0.7.7
[0.7.6]: https://github.com/joelee/joedocs-mcp/compare/v0.7.5...v0.7.6
[0.7.5]: https://github.com/joelee/joedocs-mcp/compare/v0.7.4...v0.7.5
[0.7.4]: https://github.com/joelee/joedocs-mcp/compare/v0.7.3...v0.7.4
[0.7.3]: https://github.com/joelee/joedocs-mcp/compare/v0.7.2...v0.7.3
[0.7.2]: https://github.com/joelee/joedocs-mcp/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/joelee/joedocs-mcp/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/joelee/joedocs-mcp/compare/v0.6.9...v0.7.0
[0.6.9]: https://github.com/joelee/joedocs-mcp/compare/v0.6.8...v0.6.9
[0.6.8]: https://github.com/joelee/joedocs-mcp/compare/v0.6.7...v0.6.8
[0.6.7]: https://github.com/joelee/joedocs-mcp/compare/v0.6.6...v0.6.7
[0.6.6]: https://github.com/joelee/joedocs-mcp/compare/v0.6.5...v0.6.6
[0.6.5]: https://github.com/joelee/joedocs-mcp/compare/v0.6.4...v0.6.5
[0.6.4]: https://github.com/joelee/joedocs-mcp/compare/v0.6.3...v0.6.4
[0.6.3]: https://github.com/joelee/joedocs-mcp/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/joelee/joedocs-mcp/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/joelee/joedocs-mcp/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/joelee/joedocs-mcp/compare/v0.5.7...v0.6.0
[0.5.7]: https://github.com/joelee/joedocs-mcp/compare/v0.5.6...v0.5.7
[0.5.6]: https://github.com/joelee/joedocs-mcp/compare/v0.5.5...v0.5.6
[0.5.6-rc.3]: https://github.com/joelee/joedocs-mcp/compare/v0.5.6-rc.2...v0.5.6-rc.3
[0.5.6-rc.2]: https://github.com/joelee/joedocs-mcp/compare/v0.5.6-rc.1...v0.5.6-rc.2
[0.5.6-rc.1]: https://github.com/joelee/joedocs-mcp/compare/v0.5.6-dev...v0.5.6-rc.1
[0.5.6-dev]: https://github.com/joelee/joedocs-mcp/compare/v0.5.5...v0.5.6-dev
[0.5.5]: https://github.com/joelee/joedocs-mcp/compare/v0.5.4...v0.5.5
[0.5.4]: https://github.com/joelee/joedocs-mcp/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/joelee/joedocs-mcp/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/joelee/joedocs-mcp/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/joelee/joedocs-mcp/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/joelee/joedocs-mcp/compare/v0.4.3...v0.5.0
[0.4.3]: https://github.com/joelee/joedocs-mcp/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/joelee/joedocs-mcp/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/joelee/joedocs-mcp/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/joelee/joedocs-mcp/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/joelee/joedocs-mcp/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/joelee/joedocs-mcp/compare/v0.1.2...v0.2.0
[0.1.2]: https://github.com/joelee/joedocs-mcp/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/joelee/joedocs-mcp/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/joelee/joedocs-mcp/releases/tag/v0.1.0
