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

`title:` and `body:` (in any case) apply to the word or quoted phrase written right after them, with no space, and combine with `-`, `*` and `OR` (`title:a OR body:b`). Written with nothing after them (`title:` or `title: word`), they are dropped, and the word after a space is searched everywhere. Any other `word:` is searched as text. No query is a syntax error: an unclosed quote runs to the end, and terms with no letter or digit are ignored. A query of exclusions only is rejected. Snippets mark matches between `«` and `»`.

**A document ID in the web interface's search box** (0.7.3) may leave out its dash: text matching `^([a-z]{2,4})-?([0-9]+)$`, in any case, is read as the ID `KEY-N`, the letters upper-cased, so `jd123` is `JD-123` and `jDd-4566` is `JDD-4566`. The top bar then opens that document, the Search page lists it first and the suggestions offer it, as for a typed `JD-123`. When it names no document you can see, the text is searched as words, as before, so `mp3` still finds `mp3`. `search_documents` and `joedocs search` are unchanged.

**Filters** are an object keyed by front matter key, all of which must hold. A plain value means equals. Otherwise give an object of operators:

| Operator | Example |
| --- | --- |
| `eq`, `ne` | `{"status": {"ne": "done"}}` |
| `in` | `{"status": {"in": ["draft", "review"]}}` |
| `contains` | `{"tags": {"contains": "security"}}` (for lists) |
| `gt`, `gte`, `lt`, `lte` | `{"updated": {"gte": "2026-10-01"}}`, `{"priority": {"lte": 2}}` |
| `exists` | `{"approved_by": {"exists": true}}` |

Every key works the same way, server keys and custom keys alike. Text compares ignoring case, numbers compare as numbers, and dates compare as text, so RFC 3339 prefixes such as `2026-10-01` work. Without a `query`, results are newest first.

**Multi-file documents.** Each file of a multi-file document is searched on its own, ranked in the same list as main files: its path (and `aliases`) counts as its title. A hit on such a file carries `file`, and its snippet comes from that file; `filters` apply to the front matter of the file that matched, so `{"status": "planned"}` finds backlog items by their own status. `document_id` restricts the search to one document's files, its main file included. Archived files and archived documents are left out.

**Comments** (0.7.2). With `include_comments: true` and a `query`, `search_documents` also searches the live comments of the documents it searches, and merges their hits with the files' by score: `total` and paging cover both. A comment hit carries `comment`, the comment's ID, and a snippet of the comment; `type`, `filters`, `document_id` and the project apply to the comment's document, through its main file's front matter. A comment has no title, so `title:` terms never match one: they are left out of the comment search (an `OR` group keeps its other terms, and a `-title:` exclusion is ignored there), and a query with a group of only `title:` terms (such as `title:plan` or `title:plan cache`) finds documents only. Removed comments, and the comments of archived documents, are never found. Without `include_comments` (the default), or without a `query`, comments are not searched. The CLI's `search`, the admin API's search, the web Search page and the top bar's suggestions do not search comments.
