-- 0.7.2 (JD-138 D-03, D-13, D-15): the links in documents' text, and each
-- sub-file's first heading. Both are index data: written with every write
-- that changes a live file's body or a comment, and rebuilt by `reindex`,
-- which 0.7.2's first start runs once (INDEX_FORMAT 3) to fill them.

-- The first level-1 heading of a live sub-file, as plain text, for the
-- label of a quick link to it; NULL when it has none.
ALTER TABLE document_files ADD COLUMN heading TEXT;

-- One row per link in the text of a live file or a live comment. The
-- source is the document, and the sub-file (`file_id`) or the comment
-- (`comment_id`, its `comments` row) holding the link; both NULL for the
-- main file. `kind` is `wiki` (a wiki link or embed: `target` is its page
-- name, resolved when read), `id` (a bare document ID) or `quick` (a
-- quick link). An ID or quick link names its document in
-- `target_document`; a quick link to a sub-file keeps its path or short
-- form, as written, in `target_file`.
CREATE TABLE doc_links (
    id              INTEGER PRIMARY KEY,
    document_id     TEXT NOT NULL,
    file_id         INTEGER,
    comment_id      INTEGER,
    kind            TEXT NOT NULL CHECK (kind IN ('wiki', 'id', 'quick')),
    target          TEXT NOT NULL COLLATE NOCASE,
    target_document TEXT,
    target_file     TEXT
) STRICT;

CREATE INDEX doc_links_target_document ON doc_links (target_document);
CREATE INDEX doc_links_target ON doc_links (target);
CREATE INDEX doc_links_source ON doc_links (document_id);
CREATE INDEX doc_links_file ON doc_links (file_id) WHERE file_id IS NOT NULL;
CREATE INDEX doc_links_comment ON doc_links (comment_id) WHERE comment_id IS NOT NULL;
