-- 0.6.0 (JD-84): marks a signed-in user puts on documents, private to them.
-- `starred` is the first mark; a new one needs no migration. A mark is not
-- part of the document: it never enters the front matter, the history or
-- the search index, and `reindex` keeps it (document IDs never change, and
-- an archived document keeps its marks for when it is restored).

CREATE TABLE user_marks (
    user_id     TEXT NOT NULL REFERENCES users (id),
    document_id TEXT NOT NULL,
    mark        TEXT NOT NULL,
    set_at      TEXT NOT NULL,
    PRIMARY KEY (user_id, mark, document_id)
) STRICT, WITHOUT ROWID;
