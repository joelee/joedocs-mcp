-- 0.6.8 (JD-112): the title index for the top bar's suggestions.
--
-- `doc_titles` holds the same rows as `doc_fts` (the same rowids, for
-- main files and sub-files alike) and the same title text (a document's
-- title and aliases, a sub-file's path and aliases), without stemming, so
-- half-typed words match by prefix: `deliv` finds "Delivery", which the
-- Porter stemmer indexes as `deliveri`. The 2- and 3-character prefix
-- indexes serve the first letters typed. `doc_title_terms` lists its words
-- with how many rows hold each, for close matches. Every write that changes
-- `doc_fts` changes `doc_titles` in the same transaction (db::search).
--
-- `doc_fts` stores its title column, so the new table is filled from it
-- here and no reindex is needed.

CREATE VIRTUAL TABLE doc_titles USING fts5 (
    title,
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);
INSERT INTO doc_titles (rowid, title) SELECT rowid, title FROM doc_fts;
CREATE VIRTUAL TABLE doc_title_terms USING fts5vocab (doc_titles, 'row');
