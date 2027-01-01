# Documents

Each document is a folder, `<storage.home>/<project>/<type>/<Title>/`, holding its main file `<Title>.md` and any other files (see [Multi-file documents](#multi-file-documents)). A document from before 0.7.0 may still be a single file, `<storage.home>/<project>/<type>/<Title>.md`, until it is converted. Characters that Obsidian rejects in file names are left out of the file name, and a clash in one folder gets ` (JD-42)` appended.

JoeDocs never writes over something in the vault that the index does not know: a file, a directory or a symlink (dangling or not; symlinks are never followed). A document whose new name is taken that way gets ` (JD-42)` appended; a file write, rename, move or restore onto it is refused with `already_exists` and changes nothing. A rename that changes only the case of a name (`Notes` to `notes`) renames in place only when both spellings are the same file, as on a case-insensitive file system (macOS); on a case-sensitive one (Linux), another file at the new spelling counts as taken.

### Project files

Each project's folder can also hold files of its own: `<project>/AGENTS.md`, instructions for agents working on the project, and `<project>/ABOUT.md`, about the project (0.6.2), and `<project>/.joedocs.toml`, the project's [key file](#key-files) (0.7.0). `AGENTS.md` and `ABOUT.md` are not documents: no ID, no type, no front matter added (the content is stored exactly as written), not searchable and not listed with documents. Agents read them with `get_project` and change them with `update_project`, and from 0.7.3 signed-in users write them on the web interface's project page (Edit AGENTS.md, Edit ABOUT.md); nothing deletes them.

- A project has one revision for its files, 0 before either exists; every change to either file raises it by one, as a change to any file of a multi-file document raises that document's revision. A write passes the revision it read as `expected_revision`, and a stale one is refused with `conflict`.
- The revision is read from the history, not stored in the database, so a project file needs no migration: `reindex` leaves the files and their history as they are, and a backup carries them.
- A file changed, added or removed by hand stops the next write to it with `integrity`, and `joedocs check` reports it under "Project files".
- `.joedocs.toml` shares the project revision, but only an administrator writes it (`front-matter put --project`, `project set`, the project's page), never MCP; `get_project` does not return it, and `list_front_matter_keys` shows what it allows.

#### Project fields

From 0.7.0 a project has three fields for agents, which `get_project` returns and only an administrator sets (`project set`, the admin API's `projects/{name}/fields`, or **Edit project fields** on the project's page):

| Field | Kept in | Rules |
| --- | --- | --- |
| `git_origin` | `[project]` of `<project>/.joedocs.toml`, in the history | Where the project's code lives: `https://host/path`, `ssh://host/path` or `git@host:path`. No space or control character, no user information (a name, password or token) in an `https` URL, no password in an `ssh` one, and no query or fragment (`?` or `#`) in any form, since either could carry a token. A refusal never repeats the URL. |
| `agent_profile` | `[project]` of `<project>/.joedocs.toml`, in the history | One line, not empty, at most 500 characters, on the agent to use for the project. |
| `owner` | the database (`projects.owner_id`, migration 13) | A user's name. |

`get_project` with `version` shows `git_origin` and `agent_profile` as they were at that revision, and `owner` as it is now.

### Multi-file documents

Every document created from 0.7.0 is multi-file (before, only one created with `multifile: true`): a folder, `<project>/<type>/<Title>/`, holding its main file `<Title>/<Title>.md` (an Obsidian folder note, so `[[Title]]` still links to it) and any other files, such as `<Title>/backlog/item-1.md`, under the same ID. A folder named `INDEX` in any case gets ` (JD-42)` appended, since `INDEX.md` is the folder's file list.

- The main file holds the document's front matter. Every other file has its own: `document` (the ID), `revision` and `updated` first, then, from 0.7.4 (JD-152), the main file's provenance keys: `created`, `created_by`, `created_by_key`, `updated_by`, `updated_by_key` and `client`, all written by JoeDocs, then any keys of yours. `created` and `created_by` are when and by whom the file was created, `updated_by` and `client` who wrote its latest change; the key IDs are there when an API key made the write, as on the main file (a web user's write has none). A file written before 0.7.4 gains them at its next change, its creation taken from the index, without `created_by_key`, which was not recorded. A file's `created_by_key` is always the ID the server recorded when it created the file with an API key (`document_files.created_by_key`, migration 18), or none. In 0.7.3 a client could write `created_by_key` in a file itself; such a value is never taken for the server's: it stays in the file's text until the file's next change, which removes it, and until then `search_documents` filters still match it, so treat a pre-0.7.4 file's own `created_by_key` as unverified. `joedocs check` lists those files as notes, not problems. `search_documents` filters on these keys find files (`{"created_by": "laptop"}`). Clients cannot set or remove them (`invalid_argument`, "owned by the server"), and the key list reserves them in files. In those files every other key is custom, `status` included (it is not checked against `documents.statuses`); `tags` and `aliases` must still be lists of strings.
- A file is named by its path inside the folder, with or without `.md`: up to 4 directories deep, each part following the title rules (none of `` * " \ < > : | ? # ^ [ ] `` or control characters, not starting with `.`, not ending with a space or `.`, at most 100 bytes). `INDEX` (in any case) and the main file's own name at the top level are reserved, and two files whose paths differ only in case cannot both exist. From 0.7.2 a file or folder whose name starts with `~` is JoeDocs' own (a document's comments are in `~comments/`): every tool that takes `file` or `new_file`, reads included, refuses such a path with `invalid_argument` (on `file`, `new_file`, or `files` for `write_document_files`), as do `document move-file` and `restore-file` for the name the file would get; an existing one may still be moved out with `move-file`. A document title starting with `~` (after trimming) is refused too, on `title`, by `new_document` and `rename_document`. Nor can two folders: a file cannot go into `Backlog/` while the document has a file in `backlog/`, and a rename cannot change only the case of a file's folder (`backlog/item-1` to `Backlog/item-1`), since a case-insensitive file system (macOS) holds both spellings as one folder. Such a change is refused with `invalid_argument` naming both spellings, and changes nothing. A document holds at most `documents.max_files` files besides its main file (500 by default); a restore that would bring back more is refused with `invalid_argument` and changes nothing.
- Every change to any file raises the document's one revision number and is one history commit. Each file's `revision` is the document revision at which it last changed; changing another file leaves the main file as it is.
- Renaming or moving the document moves the whole folder in one commit; the other files keep their paths inside it and their content. A folder name equal, ignoring case, to one of the document's top-level files is treated as taken, so renaming `Roadmap` (holding `notes`) to `notes` gives the folder `notes (JD-42)`; `archive restore` picks the folder the same way. A restore that would bring back a top-level file named like the current main file is refused with `already_exists`, and so is one that would bring a file back onto a path where a file the index does not know is (nothing is overwritten). Archiving removes the folder, and `joedocs archive restore` brings back every file that was live when it was archived, as new files at the restored revision. `restore_document_version` restores the folder as it was at that revision: the main file's body, status, tags and custom keys (its title, type and aliases stay current), every file that existed then with its content and path, and archives the files made since. Each is one revision. Before any of these, every file of the document, its live comments included (0.7.2), is checked against the index, and a file changed by hand stops the change with `integrity`.
- `<Title>/INDEX.md` is a reserved name: JoeDocs wrote a list of the files there until 0.5.7 (see [INDEX.md](#indexmd)).
- From 0.7.2, a document's comments are files of its folder too, `<Title>/~comments/<n>.md`, numbered from 1 per document (unpadded; a number is never given twice, a removed comment's included). They are not the document's files: `get_document`, `list_document_files`, the Files panel, `documents.max_files` and the document's revision never count them. JoeDocs writes all of a comment file's front matter, in this order: `id` (`JD-89-12`, the document's ID and the number), `document`, `comment` (the number), `reply_to` (the ID of the comment it answers, on a reply only), `created`, `created_by` (the key's or user's name), `created_by_key` (the API key's ID) or `created_by_user` (the user's ID), `client`, `resolved_attention` (0.7.6, the text of the `attention` flag it resolved, on such a comment only), `answered_request`, `answered_file` and `answered_role` (0.7.9, on feedback to a [request for approval](#approvals) only: the request's text, the file that asked when it is not the main file, and what the sender was on the project then, `admin` or `writer`, which an edit does not change), and, after an edit, `edited_at` and `edited_by`. The body is the comment's Markdown as written. `list_front_matter_keys` with `file: "~comments/1"` lists these as reserved (pattern `~comments/*`), and no key file may list a pattern with a part starting with `~`: writing one is refused, and in a key file committed before 0.7.2 such a pattern is left out of the key list, the rest of the file staying in force, and `front-matter check`, `check` and the project page's Fix front matter keys dialog report it ("file pattern types.<type>.files.\"<pattern>\" left out of the key list"; `--fix` and the dialog's fix do not change key files, so it stays reported until removed by hand). Renaming or moving the document carries its comments to the new folder in the same commit; `archive_document` takes them out of the vault with it and `joedocs archive restore` brings them back as they were (a removed comment stays removed); `restore_document_version` and `restore-file` leave them as they are. `check` reports a live comment file changed or removed outside JoeDocs as drift, and, as for the document's files, such a comment stops every write that makes a revision of its document (an update, an edit, front matter, a rename or move, a file written, added or archived, a restore, a key rename or fix, and a `move-file` from or to it) with `integrity`, before anything is written, so no revision carries it; `reindex` rebuilds the comments, their search entries and `last_comment_seq` from the history. Only a comment's author edits it, matched by the API key's or the user's ID, never by name, so a renamed key keeps its comments; an edit adds `edited_at` and `edited_by`. Removing a comment (an administrator's: the web interface, `joedocs comment remove`, the admin API; never an API key) takes its file out of the vault, keeps its number, the comment it answers and who removed it and why, and takes its text out of search; its replies stay, and it can be neither edited nor answered. Restoring it brings it back as it was when removed, with the same number, text and front matter.
- From 0.7.9, a document's approvals are files of its folder in the same way, `<Title>/~approvals/<n>.md`, numbered from 1 per document. They are not the document's files either, and what the bullet above says of renaming, moving, archiving and restoring the document, of `check`, of a file changed outside JoeDocs, and of `reindex` holds for them too. Two things are stricter: a file somebody added to `~approvals/`, which `check` reports as unknown, stops the document's writes as well, until it is taken away; and all of this also stops a withdrawal. Nothing edits, removes or restores one. See [Approvals](#approvals).

### Comments

From 0.7.2, an agent or a user can comment on a document, and answer a comment, without changing the document: a comment makes no revision, and `get_document` never shows it. Agents use `add_comment`, `edit_comment` and `list_comments` (see [MCP tools](mcp-tools.md)), and `search_documents` finds comments with `include_comments`. A comment is named by its document's ID and its number, `JD-42-3`. Only its author edits it. An administrator removes or restores it; no MCP tool does. Each comment is a file of its document's folder; see [Multi-file documents](#multi-file-documents) for the file, its front matter, and what happens to comments when the document is renamed, moved, archived or restored, and [History](#history) for its commits.

From 0.7.6, a person can resolve a document's `attention` flag with a comment, in the web interface. It is one action and two commits: the comment, whose front matter keeps the flag's text as `resolved_attention`, then a document revision that removes `attention`, with the summary `Attention resolved in JD-42-3`. Everything is checked first, so a refusal writes nothing; it is refused when the flag changed or is gone. If the server stops between the two commits, the comment is there and the flag is still lit. The document's status stays as it was: resolving a flag approves nothing. Editing, removing and restoring the comment keep the key.

From 0.7.10, a comment can hold a person's answers to a document's questions; see [Answers](#answers). Nobody edits such a comment, not even its author, who revokes the answers and sends them again. An administrator can remove it only when the answers are revoked, or outdated and never accepted. Anything else is refused with `conflict`.

### Approvals

From 0.7.9, JoeDocs keeps a record of each approval of a document's file, apart from the comments. A record is a file in the document's folder, `~approvals/<n>.md`, named by an ID such as `JD-42-A3`: the `A` tells it from the comment `JD-42-3`. Withdrawing an approval adds a second record, which names the first. Records are never changed or deleted, and no client can name one of these files.

JoeDocs writes all of a record's front matter, in this order. Its body is the approver's note, or the reason of a withdrawal.

| Key | What it says |
| --- | --- |
| `id`, `document`, `approval` | The record's ID, the document's ID, and the number |
| `action` | `approve` or `withdraw` |
| `file` | The approved file's path when it was approved; left out for the main file |
| `revision`, `commit` | The revision that last changed the approved file, and the history commit of that revision |
| `text_sha256` | The SHA-256, in hex, of the approved file's text without its front matter. While the file's text has the same one, it is word for word what was approved |
| `request` | The request it answers |
| `stated_approver`, `stated_in` | On a record made by an API key: the name the key gave for the approver, and the front matter key it wrote it in |
| `follows` | On a record made by an API key: the user's approval that the key's write named, and that it repeats in the document |
| `withdraws` | On a withdrawal: the approval it withdraws |
| `created`, `created_by`, `client` | When it was written, by whom (the user's or the key's name), and with which client |
| `created_by_user` or `created_by_key` | The ID of the user or the API key |
| `role`, `verified` | On a user's record: the role they had, and how they were checked, `code` (an authenticator code given for this) or `session` (signed in) |

`list_front_matter_keys` with `file: "~approvals/1"` lists these as reserved.

**Asking.** A file asks for an approval with the front matter key `approval_requested`, one line that says what is asked, such as `Approve this plan`. A person can approve only what was asked for, and an approval says what it answers. Approving takes the request off and changes nothing else: the status stays, and so does the text.

**Answering.** Each answer is one action and two commits, checked in full before the first, so a refusal writes nothing:

| Action | Who | What it writes |
| --- | --- | --- |
| Approve, with an optional note | A signed-in admin of the project | The record, then the revision `Approved in JD-42-A3`, which takes the request off. Refused when the file or the request changed since the page was opened; a change to another file of the document does not matter |
| Send feedback | A signed-in writer or admin | A comment that names the request and the sender's role, then the revision `Feedback in JD-42-7`, which takes the request off. It approves nothing, and is refused as an approval is when the file or the request changed |
| Withdraw, with a reason | Whoever approved it, or an admin of the project | The withdrawal, and no revision. A record that `follows` the approval ends with it |

Approving and withdrawing need a fresh code from the person's authenticator, unless [`approvals.require_totp`](../configuration.md#keys) is off. A code works once, for this or for signing in, and five wrong ones in a row lock the user for 15 minutes, for signing in too. If the server stops between the two commits, the record or the comment is there and the request is still open.

**An approval given in the chat.** An agent that was told "approved" writes the approver's name into the file's front matter, as `approved_by`, or as `signed_off_by` for a sign-off. JoeDocs records that too, in the same call and right after the revision, whichever tool wrote it:

| A write with an API key | Recorded? |
| --- | --- |
| Gives `approved_by` or `signed_off_by` a name the file did not have | Yes |
| Gives the same name again, and moves the file to `approved` (for `approved_by`) or to `done` (for `signed_off_by`) | Yes |
| Sends back the name the file already has, with no such move | No |
| Sets a status without a name | No |
| Restores an earlier revision | No |

A person's own edit of these keys, and a command run on the server, are never recorded: a person approves on the approval page. A write can name the user's approval that it records ([`approval`](mcp-tools.md#approvals)): the record then `follows` that approval instead of standing for a decision of its own, and one record follows each approval. The server never guesses which one is meant. If a record cannot be written, the document's change stands, the answer's `warnings` say so, and the server logs the reason.

**Which file was approved.** An approval belongs to one file, not to a path. It follows the file through a rename, and through an archive and its restore, also under an earlier name. When another file is made, written or moved to the same path, the approved file has left the document, even when the text is the same. Restoring the whole document at an earlier revision can bring back a file from a path that several files have had; JoeDocs then cannot tell which one it was, and says that the approved file has left.

**What a record proves.** A record with `created_by_user` was made by that signed-in user. A record with `created_by_key` proves only that the API key wrote an approver's name: JoeDocs cannot know who that was. Neither is protected against somebody who can change the server's own files and history.

### Questions

From 0.7.10, an agent can ask questions in a document that a person answers. A marker, an HTML comment right after the question, makes a question of the text beside it:

```markdown
- Which colour should the button be? <!-- ua:D-01 select:Red,Green,Blue default:Blue -->
- Where should the count be shown? <!-- ua:D-02 select:"On the icon","In the menu",Nowhere required -->
- How many days should reminders be kept? <!-- ua:D-03 type:number default:30 -->
- Should we build phone reminders now? <!-- ua:D-04 yesno required -->
- What have we forgotten? <!-- ua:D-05 -->
```

JoeDocs, Obsidian and GitHub hide the markers, so the document reads as before. `get_document` shows them.

**What a marker says.** After `ua:` comes the question's ID, then any of these words, with spaces between:

| Word | What it does |
| --- | --- |
| none, or `type:text` | The answer is a text |
| `select:Red,Green` | The answer is one of these choices, or a text of the person's own |
| `select-strict:Red,Green` | The answer is one of these choices and nothing else |
| `yesno` | The answer is yes or no |
| `type:number` | The answer is a number |
| `default:Blue` | The answer that the agent suggests |
| `required` | The question must be answered. It takes no `default`, so that nobody's silence becomes a decision |

- **The ID** has up to 40 letters, digits, `-`, `_` and `.`. Each question of a file has its own. Do not give the ID of an old question to a new one.
- **Choices** are written as in a CSV file: a comma between them, and double quotes around one that has a comma or a space. A double quote inside is written twice (`""`). A `|` is written `\|`, because a bare one ends a table's cell.
- A marker can run over several lines, but not over an empty one.

**Which text is the question.**

| Where the marker stands | The question |
| --- | --- |
| In a paragraph, a list item, a heading or a table's cell | The text of that paragraph, item, heading or cell |
| After another marker in the same line | The text between the two |
| Alone in a table's cell | The other cells of the row, and the column's heading |
| Before a text that ends with `<!-- /ua:D-06 -->` | All of that text, with its paragraphs, lists and tables. Use this for a question longer than one paragraph |

A marker in code is an example and asks nothing. Only a document's files ask questions: a marker in a comment, or in a project's own files, does nothing.

**Mistakes are refused.** Nobody sees a hidden marker, so JoeDocs tells the one who writes it. A write that adds a mistake is refused with `invalid_argument` and `field: "content"`, and writes nothing. The message gives the line, the marker, what is wrong and a correct example, and says how many more markers have a mistake:

```text
invalid content: line 3: <!-- ua:D-02 select:On the icon,Nowhere --> has the word "the", which JoeDocs does not know: a choice or a default with a space or a comma goes in double quotes. Write, for example: <!-- ua:D-02 select:"On the icon",Nowhere -->. Nothing was written
```

| Refused | |
| --- | --- |
| In the marker | No ID, or a wrong one; an ID that another question of the file has; an unknown word; a double quote that is not closed; `select` without choices; the same choice twice; two kinds of answer; two defaults; `required` with a default; a default that the question does not take |
| Where it stands | No question beside it; inside a link, an image, raw HTML or another question; a closing marker without its question |
| What other programs would show | A marker with an empty line in it, a bare `\|` in a table, a hyphen right before `-->`, or no `-->` at all |
| Too much | More than 100 questions in a file, 50 choices, 200 characters in a choice, or 10,000 in a question |

This holds for every write that brings a text: the MCP tools, the web editor and an upload. The line is counted in the text without its front matter. Only what the write adds or changes is checked, so a mistake that is already there never stops you from changing the rest. Bringing back what already was is not checked: a restore, the archive, moving or renaming a file, and rewriting links.

### Answers

From 0.7.10, a person who may comment on a document can answer its questions. Their answers to the questions of one file are a **set**. They are sent together, as one comment.

**Before they are sent**, answers are the person's own. The server keeps them, so they are there in every browser that person signs in with, and nobody else sees them. When two browsers save an answer to the same question, the one that was given last counts; the [exact rule](admin-web-interface.md) is with the answers' routes. Unsent answers go when they are sent, when the document is archived and when the user is removed.

**A set is sent** in one of two ways:

- as **answers**, when every needed question is answered and every changed one was looked at again;
- as **feedback**, with the rest left open. It must say something new: an answer, a comment, or a blank that takes something away, which is the agent's suggestion or an answer it accepted. Without any of these it is refused.

The server sends what the person checked. If a question or an answer changed since, nothing is sent, and they check again.

**Where a set stands:**

| Status | Meaning | What can happen next |
| --- | --- | --- |
| `submitted` | Sent as answers | An agent accepts or returns it, or the person revokes it |
| `feedback` | Sent as feedback | The same, or newer answers from the same person replace it |
| `returned` | An agent asked something about it | The same as `submitted`; an agent can return it again with another question |
| `accepted` | An agent works with it | The person answers what it left open, if anything needed is. Its answers stay until a question changes |
| `outdated` | A question changed or was added since, or newer answers of the same person took its place | The person answers again |
| `revoked` | The person took it back | The person answers again |

- **Only an agent accepts or returns**, with an API key that may write to the project. **Only the person who sent a set revokes it.** Each is one commit. When both come at the same moment, one succeeds and the other is refused with `conflict`.
- **Outdated is worked out, not stored.** A question is the same while its kind, its choices and its words are the same. Line breaks do not count. A link counts as the document or the file it leads to, so renaming or archiving that changes nothing. A link that gains or loses what it leads to does make another question: a document with its title is created later, or the file is renamed and the link is left as it was. What the link led to is taken from the page on which the person answered. A new `default` or `required` does not make another question. A question taken out of the document outdates nothing.
- **Answers that were left open are answered later.** When an agent accepts feedback and a needed question in it has no answer of the person's, the person can still answer the questions without one, optional ones too. The accepted answers stay as they are: a change to one is refused with `conflict`. The rest goes as a second set. It also holds the accepted answers to the questions that the file still asks, and each names the comment in which it was accepted (`accepted_in`). The first set stays `accepted` until an agent accepts the second one, which then takes its place. If the person revokes the second set before that, the first one counts again.
- An accept or a return deletes nothing that the person has not sent yet.
- **The size limit** is `server.max_document_bytes`, less 1,024 bytes that are kept free for an accept and a revoke. A set over it is refused when the person sends it, and a return when the agent makes it, and nothing changes. An accept and a revoke are never refused for their size.
- A set follows its file when that is renamed. When the file is archived or moves to another document, the set stays as it was.

**When a question changes**, the person's next form opens with their last answers:

| The question | The form shows |
| --- | --- |
| Is unchanged | Their answer |
| Changed, and still takes their answer | Their answer, to look at again, with the question as it was |
| Changed, and their choice is gone | Their answer under Other, to look at again |
| Changed, and takes another kind of answer | Nothing filled in, with their old answer beside it |
| Changed, and they had emptied its suggestion | Nothing filled in, to look at again. If the question no longer has a suggestion, there is nothing to look at |
| Is new | The suggestion, or nothing |

**What waits.** A question waits for an answer until a set that counts answers it: one that is not revoked, not removed and not replaced by the same person's newer one, and in which the question is unchanged. Feedback answers what it left out only when the question was not needed, and so do accepted answers. A second set, sent after an accepted one, counts as soon as it is sent.

**The comment's file** holds the answers in its front matter, beside a text that people read. The signs that Markdown and Obsidian would read are escaped there in what the person typed, so `%%draft%%` is not hidden. The text says how things were when the set was sent. The Comments tab shows the answers themselves, and links to the questions where they are now. The front matter has:

| Key | What it holds |
| --- | --- |
| `answered_file` | The file, by its path then; left out for the main file |
| `answered_revision` | The document's revision then |
| `answered_as` | `answers` or `feedback` |
| `answered_role` | The person's role on the project then |
| `answers` | A list with an entry for each question: `id`, `question` (its text), `kind`, `choices`, `links` (what its links led to), `required`, `suggestion`, `answer`, `confirmed` (false for a suggestion or an old answer that the person left as it was), `comment`, `previous` (their answer from before the question changed, not looked at yet; empty when they had emptied the suggestion), and `accepted_in` (the comment of the earlier set in which an agent accepted this answer) |
| `accepted_at`, `accepted_by`, `accepted_by_key` | When it was accepted, by the key with which name and ID. The time has milliseconds, and is always later than that of the set accepted before it in the document |
| `returned_at`, `returned_by`, `returned_by_key`, `returned_question` | The same for the last return, and what the agent asked |
| `revoked_at`, `revoked_by` | When it was revoked, and by whom |

### Quick links

From 0.7.2, the web interface turns a quick link in rendered text into a link labelled with what it names, wherever it renders Markdown: a document's files at any revision, its comments, a project's `ABOUT.md` and `AGENTS.md`, and the print page.

| Written | Links to | Label |
|---|---|---|
| `((JD-88))` | the document's latest revision | `JD-88: <title>` |
| `((JD-88r2))` | revision 2 | `JD-88 r2: <title>` |
| `((JD-88-12))` | comment 12, on the Comments tab (`/admin/documents/JD-88/comments#c12`) | `JD-88-12: comment on <title>`; a removed comment still links, as `removed comment on <title>` |
| `((JD-88-A3))` | the record [JD-88-A3](#approvals), on the Approvals tab (`/admin/documents/JD-88/approvals#a3`; 0.7.9) | `JD-88-A3: approval of <title>`, with ` › amendments/01-review` for one of another file, by its path when it was approved; `withdrawn approval of <title>`; and for a withdrawal, `JD-88-A4: withdrawal of JD-88-A3, <title>` |
| `((JD-137/amendments/01-review))` | that file of the document, at the latest revision | `JD-137 › <its first heading>`, such as `JD-137 › Amendment 01 - Review`, or `JD-137 › amendments/01-review` when it has none |
| `((JD-137r61/amendments/01-review))` | the file at revision 61 | `JD-137 r61 › <its first heading>` |
| `((JD-88#Scope))` | the heading "Scope" of the document (0.7.7) | `JD-88: <title> › Scope` |
| `((JD-137/AMD01#AMD01-03))` | the heading that starts with that ID, in that file (0.7.7) | `JD-137 › <its first heading> › AMD01-03 - <the rest of it>` |

- The project key and an approval's `A` are upper case and the `r` lower case, as written: `((jd-88))`, `((JD-88-a3))` and `((JD-88R2))` stay text. A title is the document's current one, at any revision.
- A file is named by its path as the MCP tools take it, with or without `.md`. A name may hold `(` and `)`: the path ends at the last `)` of the first run of two or more `)`, so `((JD-1/notes/x (draft)))` names `notes/x (draft)`. It is matched against the document's files at the revision named (the latest by default): the file with exactly that path first, then a short form (below), then the file with that path in another case. The main file's own name links the document, as `((JD-137))` does.
- **A file's label** is its first level-1 heading (`# Heading`, or a line underlined with `===`, outside code), as plain text with its formatting dropped, cut at 200 characters, or its path when it has none. The heading is the one the file has now, kept in the index: a link at an earlier revision shows the heading the file with that path has today, or the path when no live file has it, since rendering never reads an old file for a label.
- **Headings** (0.7.7). Everything after the first `#` names a heading, to the last `)` of the closing run, so it may hold `#` and `)`. A document, a file and either at a revision may have one; a comment and an approval have none.
  - It is matched ignoring case: the first heading with that text, or with the address the page gives it (`scope-2` is the second "Scope", as "On this page" links it), else the first heading that starts with that ID, which needs a digit: `STEP-03` finds "STEP-03 - Search", but `R1` does not find "R1-MAJ-01". The label shows the heading as it is now.
  - When no heading matches, the link still opens the document or file. It is muted, with "JD-88 has no heading Scope" when you rest the pointer on it.
  - At a revision, as in `((JD-88r2#Scope))`, the heading is not looked up, since that means reading the history. The address is made from the text as written, so give the heading's whole text: a starting ID does not work there.
- **Short forms.** When the path is one part, such as `((JD-137/AMD01))`, and no file has exactly that path, it is tried as a short form of the document's type, from the [key list](#key-files) of its project as it is now (also for a link at a revision): `AMD01` names the plan's `amendments/01-<anything>`. Two files with the same number leave it unresolved ("AMD01 matches 2 files of JD-137: ..."); none, and the path in another case is tried. The built-in short forms are `AMD{n}` for a plan's or a research document's amendments, and `S-{n}`, `RQ-{n}` and `R{n}` for a research document's sources, research question notes and responses.
- **Outside your project set** (0.7.7). While a [project set](admin-web-interface.md) is active, a quick link to a document outside it shows only what its author wrote: `JD-137`, `JD-137 r61`, `JD-137-4`, `JD-137-A3`, `JD-137 › AMD01`, `JD-88 › STEP-03`. No title, first heading or other file's name is on the page, nor in the link's address: where the file or heading it finds has more in its name than was written, the address is `/admin/documents/JD-137?open=%2FAMD01`, which opens the same place. Agents are not affected.
- A reference that names nothing stays as written, muted, with the reason when you rest the pointer on it: no such document, an archived document, a revision past the latest (or `r0`), a comment number never given, "JD-88 has no approval A9", "JD-137 has no file `<path>`", "`<path>` of JD-137 is archived", or "JD-137 had no file `<path>` at revision 61".
- **When a file is renamed** (0.7.7), `rename_document` with `file`, `new_file` and `rewrite_links: true` changes the quick links to it: `((JD-22/items/old))` becomes `((JD-22/items/new))`, in every live document of the project, all in one commit. A heading in the link stays. A short form, such as `((JD-137/AMD01))`, is left alone while it still names the file; when the new name has another number, it becomes the new path. Links to an earlier revision (`((JD-22r5/items/old))`), in code, in a hidden `<!-- comment -->` and in a document's comments are left alone, and so are other projects' documents and wiki links that name the file: a quick link left behind says that the document has no such file. Where the new path holds something Markdown would read as formatting, the link is written with backslashes (`((JD-22/items/\_new\_))`), and a path that no quick link can write, such as one with `))` in the middle, is refused with `invalid_argument` on `rewrite_links`. From 0.7.8 the rename is refused in the same way when a link to the file has a comment inside its name, such as `((JD-22/items/o%%x%%ld))`: a new name would delete the comment. The message names the document or file with the link, and nothing is written. Take the comment out of the link, or rename without the option. A comment after the `#` or beside the name stops nothing, and stays. Without the option no link changes.
- **When a file moves to another document** (0.7.7), `joedocs document move-file --rewrite-links`, the admin API's `rewrite_links` and the box in the web interface's Move this file do the same: `((JD-22/items/old))` becomes `((JD-30/items/old))`, in the moved file's own text and in every live document of the project it leaves, the document it joins included when it is in that project. The move is one revision of the two documents; the links in other files follow it as one `relink` revision of each document that had one, and a move whose links cannot all be changed, one with a comment inside its name included, is refused whole. A short form always becomes the path, since it named a file of the document the file left.
- Text, never a link: a quick link in a code span, a code block or a link's own text; a path no file can have (an empty or `..` part, a part starting with `~`, more than four folders, or a character a file name cannot hold); a comment or an approval with a file or a heading (`((JD-1-3/x))`, `((JD-88-4#x))`, `((JD-88-A3/x))`); and a path that holds Markdown formatting (`_x_`, `==`, a code span), since the formatting splits the text first: `((JD-5/notes/_x_))` stays text as a whole, its ID included, and so does the rest of the text before the formatting (a bare ID there is not linked either). `JD-5/x`, without `((`, is still a bare ID; `JD-5-3` and `JD-5-A3` without it are text.
- A `((JD-88#...` with no heading, or none that ends before a line break or some formatting, is read as the bare ID `JD-88`.
- A quick link counts on the link map as a mention of its document, as a bare ID does, whatever heading it names. The link map reads a document's text as the page shows it: a link inside a hidden `%%comment%%` or `<!-- comment -->` (over several paragraphs too), or a `#JD-2` the page shows as a tag, neither links nor counts, and a file's first heading leaves its hidden text out. In Obsidian a quick link is plain text: a document that must read well there keeps `[[Title]]` (`JD-12 r3`).

### INDEX.md

Until 0.5.7, JoeDocs wrote an `INDEX.md` in each project folder (a table of its live documents) and in each multi-file document's folder (a list of its files). Since 0.6.0 it no longer does: the [admin web interface](admin-web-interface.md), `joedocs list` and `joedocs search` find documents instead.

- An `INDEX.md` left in a vault is replaced, once, by a short notice that it is no longer maintained and can be deleted. `serve` does this when it starts, and so does `reindex`; a file with the notice already is left alone, and a deleted one is never created again.
- They never enter the history: `init` and every later start still add `/*/INDEX.md` and `/*/*/*/INDEX.md` to the history's `info/exclude`. `<project>/INDEX.md` of a registered project, and `INDEX.md` in a live multi-file document's folder, stay reserved paths: `check` never reports them, and a multi-file document named `INDEX` still gets its ID in the folder name.
- `documents.index_file` is deprecated: it has no effect, and setting it gives a [configuration warning](../configuration.md) until it is removed in 1.0.

### Front matter

```yaml
---
id: JD-42
title: Search query language
project: joedocs
type: specs
status: approved
revision: 4
created: 2026-11-04T09:12:03Z
created_by: laptop
created_by_key: 1aa01aa01aa0
updated: 2026-11-05T14:40:10Z
updated_by: desktop
updated_by_key: 2bb02bb02bb0
client: claude-code
status_changed: 2026-11-05T14:40:10Z
status_changed_by: desktop
aliases: [Search syntax]
tags: [search, fts]
priority: 2
---
```

| Class | Keys | Rules |
| --- | --- | --- |
| Server-owned | `id`, `title`, `project`, `type`, `revision`, `created`, `created_by`, `created_by_key`, `updated`, `updated_by`, `updated_by_key`, `client`, `status_changed`, `status_changed_by` | Written by JoeDocs. `title` changes only through `rename_document` and `type` only through `move_document`. `created_by` and `updated_by` are API key names (the web interface, admin API and CLI write a user's or admin token's name); `client` is the MCP client's name. From 0.6.7, `created_by_key` and `updated_by_key` hold the ID of the API key that created the document and that wrote its latest revision (the public part of its `jd_<id>_<secret>` token, as `joedocs key list` shows it), so a renamed key can still be told apart. A revision written with no API key (the web interface, the admin API, the CLI) removes `updated_by_key`; a document not created by an API key, or created before 0.6.7, has no `created_by_key`. In a multi-file document they are the main file's, like `updated_by`: changing another file leaves them as they were (from 0.7.4 each other file carries its own, see [Multi-file documents](#multi-file-documents)). Existing documents are not rewritten. From 0.7.1, `status_changed` (UTC time) and `status_changed_by` record when the main file's `status` last changed and who changed it (an API key's name, or the signed-in user's): they are written at creation and by every write that changes the status (a front matter change, an update, a restore), whether the [status workflow](../configuration.md#the-status-workflow) is on or off, and a write that keeps the status keeps them. A document from before 0.7.1 has neither until its next status change. The database holds them too (`documents.status_changed_at` and `status_changed_by`, migration 14), and `reindex` rebuilds them from the revisions that stamped them (the `JoeDocs-Status-Changed` trailer, see [the history](#history)). Before 0.7.1 they were ordinary custom keys: a main file whose `status_changed` or `status_changed_by` is anything but a string equal to the document's stamp (a number, a boolean, a list, a string while the document has no stamp, or a different string), and a sub-file holding either, holds a **legacy key**. Every write to that file (and archiving the document, for its main file) is refused with `invalid_argument` on `front_matter`, naming the key and `joedocs front-matter check --fix`, and writes nothing, since the server would replace it; the check reports it, and `--fix` keeps its value and type, in its place, as `x_<key>`, or the first of `x_<key>_2`, `x_<key>_3`, ... that the file does not hold when `x_<key>` is taken. A write that sets either name on a sub-file (`new_document_file`, `write_document_files`, and `update_document` or `change_document_front_matter` with `file`) is refused in every `documents.front_matter_keys` mode, `reject`, `warn` or `off`, with `invalid_argument` on `front_matter` naming the key, and writes nothing, so a file made from 0.7.1 never holds a legacy key; an old sub-file that holds one is still read, and fixed by `--fix`. Restoring an earlier revision (`restore_document_version`) and `archive restore` keep a legacy key the same way as `--fix`: the revision brought back is judged by the stamp it held (the main file's values at the latest revision at or before it that stamped them, none before 0.7.1), so a legacy value comes back under its `x_` name in its place, in the main file and in each sub-file, and a stamp is never brought back as a custom key (the restored main file has the server's current stamps). |
| Validated | `status`, `tags`, `aliases` | Can be set, never removed. `status` must be one of `documents.statuses`. Tags are letters, digits, `_`, `-` or `/`. |
| Custom | anything else | Names of up to 64 letters, digits, `_` or `-`. Values are strings, numbers, booleans or lists of those; `null` and nested objects are rejected (use `remove` to delete a key). From 0.7.0 a key must be on the [key list](#front-matter-keys) for its place, or start with `x_`. |

Server keys come first in a fixed order, then custom keys in the order they were added. Comments in client-supplied YAML are not kept.

#### Front matter keys

From 0.7.0 JoeDocs keeps a key list: the custom keys a document of each type, and each file of a multi-file document, may carry, what each means, and the values it allows. Every write checks the keys it sets or removes against it, in the main file and in other files alike; the keys a write leaves alone are not checked, so documents written before 0.7.0 keep working.

- **The list comes in layers:** the built-in list compiled into the binary (`joedocs front-matter default` prints it), then the server's key file `<storage.home>/.joedocs.toml`, then the project's `<storage.home>/<project>/.joedocs.toml`. The nearer layer wins, key by key and field by field. `list_front_matter_keys` and `joedocs front-matter show` give the merged list for a type, or a file, in a project.
- **Your own keys start with `x_`.** They are never checked, unless the name is an old name of a listed key. No key file can list one.
- **A key the list does not allow** is refused with `invalid_argument` (`field: "front_matter"`, `key`), and nothing is written. An **old name** of a listed key (an alias, such as `related_plan` for `related_plans`) is refused with `use`, the key to write instead. A value outside the key's `values`, or of the wrong kind (`list` and `ids` take lists, `id` and `ids` document IDs, `number` and `boolean` those), is refused the same way. A **required** key must be given when the document or a matching file is created, and cannot be removed.
- **An agent names its model** (0.7.5). A key marked `required_from_agents` must be given, and not blank, when an API key creates the document or a matching file over MCP (`new_document`, `new_document_file`, `write_document_files`); the web interface, the admin API and the command line are never asked for it, and neither is a later change, so a document without it can still be edited. In the built-in list these are `planner_model` (plans and their `amendments/*`), `architect_model` (ideas), `reviewer_model` (reviews), `coordinator_model` (research) and `skill_model` (ideas `critique/*`; research `sources/*`, `notes/*`, `critiques/*` and `responses/*`). The value is `agent_name version/effort`, such as `claude opus 5.5/high`, or `claude opus 5.5/unknown`; an agent that cannot tell enters `unknown`. The value must be text: a list, a number or `true` counts as not given, unless a key file gives the key another kind of value. The text is not checked further. The refusal is `invalid_argument` (`field: "front_matter"`, `key`), says all this, and follows the mode below. `joedocs check` and `joedocs front-matter check` do not report a document without the key.
- **The mode** is `documents.front_matter_keys`: `reject` (the default), `warn` (a write goes through, and its result lists the problems in `warnings`) or `off` (nothing is checked). See [configuration](../configuration.md).
- **Keys the server writes or validates** (the classes above) are not on the list and cannot be.
- `joedocs check` reports the documents and files whose front matter breaks the list, and `joedocs front-matter rename` renames a key across a project. `joedocs front-matter check` (0.7.1) lists the same problems with what `--fix` would do about each, and `--fix` renames every refused key to `x_<key>`.

#### Key files

A key file is TOML, `version = 1`, with up to four kinds of table:

```toml
version = 1

# Keys for every file of every type.
[keys.team]
description = "The team that owns it"

# Keys for the main file of a type.
[types.specs.keys.review_due]
description = "When the specification is next reviewed"
required = true

[types.issues.keys.severity]
values = ["critical", "major", "medium", "low", "trivial"]

# Keys for the files of a type whose path matches a pattern. The examples
# use specs, which has no built-in file pattern to come first.
[types.specs.files."sections/*".keys.state]
description = "Where the section stands"

# A short form for the files of a pattern (0.7.2): ((ID/TASK-7)) names
# the file tasks/7-<anything>. A pattern may have a short form and no keys.
[types.specs.files."tasks/*"]
short_form = { form = "TASK-{n}", file = "{n}-*" }

# A project's key file only: its fields (see Project fields).
[project]
git_origin = "git@github.com:example/app.git"
agent_profile = "Claude Code, with the joedocs skills"
```

- Each key may set `description`, `required` (`true` or `false`), `required_from_agents` (`true` or `false`, 0.7.5: required only of an agent that creates the document or file, so `false` turns a built-in one off for the server or the project), `value` (`string`, `number`, `boolean`, `list`, `id` or `ids`), `values` (the only values allowed: strings, numbers or booleans), `aliases` (old names, refused with this key's name) and `allowed = false`, which takes a key of a farther layer away in this scope. Fields left out keep the farther layer's.
- A file pattern is a path inside the document's folder, without `.md`, where `*` matches any characters but `/`. The first matching pattern of the type with keys applies, a built-in one included: the built-in patterns come before a key file's, so a new pattern counts only for files no built-in pattern matches (the built-in notes `*` and `*/*` match every notes file of one or two parts, so the example above uses `specs`, which has no built-in file pattern; plans, ideas, research and notes have some). A file matching none gets the keys for every file only. A pattern counts for keys from the first layer that gives it a `keys` table (even an empty one) or lists it without a `short_form`, and takes its place in the order there (0.7.2). So a pattern with a short form and no `keys` table (in any layer) is skipped when a file's keys are chosen, and its files take their keys from the next pattern that matches; and when a key file gives keys to the built-in research `amendments/*`, that pattern counts where the key file lists it, after the key file's earlier patterns, so a project's `amendments/0*` listed before its `amendments/*` still gives `amendments/01-scope` its keys, as in 0.7.1. The pattern whose keys apply is the `pattern` `list_front_matter_keys` reports; `patterns` and the short forms keep the order patterns are first listed in.
- **`short_form`** (0.7.2) gives a pattern's files a short name for [quick links](#quick-links): an inline table of two strings, `form` and `file`, with no other field. `form` is upper-case ASCII letters, `-` and `_` around exactly one `{n}` (one or more ASCII digits), with at least one letter and at most 32 characters, such as `AMD{n}`. `file` is the name the file's last part must have, in the pattern syntax, with exactly one `{n}`, never next to `*` or a digit, such as `{n}-*`. A quick link `((JD-137/AMD01))` then names the file whose first matching pattern is that one and whose name matches `file` with the digits as written (`01-*`): `AMD1` finds `amendments/1-x`, never `amendments/01-x`, and `amd01` is no short form. No two patterns of a type may have the same `form`, in one file or after merging the layers; a nearer layer's `short_form` on the same pattern replaces the farther one's, and none can be taken away. A new pattern counts only for files no earlier pattern matches, so to give the built-in notes files a short form, set it on `*` or `*/*`. The built-in short forms are plans `amendments/*`: `AMD{n}` (`{n}-*`); research `sources/*`: `S-{n}` (`S-{n}-*`); research `notes/*`: `RQ-{n}` (`RQ-{n}`); research `responses/*`: `R{n}` (`R{n}`); and research `amendments/*` (a short form only, skipped when a file's keys are chosen until a key file gives it keys, where that key file lists it): `AMD{n}` (`{n}-*`). From 0.7.7 `list_front_matter_keys`, the admin API's key list, `joedocs front-matter show` and the web interface's Front matter keys and project pages show the short forms in force, each beside its file pattern. JoeDocs 0.7.1 refuses a key file that uses `short_form`.
- A file is checked before it is written: it must parse, use only these tables and fields, name types that are slugs, list no key the server writes or validates and no `x_` key, give no alias that is not a key name, is the key itself or is reserved, and merge with the layers below it, where no name may be both a key and an alias, or an alias of two keys. The server's file must also merge with every project's file, so a server change never drops a project's rules from the list; a refusal names each project it would break. A refusal names the broken rule and writes nothing.
- Only an administrator writes key files: `joedocs front-matter put` (with `--project` for a project's), the admin API, or the web interface's Front matter keys page and project pages. MCP can neither read nor write them. Each write is one history commit, with the project-file trailers (below), so `reindex` skips it. The server's file has its own revision line (`front-matter show` prints it, 0 before it exists); a project's shares the project revision with its other files. JoeDocs reads them from the history, so a hand edit in the vault changes nothing and stops the next write with `integrity`.

#### Keys JoeDocs reads

These are ordinary keys on the built-in list, but JoeDocs gives them a meaning, so writing them changes what people see:

| Key | Read by | Effect |
| --- | --- | --- |
| `attention` | Board, Overview, link map card | Non-empty text lights the document's card and shows the text, and lists the document under the Overview's Needs attention. Set it only while a person is needed, and remove it after (never write `false` or `""`). Not needed for [questions](#questions), which light the card by themselves (0.7.10). Main file only. |
| `approved_by`, `signed_off_by` | Approvals | A new name, written with an API key, is recorded as an [approval](#approvals) (0.7.9). |
| `approval_requested` | Approvals, Board | Non-empty text asks a person to approve this file, on its main file or another one, and lights the document's card with the text (0.7.9). Answering it takes the key off. |
| `implementation_status` | Board | On a plan, `in-progress`, `blocked`, `waiting-for-user` or `fixing` shows the building mark (on an `approved` or `in-progress` plan); `completed` or `in-review` shows the built mark (on a plan in `review`, 0.7.1). |
| `current_step` | Board | Shown in the building mark, cut short. |
| `amendment` | Board | On a plan's main file (0.7.1), a number: the amendment being or last built, which the builder sets. The built mark reads `built (01)` and the fixing mark `fixing (01)`. An amendment file's own `amendment` key is separate. |
| `superseded_by` | Link map | Succession: a bold arrow from this document (the older) to the one named. |
| `previous_plan`, `previous_review` | Link map | Succession: a bold arrow from the document named (the older) to this one. |
| Any key whose value is exactly a live document's ID | Link map, Properties panel | A link to that document: a plain arrow on the link map, a link in the panel. A list counts item by item. |

The Board's closed statuses (`documents.closed_statuses`) and the statuses it lights by default (`documents.active_statuses`, 0.7.1) come from configuration, not front matter.

#### Server-filled variables

From 0.6.4, a front matter string value a client writes (and each string in a list) may hold `${name}`, which the server replaces with the variable's value for that write. A planner skill can write `signed_off_via: "${api_key_name}"` and get the key's real name, which it cannot know itself. Variables work wherever a write takes front matter: `new_document`, `update_document`, `change_document_front_matter`, `new_document_file` and `write_document_files`, with or without `file`. They never work in keys, bodies, titles or project files.

| Variable | Value |
| --- | --- |
| `${api_key_name}` | The name of the API key the write is made with, as `updated_by` records it. |
| `${client}` | The client name the revision records in `client`. |
| `${now}` | The write's UTC time, as the revision's `updated` records it. |

`$${` writes a literal `${`, so `"$${now}"` is stored as `${now}`. Any other `${` (an unknown name, a name in capitals or with spaces, or no closing `}`) is refused with `invalid_argument` (field `front_matter`), naming the key, so a value that later releases could read as a new variable is never stored. A `$` not followed by `{` is kept as it is. Values stored before 0.6.4 are not changed; one with a literal `${` must be written with `$${` when it is next set.

### Database

`<storage.state_dir>/joedocs.db` is SQLite. Its schema changes only through numbered migrations, applied when the store opens; `PRAGMA user_version` records how many have run. A build refuses a database with a newer schema than it knows, so going back to an older JoeDocs after an upgrade that added a migration means restoring a backup taken before it.

| Version | Migration | Adds |
| --- | --- | --- |
| 1 | `0001_core` | projects, API keys and grants, documents and revisions |
| 2 | `0002_audit` | the audit log |
| 3 | `0003_search` | the search index |
| 4 | `0004_admin` (0.3.0) | admin tokens, with their TOTP secrets, and admin sessions |
| 5 | `0005_files` (0.4.0) | multi-file documents: the sub-files of each document, the files each revision changed, and sub-file search entries |
| 6 | `0006_web_sessions` (0.5.0) | a kind on each admin session: `api` (opened by `joedocs login`) or `web` (opened by the web interface); neither is accepted in place of the other |
| 7 | `0007_users` (0.5.1) | users (with Argon2id password hashes as PHC strings and TOTP secrets), their device credentials and sessions, the sign-in lock, and `user_id` and `user_name` on the audit log |
| 8 | `0008_sign_in_lock` (0.5.1) | the sign-in lock keyed by user ID, replacing version 7's per-name rows (other names are counted in memory only) |
| 9 | `0009_user_marks` (0.6.0) | marks a signed-in user puts on documents, private to them: their stars |
| 10 | `0010_web_ui_config` (0.6.3) | a `web_ui_config` column on users: a signed-in user's web interface settings (their project sets and which one is active), internal to the web interface |
| 11 | `0011_key_names` (0.6.4) | the names each API key has given up by a rename, so no name is used again, and `target_key_id` on the audit log: the key an admin action (grant, ungrant, rotate, revoke, rename) was done to |
| 12 | `0012_titles` (0.6.8) | the title index for the top bar's suggestions: `doc_titles`, the titles and aliases (a sub-file's path and aliases) of every search entry, unstemmed, with the same rowids as `doc_fts`, and `doc_title_terms`, its words; filled from the search index, so no reindex runs |
| 13 | `0013_project_owner` (0.7.0) | `owner_id` on projects: the user who owns the project, a [project field](#project-fields) |
| 14 | `0014_status_changed` (0.7.1) | `status_changed_at` and `status_changed_by` on documents: when the main file's status last changed and who changed it, as its `status_changed` and `status_changed_by` keys say; empty for a document from before 0.7.1 until its next status change |
| 15 | `0015_comments` (0.7.2) | comments: `last_comment_seq` on documents (the highest comment number given, 0 for none), `comments` (each comment, live or removed: its number, `reply_to`, author name and key or user ID, client, times, the SHA-256 of its file, and its removal) and `comment_fts` (the text of live comments), rebuilt by `reindex` |
| 16 | `0016_doc_links` (0.7.2) | links in text, for the link map's incoming links and quick links' labels: `doc_links` (one row per wiki link, bare ID or quick link in the text of a live file or a live comment: its document, and its sub-file or comment, its kind, its target as written, and the document and file it names) and `heading` on document files (a sub-file's first level-1 heading, as plain text); index data, filled by a rebuild of the index |
| 17 | `0017_roles` (0.7.3) | roles for people: `role` on users (a global role, `admin`, `writer`, `reader` or `no_access`; `admin` for every existing user), `project_roles` (a user's role on one project, `admin`, `writer`, `comment_only`, `reader` or `no_access`, with when it was set and by whom), and `email` and `email_validated_on` on users, empty and unused until a later release |
| 18 | `0018_file_created_key` (0.7.4) | `created_by_key` on files: the ID of the API key that created a file of a multi-file document, as the file's `created_by_key` key says; empty for a file from before 0.7.4, for one a person created, and for one whose creating commit has no `JoeDocs-File-Created-Key` trailer (JD-152, JD-154 MED-01) |
| 19 | `0019_approvals` (0.7.9) | approvals: `last_approval_seq` on documents (the highest approval number given, 0 for none) and `approvals` (each record as its file says, with the note and the SHA-256 of the file), rebuilt by `reindex`. Approvals from before 0.7.9 are not added |
| 20 | `0020_answers` (0.7.10) | questions and answers: `questions` (each question of each live file), `answer_sets` (each set of answers as its comment's file says) and `last_answers_seq` on documents (how many times answers were sent or revoked), rebuilt by `reindex`; and `unsent_answers`, what each person answered and has not sent, which is nowhere else. No document asked questions before 0.7.10, so the upgrade does not rebuild the index |

The index (documents, files, revisions, search, comments, approvals, questions, sent answers and links in text) is rebuilt from the history whenever it was built by a build with another index layout: 0.4.0 and 0.7.2 change the layout, so the first `serve` of each runs `reindex` once, before the server listens.

Only SHA-256 hashes of API keys, admin tokens, device credentials, session tokens and setup tickets are stored, and only Argon2id hashes of passwords. Text typed as a user name in a failed sign-in is not stored. TOTP secrets are stored as they are, because checking a code needs them, so the state directory is kept private: `init` creates it with mode `0700`, and the database and its `-wal` and `-shm` files are `0600`. Every start (and `init`) tightens a state directory or database that group or other can read, logging each change; if it cannot (for example, the files belong to another account), it logs the `chmod` to run and carries on. The vault keeps its own permissions.

### Backups

`joedocs backup FILE.tgz` writes a gzip-compressed tar archive, format 1:

| Entry | What it is |
| --- | --- |
| `manifest.json` | `format` (1), `joedocs_version`, `schema_version` (the database's `PRAGMA user_version`), `created_at` (UTC), `history_head` (the history's latest commit), `documents` (live documents), and `vault` and `state_dir`, where they were (for information only). |
| `state/joedocs.db` | A copy of the database made with SQLite `VACUUM INTO`. It holds key and password hashes and TOTP secrets, so the archive is written `0600`. |
| `state/history.git/` | The history repository. |
| `content/` | Every regular file and directory of the vault, including `INDEX.md` files and dot folders such as `.obsidian`. Symlinks are left out and reported. |

Answers that a person has not sent yet are in the database only, so a backup has them and the vault does not. The lock file is not included. The snapshot is taken under the write lock, so it never holds half of a change, and is staged in a `0700` directory inside the state directory before it is compressed. `joedocs backup --restore` reads the same format and creates the state directory `0700`.

### History

The history is a git repository at `<storage.state_dir>/history.git` whose work tree is the vault. Each revision is one commit, authored by the API key name, with trailers:

```text
Update JD-42: tighten FTS grammar

JoeDocs-Document: JD-42
JoeDocs-Revision: 4
JoeDocs-Action: update
JoeDocs-Client: claude-code
```

Actions are `create`, `update`, `edit`, `append`, `front_matter`, `rename`, `move`, `restore`, `archive`, `unarchive` and, for multi-file documents, `create_file`, `write_files`, `archive_file`, `convert` (by the administrator's `document convert`, by `document convert --all` or `serve` converting every single-file document from before 0.7.0, by `archive restore` bringing one back, or before `new_document_file` or `write_document_files` adds files to a single-file document), and the administrator's `move_file` and `restore_file`. From 0.7.4 a commit that creates a file of a multi-file document with an API key adds `JoeDocs-File-Created-Key: <path>.md` for that file, and `reindex` takes the file's `created_by_key` from its text at that commit, so a value a client wrote is never read as the server's; 0.7.3's `reindex` refuses the trailer. A `move_file` commit names the file's old path in `JoeDocs-File` and adds `JoeDocs-Target-Document`, `JoeDocs-Target-Revision` and `JoeDocs-Target-File` for the document it moved to; it is a revision of both documents. A rename with `rewrite_links` is one `rename` commit that also rewrites the wiki links to the old title in the project's other live documents: it adds `JoeDocs-Relinked: <ID> <revision>` for each document it rewrote, and for a multi-file one `JoeDocs-Relinked-File: <ID> <path>.md` for each file it rewrote (the main file under its own name). Each such document gets one revision with the action `relink` and the summary "Rewrite links to renamed <ID>". From 0.7.7 a file's rename does the same for the quick links to the file: the other files it rewrites in the file's own document are named by `JoeDocs-File`, as part of the `rename` revision, and each other document by `JoeDocs-Relinked`. The links a move rewrites (`document move-file --rewrite-links`, 0.7.7) are a second commit right after the `move_file` one, recorded with it or not at all; links in the moved file's own text are part of the move. That commit has the action `relink` and the subject "Rewrite links to a file moved from <ID>". It names its first document (the one the file left, when it had links) and that document's files by the usual trailers, and each other document by `JoeDocs-Relinked` and `JoeDocs-Relinked-File`; each gets one `relink` revision with that summary. `reindex` from 0.5.7 replays all these commits (before 0.7.7 it gives the other documents of a move the summary of a rename); see `docs/upgrading.md` for older builds. A change to one file of a multi-file document keeps the action of the tool that made it (`update`, `edit`, `append`, `front_matter`, `rename`). A commit of a multi-file document also names every file it adds, changes or removes in a `JoeDocs-File` trailer: its path inside the folder with `.md`, the main file under its own name. A renamed file's `JoeDocs-File` is followed by `JoeDocs-File-From` with its old path. When the document is renamed or moved, only the main file is named (with `JoeDocs-File-From`): the other files move with the folder unchanged. Commits of single-file documents have none.

A **key rename** (`front-matter rename`, 0.7.0) is one commit, with the subject "Rename front matter key OLD to NEW in project P" and the client trailer, that adds `JoeDocs-Key-Renamed: <ID> <revision>` for each document it changed, each of which gets one `front_matter` revision with that summary; the commit's paths under a multi-file document's folder are its files. **Converting every single-file document** (`document convert --all`, or `serve` at the upgrade to 0.7.0) is one commit, "Convert N single-file documents to multi-file", with the client trailer and, for each document, `JoeDocs-Converted: <ID> <revision>` followed by `JoeDocs-Converted-Path: <the main file's new path>`; each document gets one `convert` revision with that summary. `reindex` from 0.7.0 replays both; an older `reindex` refuses them as a newer JoeDocs's. A **key fix** (`front-matter check --fix`, 0.7.1) is one commit per project, with the subject "Fix front matter keys in project P" and the client trailer, that adds `JoeDocs-Keys-Fixed: <ID> <revision>` for each document it changed, each of which gets one `front_matter` revision with that summary, as a key rename does. `reindex` from 0.7.1 replays it; 0.7.0's refuses it as a newer JoeDocs's. From 0.7.1, every commit that stamps a document's [approval provenance](#front-matter) (its creation, and every write that changes its main file's `status`: an update, a front matter change, a restore, the web interface's Change status) adds `JoeDocs-Status-Changed: <ID>`. `reindex` takes `status_changed_at` and `status_changed_by` from the main file at the document's latest revision whose commit has that trailer, and leaves them empty when none has, whatever the file holds, so a same-named key from before 0.7.1 is never taken for provenance; a trailer naming another document than the commit's is refused. 0.7.0's `reindex` refuses such a history as a newer JoeDocs's.

A **comment** (0.7.2) is one commit per change, with no document revision, authored by the key's or user's name: adding one has the subject "Comment JD-89-12 on JD-89", with the trailers `JoeDocs-Comment: JD-89-12`, `JoeDocs-Comment-Action: add` and the client trailer, and no `JoeDocs-Document` or `JoeDocs-Revision`. An edit is "Edit comment JD-89-12" (action `edit`), a removal "Remove comment JD-89-12: <reason>" (action `remove`, deleting the file) and a restore "Restore comment JD-89-12" (action `restore`, adding it back as it was), each with the same trailers. From 0.7.10, answers to questions are added like any comment, and what happens to them is one commit each: "Accepted the answers in JD-89-12" (action `accept`), "Returned ..." (`return`) and "Revoked ..." (`revoke`). 0.7.9's `reindex` refuses these three actions. `git log --grep 'JoeDocs-Comment: JD-89-'` finds a document's comments. 0.7.1 refuses a history with these trailers as a newer JoeDocs's.

An **approval** (0.7.9) is one commit too, with no document revision, that adds one file: "Approve JD-42 revision 7 (JD-42-A3)", with the file's path after the document's ID when it is not the main file, and ", recorded by an API key" when a key made it. A withdrawal is "Withdraw JD-42-A3 (JD-42-A4)". Both have the trailer `JoeDocs-Approval: JD-42-A3`, naming the record, and the client trailer. `git log --grep 'JoeDocs-Approval: JD-42-'` finds a document's records. 0.7.8 refuses a history with this trailer as a newer JoeDocs's.

A change to a [project file](#project-files) is one commit of that one file, authored by the API key name, with only two trailers, the project revision and the client, and no `JoeDocs-Document` or `JoeDocs-Action` (so `reindex` from any release skips it, and 0.6.1 reads a 0.6.2 history unchanged):

```text
Update AGENTS.md of joedocs

JoeDocs-Revision: 3
JoeDocs-Client: claude-code
```

A project's `.joedocs.toml` is written the same way. The server's key file, `.joedocs.toml` at the vault root, is one commit of that file with the same two trailers, its own revision in `JoeDocs-Revision` (0.7.0).

Inspect it with plain git, for example `git --git-dir <state_dir>/history.git log --format='%ad %an | %s'`.
