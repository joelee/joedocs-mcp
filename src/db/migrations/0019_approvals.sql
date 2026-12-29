-- 0.7.9 (JD-173 D-15): approvals of documents and their files. An approval,
-- and the withdrawal of one, is a file of its own,
-- `<folder>/~approvals/<n>.md`, written in a commit with no document
-- revision and never changed. This table indexes them, and `reindex`
-- rebuilds it from the history.
--
-- Approvals from before 0.7.9 are not here: they are only in the front
-- matter that recorded them.

-- The highest approval number a document has given.
ALTER TABLE documents ADD COLUMN last_approval_seq INTEGER NOT NULL DEFAULT 0;

-- One row per record. An `approve` record names what was approved: the
-- file (NULL for the main file), its revision, that revision's commit and
-- the SHA-256 of its text without front matter. `follows` is the number of
-- the user's approval that a key's record repeats in the document; a
-- `withdraw` record has only `withdraws`, the number it withdraws. The
-- author is matched by `author_key` or `author_user`, never by name.
CREATE TABLE approvals (
    document_id     TEXT NOT NULL REFERENCES documents (id),
    number          INTEGER NOT NULL,
    action          TEXT NOT NULL CHECK (action IN ('approve', 'withdraw')),
    file            TEXT,
    revision        INTEGER,
    commit_id       TEXT,
    text_sha256     TEXT,
    request         TEXT,
    stated_approver TEXT,
    stated_in       TEXT,
    follows         INTEGER,
    withdraws       INTEGER,
    author          TEXT NOT NULL,
    author_key      TEXT,
    author_user     TEXT,
    client          TEXT NOT NULL,
    role            TEXT,
    verified        TEXT,
    created_at      TEXT NOT NULL,
    note            TEXT NOT NULL,
    content_sha256  BLOB NOT NULL,
    PRIMARY KEY (document_id, number)
) STRICT;
