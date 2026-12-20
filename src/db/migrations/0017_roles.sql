-- 0.7.3 (JD-148 REQ-01, REQ-17; JD-83 Q-54, Q-63; D-09): roles for people.
--
-- Each user has a global role, which covers every project; existing users
-- become global admins, so nothing changes until an admin says otherwise.
-- A project role, per user and project, overrides the global role on that
-- project (a global admin stays an admin everywhere). Roles never apply
-- over MCP: keys and their grants are unchanged.
--
-- Two columns for a future feature, empty and unused in 0.7.3: a user's
-- email address, and when it was confirmed (an RFC 3339 UTC time).
--
-- Nothing is dropped or rewritten. A removed user's rows stay, as the user
-- row does.

ALTER TABLE users ADD COLUMN role TEXT NOT NULL DEFAULT 'admin'
    CHECK (role IN ('admin', 'writer', 'reader', 'no_access'));
ALTER TABLE users ADD COLUMN email TEXT;
ALTER TABLE users ADD COLUMN email_validated_on TEXT;

CREATE TABLE project_roles (
    user_id    TEXT NOT NULL REFERENCES users (id),
    project_id INTEGER NOT NULL REFERENCES projects (id),
    role       TEXT NOT NULL
        CHECK (role IN ('admin', 'writer', 'comment_only', 'reader', 'no_access')),
    set_at     TEXT NOT NULL,
    set_by     TEXT NOT NULL,
    PRIMARY KEY (user_id, project_id)
) STRICT;

CREATE INDEX project_roles_project ON project_roles (project_id);
