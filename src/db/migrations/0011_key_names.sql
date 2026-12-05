-- 0.6.4 (JD-102): renaming API keys, and a page for each key.
--
-- `key_names` keeps every name a key has given up, so a name is never used
-- again: a new key, or a rename, may not take a name any key holds or has
-- held (D-01). The token holds the key's ID, never its name, so a rename
-- breaks no client; names already written into front matter, history
-- commits, the index and the audit log keep the name they were written
-- with.
--
-- `audit_log.target_key_id` names the key an admin action (grant, ungrant,
-- rotate, revoke, rename) was done to, so a key's page can list them
-- beside the key's own calls (D-02). Earlier entries and every other entry
-- leave it empty. The two indexes serve a key's page, which reads its
-- newest entries by either column.

CREATE TABLE key_names (
    name       TEXT PRIMARY KEY,
    api_key_id TEXT NOT NULL REFERENCES api_keys(id),
    retired_at TEXT NOT NULL
) STRICT;

CREATE INDEX key_names_key ON key_names (api_key_id);

ALTER TABLE audit_log ADD COLUMN target_key_id TEXT;

CREATE INDEX audit_log_key_at ON audit_log (api_key_id, at);
CREATE INDEX audit_log_target_at ON audit_log (target_key_id, at);
