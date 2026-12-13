-- 0.7.1 (JD-128 D-04): approval provenance. When a document's main-file
-- status last changed (or it was created), and by whom: the API key's name
-- or the signed-in user's. The server writes the same values to the main
-- file as `status_changed` and `status_changed_by`.
--
-- Documents from before 0.7.1 have neither until their next status change.

ALTER TABLE documents ADD COLUMN status_changed_at TEXT;
ALTER TABLE documents ADD COLUMN status_changed_by TEXT;
