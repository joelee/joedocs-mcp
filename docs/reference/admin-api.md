# Admin API

With `[admin] enabled = true`, `joedocs serve` also serves a JSON API under `/admin/v1/`, the one client mode uses. It is never part of the MCP endpoint, and when `admin.enabled` is off every `/admin/v1/` path answers `404`. Requests must pass the `server.allowed_hosts` check, and requests with an `Origin` outside `server.allowed_origins` get `403`.

Every request but the two sign-in routes carries `Authorization: Bearer` and a credential: a user's device credential (`jdd_...`, from `auth/login`), or a deprecated admin token (`jda_...`, from `joedocs admin-token create`). Every route but sign-in and `POST /admin/v1/session` also carries `JoeDocs-Session:` and a session of that same credential (`jdu_...` for a device, `jds_...` for a token). Each request, refused or not, writes one row to the audit log with the tool `admin:<operation>` (`admin:unknown` for a path or method that is not a route), naming the user (`user_id`, `user_name`) for a user's call, and never a password, token, session, ticket or code; a refused sign-in names the user only when the name is an existing user's. Request bodies are limited to 64 KiB.

Replies to requests with an admin token carry `Deprecation: @1794441600` and `Link: <https://github.com/joelee/joedocs-mcp/blob/main/docs/upgrading.md>; rel="deprecation"` (RFC 9745). With `admin.token_login = false`, every request with an admin token is refused `401 unauthorized`.

**Users.** A sign-in sends `{"user", "password", "code", "device"}` to `POST /admin/v1/auth/login`. For a user who can sign in, it returns `{"session", "expires_at", "user", "name", "device": {"name", "credential"}}`; the device credential is shown only here, and later sessions come from `POST /admin/v1/session` with that credential and `{"code"}`. For a user with a one-time password, the reply is `{"user", "setup": {"ticket", "expires_at", "totp"}}` instead, and no session: `totp` is `{"secret", "uri"}` when an authenticator is to be set up (the password alone is enough to start that), or `null` when only a new password is due (after `reset-password`; the code is then required). `POST /admin/v1/auth/setup` with `{"ticket", "code", "password", "device"}` confirms the authenticator, sets the password and returns the session reply. A ticket lasts 10 minutes and is used once. Passwords and codes go only in request bodies.

| Route | Operation | Body or query | Reply |
| --- | --- | --- | --- |
| `POST /admin/v1/auth/login` | `auth.login` | `{"user", "password", "code"?, "device"?}`, no bearer | a session and device, or a setup ticket (above) |
| `POST /admin/v1/auth/setup` | `auth.setup` | `{"ticket", "code"?, "password", "device"?}`, no bearer | a session and device |
| `POST /admin/v1/session` | `session.create` | `{"code": "123456"}` | `{"session", "expires_at", "name"}`; with a device credential, also `"user"` |
| `DELETE /admin/v1/session` | `session.delete` | | `204` |
| `GET /admin/v1/status` | `status` | | the `joedocs status` report as JSON |
| `GET /admin/v1/me` | `me.status` | users only | `{"user", "device", "expires_at", "totp_enrolled_at", "last_login_at"}` |
| `POST /admin/v1/me/password` | `me.password` | `{"password", "code", "new_password"}`, users only | `{"output"}`; the user's other devices and sessions end |
| `GET /admin/v1/me/devices` | `devices.list` | users only | `{"output"}` |
| `POST /admin/v1/me/devices/{name}/revoke` | `devices.revoke` | users only | `{"output"}` |
| `GET /admin/v1/users` | `users.list` | users only | `{"output"}` |
| `POST /admin/v1/users` | `users.create` | `{"name"}`, users only; creates a global admin. A body with `role` is refused (`400`): send it to `users/{name}/create` | `{"output"}`, ending with the one-time password |
| `POST /admin/v1/users/{name}/create` | `users.create` | `{"role"}`, users only (0.7.3); `role` must be a global role's name, and anything else (missing, null, a number, a list, unknown text) is refused (`400`) and creates nobody. `joedocs user create --role` calls this route, so a server older than 0.7.3 answers `404` and creates nobody | `{"output"}`, ending with the one-time password |
| `POST /admin/v1/users/{name}/role` | `users.role` | `{"role"}`, users only (0.7.3); `role` must be a global role's name, as for `create` | `{"output"}`, as `user role` (with the project roles it cleared); leaving no active global admin is refused (`400`), and so is the caller's own name (`400`): another admin sets it |
| `POST /admin/v1/users/{name}/email` | `users.email` | `{"email": "a@example.com"}` sets it, `{"email": null}` clears it, users only (0.7.3); any other body is refused (`400`), as is an address `user email` refuses | `{"output"}`, as `user email` |
| `POST /admin/v1/users/{name}/disable`, `enable`, `unlock`, `reset-password`, `reset-totp` | `users.disable`, `users.enable`, `users.unlock`, `users.reset_password`, `users.reset_totp` | users only | `{"output"}`; the resets end with the one-time password. The last user who can sign in cannot be disabled or reset here (`400`), nor can the last active global admin be reset (0.7.3, `400`): run `joedocs user reset-password` or `reset-totp` on the server instead. A user cannot `disable` themselves or `reset-totp` their own authenticator (0.7.3, `400`): another admin does it; their own `reset-password` is allowed |
| `GET /admin/v1/projects` | `projects.list` | | `{"output"}` |
| `POST /admin/v1/projects` | `projects.add` | `{"name", "key", "title"?}` | `{"output"}` |
| `POST /admin/v1/projects/{name}/title` | `projects.title` | `{"title"}` | `{"output"}` |
| `GET /admin/v1/projects/{name}/roles` | `projects.roles` | (0.7.3) | `{"output"}`, as `project roles` |
| `POST /admin/v1/projects/{name}/roles` | `projects.role` | `{"user", "role"}`: a project role, or `null` to clear it (0.7.3) | `{"output"}`, as `project role`; a signed-in user's own name is refused (`400`): another admin sets it, and an admin token may |
| `GET /admin/v1/projects/{name}/keys` | `projects.keys` | `?available=true` (0.7.3) | `{"output"}`, as `project keys` |
| `POST /admin/v1/projects/{name}/fields` | `projects.fields` | `{"git_origin"?, "agent_profile"?, "owner"?}`: a string sets a field, `null` clears it, left out keeps it; any other key is refused | `{"output"}`, as `project set` (0.7.0) |
| `GET /admin/v1/front-matter/keys` | `front_matter.show` | `?type=TYPE` (required), `project`, `file` | `{"output", "short_forms"}`: the text as `front-matter show` (0.7.0), and the type's short forms for quick links, each with `pattern`, `form` and `file` (0.7.7) |
| `GET /admin/v1/front-matter`, `GET /admin/v1/projects/{name}/front-matter` | `front_matter.get` | | `{"output"}`: the server's or the project's key file, as `front-matter get` (0.7.0) |
| `PUT /admin/v1/front-matter`, `PUT /admin/v1/projects/{name}/front-matter` | `front_matter.put` | `{"content", "expected_revision", "summary"?}` | `{"output"}`, as `front-matter put` (0.7.0) |
| `POST /admin/v1/projects/{name}/front-matter/rename` | `front_matter.rename` | `{"old", "new"}` | `{"output"}`, as `front-matter rename` (0.7.0) |
| `GET /admin/v1/front-matter/check` | `front_matter.check` | `?project=NAME` (optional) | `{"output", "problems"}`, as `front-matter check` (0.7.1) |
| `POST /admin/v1/front-matter/fix` | `front_matter.fix` | `{"project"?}`: a project name, or left out or `null` for every project (`{}` fixes every project); an empty body, a repeated `project`, any other key, a `project` that is not a string or `null`, or a body that is not an object is refused with `400 invalid_argument`, fixing nothing | `{"output", "problems"}`, as `front-matter check --fix` (0.7.1) |
| `GET /admin/v1/keys` | `keys.list` | | `{"output"}` |
| `POST /admin/v1/keys` | `keys.create` | `{"name", "grants": ["project:read"]}` | `{"output"}`, ending with the token |
| `POST /admin/v1/keys/{name}/grants` | `keys.grant` | `{"grants": [...]}` | `{"output"}`: the key's grants; to someone who is not a global admin (0.7.3), only those on the projects they administer |
| `POST /admin/v1/keys/{name}/ungrant` | `keys.ungrant` | `{"projects": ["project"]}` | `{"output"}`, as `keys.grant` |
| `POST /admin/v1/keys/{name}/rotate` | `keys.rotate` | | `{"output"}`, ending with the token |
| `POST /admin/v1/keys/{name}/reactivate` | `keys.reactivate` | | `{"output"}`, ending with the token; a key that is not revoked is refused with `invalid_argument` |
| `POST /admin/v1/keys/{name}/revoke` | `keys.revoke` | | `{"output"}` |
| `POST /admin/v1/keys/{name}/rename` | `keys.rename` | `{"name": "new-name"}` | `{"output"}` (0.6.4) |
| `GET /admin/v1/archive` | `archive.list` | `?project=NAME&type=TYPE` | `{"output"}` |
| `POST /admin/v1/archive/{id}/restore` | `archive.restore` | | `{"output"}` |
| `POST /admin/v1/comments/{comment_id}/remove` | `comments.remove` | `{"reason": "..."}` | `{"output"}`, as `joedocs comment remove` prints (0.7.2); the audit entry names the comment's document. `409 conflict` for a comment that holds [answers](documents.md#answers) which are neither revoked nor outdated, or which were accepted (0.7.10) |
| `POST /admin/v1/comments/{comment_id}/restore` | `comments.restore` | | `{"output"}`, as `joedocs comment restore` prints (0.7.2); the audit entry names the comment's document |
| `GET /admin/v1/audit` | `audit.list` | `?since=TIME`, `until`, `key`, `tool`, `document`, `outcome`, `start`, `limit` | `{"items", "total", "next_start"}`, as `joedocs audit --json` prints (the call itself is audited after it answers) |
| `GET /admin/v1/check` | `check` | | `{"output", "problems"}` |
| `POST /admin/v1/reindex` | `reindex` | | `{"output"}` |
| `GET /admin/v1/documents` | `documents.list` | `?project=NAME` (required), `type`, `status`, `sort` (`updated_desc`, `updated_asc`, `created_desc`, `created_asc`, `title`), `start`, `limit` | the `list_documents` result: `{"items", "total", "next_start"}` |
| `POST /admin/v1/search` | `documents.search` | `{"project"?, "type"?, "query"?, "filters"?, "document_id"?, "start"?, "limit"?}`: no `project`, or `"*"`, searches every project; other fields are refused | the `search_documents` result: `{"items", "total", "next_start"}`, and `"target"` when the query has a [quick link](search.md#quick-links) (0.7.7), with `"approval"` for one to an approval (0.7.9). The query may hold [filters](search.md#filters-in-the-text) such as `type:plans` (0.7.8) |
| `GET /admin/v1/documents/{id}` | `documents.get` | `?version=N`, `?part=FILE` (percent-encoded), `?archive=true` | `{"markdown"}`, with `files` (each `{file, revision, updated}`) for a multi-file document; with `part`, that file's `{"markdown"}`; with `archive=true`, the document's files as a gzip tar (`application/gzip`) |
| `GET /admin/v1/documents/{id}/history` | `documents.history` | `?file=FILE`, `start`, `limit` | the `get_document_history` result: `{"document", "revisions", "total", "next_start"}` |
| `GET /admin/v1/documents/{id}/diff` | `documents.diff` | `?from=N` (required), `to`, `context`, `file` | the `diff_document` result: `{"document_id", "from", "to", "changed", "diff", "files"?}` |
| `POST /admin/v1/documents/{id}/convert` | `document.convert` | | `{"output"}` (one document; `convert --all` has no route) |
| `POST /admin/v1/documents/{id}/files/move` | `document.move_file` | `{"file", "to", "as", "rewrite_links"}` (`as` and `rewrite_links` optional) | `{"output"}`, as `document move-file` prints. `rewrite_links` (0.7.7; `true` or `false`, the default) also changes the quick links to the file, as `--rewrite-links` does: those in other files as one more revision (`relink`) of each document that had one, right after the move's. A signed-in user also needs `writer` on the project of the document `to` names (0.7.7; see Roles below) |
| `POST /admin/v1/documents/{id}/files/restore` | `document.restore_file` | `{"file", "version"}` | `{"output"}`, as `joedocs document restore-file` prints; a file renamed since gets its old name back (0.7.10) |
| `GET /admin/v1/backup` | `backup` | | the backup archive (`application/gzip`), with `JoeDocs-Documents` and `JoeDocs-Skipped-Links` headers |

Query values are percent-encoded. `output` is the text the same command prints on the server, and `problems` is the number of problems `check` found (it exits `1` when that is not `0`).

No route approves, withdraws or lists [approvals](documents.md#approvals) (0.7.9): a person answers a request in the [web interface](admin-web-interface.md), and an agent reads the records with [`list_approvals`](mcp-tools.md#approvals). The same holds for a document's [questions](documents.md#questions) (0.7.10): a person answers them in the web interface, and an agent reads the answers with `list_comments` and accepts or returns them with [`respond_to_answers`](mcp-tools.md#answers-to-questions).

**Roles (0.7.3).** Every route applies the signed-in user's [roles](roles.md); an admin token is a global admin on the routes it may use, so it sets project roles (`projects.role`), but the routes marked users only (`me.*`, `devices.*` and `users.*`) refuse it `403 user_required`. A project hidden from the user (`no_access`), and its documents and comments, answer `404 not_found` as missing ones do, and the lists leave them out: `projects.list`, `archive.list`, and `documents.search` over every project. Reading documents (`documents.list`, `documents.get`, `documents.history`, `documents.diff`, `front_matter.show` for a project) needs `reader` on the project; `archive.restore` needs `writer`; `projects.title`, `projects.fields` (but `owner`), `projects.roles`, `projects.role`, `projects.keys`, a project's key file (`front_matter.get`, `front_matter.put`, `front_matter.rename`), `front_matter.check` and `front_matter.fix` for one project, `comments.remove`, `comments.restore`, `document.convert`, `document.move_file` and `document.restore_file` need the project's `admin`; `document.move_file` also needs `writer` on the project of the document the file joins (0.7.7), which answers as a missing one when that project is hidden from the user; `keys.grant` and `keys.ungrant` need the project's `admin` on every project they name, and someone who administers no project is refused `403 role_required` even for an empty list; their replies leave out the key's grants on projects the caller does not administer. The rest need a global admin: `users.*` (but `me` and devices), `status`, `projects.add`, a project's `owner`, the server's key file, `front_matter.check` and `front_matter.fix` for every project, the other `keys.*` routes, `audit.list`, `check`, `reindex` and `backup`. A role without it is refused `403 role_required`, saying the role needed.

Codes are TOTP (RFC 6238: SHA-1, 6 digits, 30 seconds). A code is accepted for its own step or one step either side, and each step only once per user or token. Five failed sign-ins in a row lock the user name (real or not) or the token for 15 minutes; a lock stops new sign-ins only. A name's count is forgotten 15 minutes after its last failure, the same way for every name. A real user's count is kept in the database by user ID; any other name is counted in server memory only, under a keyed hash, so what was typed as a name is never stored. A restart, or a flood of failed sign-ins with more than 100,000 made-up names, can lift an unknown name's lock early ([deployment](../deployment.md)). A device's renewals have their own count. Every sign-in refusal is the same `401 unauthorized`, whatever was wrong. A session ends at its lifetime (`admin.auth_session_lifetime_expiry`) or after the idle limit without use (`admin.auth_session_idle_expiry`), whichever comes first; the replies that open one, and `GET /admin/v1/me`, give both ends, `expires_at` and `idle_expires_at`. Passwords are hashed with Argon2id (PHC strings); at most two are checked at once (a request dropped mid-check keeps its place until the check ends), and a sign-in, password change or user command that cannot get a place within 2 seconds is refused `429 busy` with `Retry-After: 1`, on the API and the web pages alike. Refusals are `{"error": {"code", "message"}}`:

| Status | `code` | Meaning |
| --- | --- | --- |
| `401` | `unauthorized` | The admin token, or the code, is not valid, or the token is revoked. |
| `401` | `no_session` | No session, or one that was ended or belongs to another token or device. |
| `401` | `device_invalid` | The device credential was revoked, or not used for `admin.device_days`: sign in again with the password. |
| `403` | `user_required` | An admin token on a route only users may use. |
| `403` | `role_required` | The user's role does not allow it; the message names the role needed, such as "This needs the writer role or above on project joedocs." (0.7.3) |
| `429` | `busy` | Both password-checking places stayed taken; try again. |
| `401` | `session_expired` | The session has expired: log in again. |
| `429` | `locked` | Too many wrong codes; `Retry-After` gives the seconds until logins are accepted again. |
| `403` | `forbidden` | The `Host` or `Origin` is not allowed (checked before anything else). |
| `413` | `payload_too_large` | The request body is over 64 KiB. |
| `400` | `invalid_argument` | A bad request, such as a bad name. |
| `404` | `not_found` | No such project, key or document, or no such route. |
| `409` | `already_exists`, `conflict`, `archived` | The request conflicts with what is stored. |
| `500` | `internal` | A server fault (details are only in the server log). |
