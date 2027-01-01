# Search

`search_documents` takes a text `query`, front matter `filters`, or both.

**Query.** Words match titles, aliases and bodies, ignoring case, accents and word endings (`plans` matches `plan`). Title matches rank above body matches.

| Syntax | Matches |
| --- | --- |
| `rate limit` | documents with both words |
| `"rate limit"` | the words in that order |
| `-redis` | excludes documents with the word |
| `auth*` | words starting with `auth` |
| `redis OR valkey` | either word |
| `title:rollout` | the word in titles and aliases (a sub-file's path) only; also `title:"rate limit"` and `title:deliv*` |
| `body:redis` | the word in the text only; `-body:redis` excludes documents with it there |
| `type:plans` | documents of that type (0.7.8, [below](#filters-in-the-text)); also `status:`, `project:` and `tag:` |
| `((JD-42))` | what links to JD-42 (0.7.7, [below](#quick-links)); `-((JD-42))` leaves it out |

`title:` and `body:` (in any case) apply to the word or quoted phrase written right after them, with no space, and combine with `-`, `*` and `OR` (`title:a OR body:b`). Written with nothing after them (`title:` or `title: word`), they are dropped, and the word after a space is searched everywhere. Any other `word:` is searched as text. No query is a syntax error, apart from an [unknown value or a mixed `OR`](#filters-in-the-text) in a filter: an unclosed quote runs to the end, and terms with no letter or digit are ignored. A query that only leaves out words or links is rejected. Snippets mark matches between `«` and `»`.

### Filters in the text

From 0.7.8 four prefixes narrow a search from its text, in `search_documents`, `joedocs search`, the admin API and the web interface. Until 0.7.7 they were searched as words; in quotes, `"type:plans"`, they still are.

| Prefix | Narrows to |
| --- | --- |
| `type:plans` | documents of that type |
| `status:approved` | files with that `status` |
| `project:joedocs` | documents of that project, by its name |
| `tag:security` or `tags:security` | files with that tag |

| You write | It means |
| --- | --- |
| `type:plans cache` | "cache" in plans |
| `type:plans,issues`, `type:plans type:issues` or `type:plans OR type:issues` | plans or issues |
| `type:plans status:approved` | approved plans: different prefixes must all hold |
| `tag:api tag:mcp` | files with either tag, not only those with both |
| `-type:plans,ideas` | neither plans nor ideas |
| `-status:done` | all but the done, files without a status included |
| `type:`, `type: plans`, `title:type:plans` | the words, as before |

- The value comes right after the colon, runs to the next space or quote mark, and may be in any case. An empty value (`type:plans,`) is ignored.
- `status:` and `tag:` look at the front matter of the file that matched, so a sub-file is found by its own. `tag:web` does not match the tag `web/ui`, nor `#web` in the text.
- Filters in the text apply **together with** `type`, `project` and `filters`, or the web interface's controls: they only ever narrow. `type:plans` in the query with `type: "ideas"` beside it finds nothing.
- Filters need no words beside them. On their own they list the newest first, with no score or snippet, as `filters` does.
- An unknown type, status or project is refused with the allowed values, and the closest one when there is one: `no type "plan"; did you mean plans? Types: home, plans, …`. A project you may not read is refused like one that does not exist. An unknown tag finds nothing, but one no tag could be, such as `tag:v0.7`, is refused.
- `OR` joins filters with the same prefix only. `cache OR type:plans` is refused, with what to write instead.
- Each value counts towards the 64 terms of a query.

On the command line, put `--` before a query with a filter that starts with `-`: `joedocs search -- cache -status:done`.

For an agent, `type`, `project` and `filters` say the same with less to go wrong, and work on every front matter key. In the web interface, the top bar's suggestions keep to the filters, and the Search page says what the text narrowed and hints while a filter is typed (Suggestions, and Filters typed in Words, in [Admin web interface](admin-web-interface.md)).

### Quick links

From 0.7.7 a [quick link](documents.md#quick-links) in the query means "what links to this", in `search_documents`, `joedocs search`, the admin API and the web interface. Until 0.7.6 `((JD-137))` found documents with the words `jd` and `137`; `"JD-137"` still does.

| Query | Finds |
| --- | --- |
| `((JD-137))` | every document and file that links to JD-137 |
| `((JD-137)) cache` | those that link to it and also contain "cache" |
| `((JD-137/AMD01))` | those that link to that file |
| `((JD-137)) ((JD-88))` | those that link to both |
| `-((JD-137)) cache` | those with "cache" that do not link to it |

- **Links to** means what the [link map](admin-web-interface.md) counts: a front matter value naming the document, a wiki link to its title, its bare ID, or a quick link, in a live file of another live document. A document's own files do not count as linking to it, so `-((JD-137)) cache` can find JD-137 itself. Only a quick link can name a file, so only quick links count for one; a short form counts as the file it names now.
- The index records which document and file a link names, not which revision, comment, approval or heading. So `((JD-137r61))`, `((JD-137-4))`, `((JD-137-A3))` (0.7.9) and `((JD-137#Scope))` find what links to the document, and `((JD-137r61/AMD01#Scope))` what links to the file.
- **`target`** in the answer says what the query's first quick link names (one to find goes before one to leave out): `document_id` and `title`, with `file`, `revision`, `comment` or `approval` (`JD-137-A3`; 0.7.9) when the link names one; or `missing`, the reason it names nothing, such as "No document JD-999", "JD-137 is archived" or "JD-137 has no file AMD09". The target is not among the hits, and a heading is not checked. `joedocs search` prints it on a line above the table.
- A link that names nothing still finds the text that writes it. A document you may not read is like one that does not exist: `target` says "No document SE-1", and only the text that writes its ID is found, never a wiki link to its title, so a search tells nothing about it.
- The key, and an approval's `A`, may be in any case (`((jd-137))`, `((jd-137-a3))`). The link is read as one term, before quotes and spaces, so a file's name or a heading may hold them. In quotes, right after `title:` or `body:`, next to an `OR`, or when it is not a whole quick link, it is searched as words.
- Without words to find, results are newest first with no score or snippet, as with `filters` alone.

**In the web interface** a quick link on its own also opens what it names:

| You type | You get |
| --- | --- |
| `((JD-137))` in the top bar, then Enter | the document opens, as for `JD-137` |
| `((JD-137r61))`, `((JD-137-4))`, `((JD-137-A3))`, `((JD-137/AMD01))` or `((JD-137#Scope))` in the top bar, then Enter | that revision, comment, approval, file or heading opens |
| `((JD-137))` in the top bar, then "What links to '((JD-137))'", the last suggestion | the Search page, with JD-137 first, then what links to it |
| `((JD-137))` on the Search page | the same list, as you type |

- Both boxes add the `))` when you type `((`, with the cursor between, so `((JD-137` and Enter is enough.
- The suggestions offer what the link names first, when its document is in your active project set. With other words in the box they are only documents that link to it (for `-((JD-137))`, only those that do not).
- A link that names nothing opens nothing: the Search page says why, and searches as above. One to an archived document points to the Archive.
- A document outside your active project set still opens, and is listed by the link as you wrote it, without its title.
- An address of the Search page with more than `q` lists rather than opens, so a page of results can be reloaded, shared and gone back to.

**A document ID in the web interface's search box** (0.7.3) may leave out its dash: text matching `^([a-z]{2,4})-?([0-9]+)$`, in any case, is read as the ID `KEY-N`, the letters upper-cased, so `jd123` is `JD-123` and `jDd-4566` is `JDD-4566`. The top bar then opens that document, the Search page lists it first and the suggestions offer it, as for a typed `JD-123`. When it names no document you can see, the text is searched as words, as before, so `mp3` still finds `mp3`. `search_documents` and `joedocs search` do not read a bare ID this way; to ask about a document there, write a [quick link](#quick-links).

**`filters`** is an object keyed by front matter key, all of which must hold. A plain value means equals. Otherwise give an object of operators:

| Operator | Example |
| --- | --- |
| `eq`, `ne` | `{"status": {"ne": "done"}}` |
| `in` | `{"status": {"in": ["draft", "review"]}}` |
| `contains` | `{"tags": {"contains": "security"}}` (for lists) |
| `gt`, `gte`, `lt`, `lte` | `{"updated": {"gte": "2026-10-01"}}`, `{"priority": {"lte": 2}}` |
| `exists` | `{"approved_by": {"exists": true}}` |

Every key works the same way, server keys and custom keys alike. Text compares ignoring case, numbers compare as numbers, and dates compare as text, so RFC 3339 prefixes such as `2026-10-01` work. Without a `query`, results are newest first.

**Multi-file documents.** Each file of a multi-file document is searched on its own, ranked in the same list as main files: its path (and `aliases`) counts as its title. A hit on such a file carries `file`, and its snippet comes from that file; `filters` apply to the front matter of the file that matched, so `{"status": "planned"}` finds backlog items by their own status. `document_id` restricts the search to one document's files, its main file included. Archived files and archived documents are left out.

**Comments** (0.7.2). With `include_comments: true` and a `query`, `search_documents` also searches the live comments of the documents it searches, and merges their hits with the files' by score (newest first when the query has only quick links): `total` and paging cover both. A [quick link](#quick-links) in the query finds the comments that link to what it names, even with no other word, but not the document's own comments. A comment that holds a person's [answers](documents.md#answers) is found by its questions and answers (0.7.10). A comment hit carries `comment`, the comment's ID, and a snippet of the comment; `type`, `filters`, `document_id` and the project apply to the comment's document, through its main file's front matter. A comment has no title, so `title:` terms never match one: they are left out of the comment search (an `OR` group keeps its other terms, and a `-title:` exclusion is ignored there), and a query with a group of only `title:` terms (such as `title:plan` or `title:plan cache`) finds documents only. Removed comments, and the comments of archived documents, are never found. Without `include_comments` (the default), or without a `query`, comments are not searched. Nor are they when the query has only [filters](#filters-in-the-text); with words beside them, the filters apply to the comment's document as `filters` does. The CLI's `search`, the admin API's search, the web Search page and the top bar's suggestions do not search comments.

**Approvals** (0.7.9) are not searched, their notes included: [`list_approvals`](mcp-tools.md#approvals) and a document's Approvals tab show them, and a [quick link](#quick-links) such as `((JD-137-A3))` opens one. A file that asks for one is found by its key, with `filters: {"approval_requested": {"exists": true}}`.
