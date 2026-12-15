-- 0.7.2 (JD-137 D-01): comments on documents. A comment is a file of its
-- own, `<folder>/~comments/<n>.md`, written in a commit with no document
-- revision; these tables index them, and `reindex` rebuilds them from the
-- history.

-- The highest comment number a document has given, removed comments
-- included, so a number is never given twice (D-22).
ALTER TABLE documents ADD COLUMN last_comment_seq INTEGER NOT NULL DEFAULT 0;

-- One row per comment, live or removed. `number` counts from 1 per
-- document; `reply_to` is the number of the comment it answers. The author
-- is matched by `author_key` (an API key's ID) or `author_user` (a user's
-- ID), never by name.
CREATE TABLE comments (
    id             INTEGER PRIMARY KEY,
    document_id    TEXT NOT NULL REFERENCES documents (id),
    number         INTEGER NOT NULL,
    reply_to       INTEGER,
    author         TEXT NOT NULL,
    author_key     TEXT,
    author_user    TEXT,
    client         TEXT NOT NULL,
    created_at     TEXT NOT NULL,
    edited_at      TEXT,
    edited_by      TEXT,
    content_sha256 BLOB NOT NULL,
    removed_at     TEXT,
    removed_by     TEXT,
    removed_reason TEXT,
    UNIQUE (document_id, number)
) STRICT;

-- The text of live comments. The rowid is the `comments` row ID.
CREATE VIRTUAL TABLE comment_fts USING fts5 (
    body,
    tokenize = 'porter unicode61 remove_diacritics 2'
);
