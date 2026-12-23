-- 0.7.4 (JD-154 MED-01, JD-153 AMD01-D-03): the API key ID that created a
-- sub-file, as the server recorded it. A file's `created_by_key` comes only
-- from here, never from the file's text, which 0.7.3 let a client write.
-- The commit that creates a file with an API key names it in a
-- `JoeDocs-File-Created-Key` trailer, so a rebuilt index fills it again.
--
-- Files from before 0.7.4 have none.

ALTER TABLE document_files ADD COLUMN created_by_key TEXT;
