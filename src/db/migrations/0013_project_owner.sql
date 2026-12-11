-- 0.7.0 (JD-124 D-10): a project's owner, a user, set by an administrator.
--
-- Users are never deleted (a removed user keeps its row, so its name is
-- never reused), so the reference always holds. Empty until set.

ALTER TABLE projects ADD COLUMN owner_id TEXT REFERENCES users (id);
