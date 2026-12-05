-- 0.6.3 (JD-100): a signed-in user's web interface settings, one JSON
-- object per user. 0.6.3 keeps project sets in it (`project_sets`,
-- `active_project_set`); later settings (0.6.4's `theme`) need no
-- migration. Every save changes one path with `json_set` or `json_remove`,
-- so keys a build does not know are kept. Existing users get `{}`, which
-- means every default, so no row is rewritten. The keys are internal to the
-- web interface: the field is never in the admin API, MCP or the CLI.

ALTER TABLE users ADD COLUMN web_ui_config TEXT NOT NULL DEFAULT '{}'
    CHECK (json_valid(web_ui_config));
