//! Requests for approval, the approval and withdraw pages and the
//! Approvals tab (JD-173 STEP-05).

use joedocs::document::front_matter::Fields;
use joedocs::store::{Actor, GlobalRole, NewDocument, NewFile, RequestShown, Role, Settings};
use serde_json::json;

use super::*;

/// What JD-1 asks, with characters HTML must escape.
const ASKED: &str = "Approve <this> plan: \"A\" & B";
const ASKED_HTML: &str = "Approve &#60;this&#62; plan: &#34;A&#34; &#38; B";
const AMENDMENT: &str = "amendments/01-more";
const ASKED_MORE: &str = "Approve amendment 01";
const TAB: &str = "/admin/documents/JD-1/approvals";
const PAGE: &str = "/admin/documents/JD-1/approvals/new";
const FEEDBACK: &str = "/admin/documents/JD-1/approvals/feedback";

fn fields(value: serde_json::Value) -> Fields {
    match value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        _ => Fields::new(),
    }
}

fn agent() -> Actor {
    Actor::new("mm-claude", "claude-code").with_key("key-1")
}

/// JD-1, a plan in `review` at revision 2, whose main file and whose
/// amendment each ask for an approval, and JD-2, which asks for nothing.
fn requests_fixture(store: &mut Store) -> TestResult<()> {
    store.add_project("joedocs", "JD", Some("JoeDocs"))?;
    let new = |title: &str, doc_type: &str, front: serde_json::Value| NewDocument {
        project: "joedocs".into(),
        doc_type: Some(doc_type.into()),
        status: Some("review".into()),
        title: title.into(),
        content: format!("# {title}\n\nThe text.\n"),
        front_matter: fields(front),
        multifile: true,
        ..NewDocument::default()
    };
    let front = json!({"approval_requested": ASKED, "planner_model": "unknown"});
    store.create(&agent(), new("Plan", "plans", front))?;
    store.create_file(
        &agent(),
        &NewFile {
            document_id: "JD-1".into(),
            file: AMENDMENT.into(),
            content: "More.\n".into(),
            front_matter: fields(json!({
                "approval_requested": ASKED_MORE, "planner_model": "unknown",
            })),
            ..NewFile::default()
        },
    )?;
    store.create(&agent(), new("Quiet", "notes", json!({})))?;
    Ok(())
}

async fn asking_server(edit: impl FnOnce(&mut Config)) -> TestResult<(Server, String, String)> {
    start_with_two_users_configured(edit, requests_fixture).await
}

/// Sets and removes front matter keys of `file` of `id`, as a key does.
fn change(server: &Server, id: &str, file: Option<&str>, set: serde_json::Value) -> TestResult<()> {
    let mut store = beside(server)?;
    match file {
        None => store.change_front_matter(&agent(), id, &fields(set), &[], None)?,
        Some(file) => {
            store.change_file_front_matter(&agent(), id, file, &fields(set), &[], None)?
        }
    };
    Ok(())
}

/// Records the approval JD-1-A1 in the plan, as a key that names it does.
fn record_the_first(server: &Server) -> TestResult<()> {
    let set = fields(json!({"status": "approved", "approved_by": "Joe Lee"}));
    let change = joedocs::store::FrontMatterChange {
        document_id: "JD-1",
        file: None,
        set: &set,
        remove: &[],
        expected_revision: None,
        summary: None,
        approval: Some("JD-1-A1"),
    };
    beside(server)?.change_front_matter_as(&agent(), &change)?;
    Ok(())
}

/// Replaces the text of `file` of JD-1, as a key does.
fn rewrite(server: &Server, file: Option<&str>, content: &str) -> TestResult<()> {
    let mut store = beside(server)?;
    let expected_revision = store.document_info("JD-1")?.revision;
    match file {
        None => store.update(
            &agent(),
            joedocs::store::Update {
                id: "JD-1".into(),
                content: content.into(),
                expected_revision,
                front_matter: Fields::new(),
                summary: None,
            },
        )?,
        Some(file) => {
            store.update_file(&agent(), "JD-1", file, content, &Fields::new(), None, None)?
        }
    };
    Ok(())
}

/// The server's store, beside it, set to ask for no code.
fn codeless(server: &Server) -> TestResult<Store> {
    let paths = joedocs::store::Paths {
        home: server.dir.path().join("vault"),
        state_dir: server.dir.path().join("state"),
    };
    Ok(Store::open(
        paths.clone(),
        Settings {
            approvals_require_totp: false,
            ..Settings::from_config(&Config::default())
        },
        Box::new(joedocs::history::GitCli::new(paths.git_dir(), &paths.home)),
        Arc::new(joedocs::clock::SystemClock),
    )?)
}

/// Approves as `name` without a code, as a server set so does.
fn approve_as(server: &Server, name: &str, file: Option<&str>, text: &str) -> TestResult<String> {
    let mut store = codeless(server)?;
    let asked = store.approval_requests("JD-1")?;
    let revision = asked
        .iter()
        .find(|request| request.file.as_deref() == file)
        .ok_or("no request")?
        .revision;
    let user = Actor::new(name, "joedocs-web").with_user(store.user(name)?.id);
    let shown = RequestShown {
        document_id: "JD-1",
        file,
        text,
        revision,
    };
    let approved = store.approve(&user, &shown, "", None)?;
    approved.cleared?;
    Ok(approved.approval)
}

fn notices(page: &Reply) -> Vec<&str> {
    page.body
        .split("<div class=\"notice attention-notice approval-notice\">")
        .skip(1)
        .map(|rest| &rest[..rest.find("</div>").unwrap_or(rest.len())])
        .collect()
}

/// The card of approval `n` on the tab.
fn card(page: &Reply, n: u64) -> String {
    let id = page.body.find(&format!(" id=\"a{n}\"")).unwrap_or(0);
    let from = page.body[..id].rfind("<article ").unwrap_or(0);
    let rest = &page.body[from..];
    rest[..rest.find("</article>").unwrap_or(rest.len())].to_owned()
}

/// The code's field is there, and empty.
fn no_code_sent_back(page: &Reply) {
    let field = segment(&page.body, "<input id=\"approval-code\"", ">");
    assert!(!field.is_empty(), "{}", page.body);
    lacks(field, &["value="]);
}

fn has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "{part}: {text}");
    }
}

fn lacks(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(!text.contains(part), "{part}: {text}");
    }
}

#[tokio::test]
async fn a_request_shows_at_the_top_of_its_page() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let shown = notices(&page);
    assert_eq!(shown.len(), 2, "{}", page.body);
    has(
        shown[0],
        &[
            "Approval requested:</strong>",
            ASKED_HTML,
            &format!("href=\"{PAGE}\">Approve or send feedback"),
        ],
    );
    let more = format!("{PAGE}?file=amendments%2F01-more");
    has(
        shown[1],
        &[
            "Approval requested for <a href=\"/admin/documents/JD-1?file=amendments%2F01-more\">",
            ASKED_MORE,
            &format!("href=\"{more}\">Approve or send feedback"),
        ],
    );
    // The first one's page is a button's too, beside Actions, whose menu
    // has no such item (JD-173 AMD01-REQ-11).
    let button = |page: &Reply, href: &str, file: &str| {
        let line = segment(&page.body, "<div class=\"doc-crumbline\">", "<h1>").to_owned();
        let shown = format!(
            "<a class=\"button doc-answer\" href=\"{href}\" title=\"Approve or send feedback on {file}\">Approve or send feedback<span class=\"visually-hidden\"> on {file}</span></a>"
        );
        has(&line, &[&shown]);
        assert_eq!(line.matches("doc-answer").count(), 1, "{line}");
        assert!(line.find("doc-answer") < line.find("doc-actions-button"));
        let menu = segment(&page.body, "id=\"doc-actions\"", "</div>");
        has(menu, &["role=\"menuitem\""]);
        lacks(menu, &["approvals/new", "feedback"]);
    };
    button(&page, PAGE, "the main file");

    // A file's own page has its own request, and no other file's.
    let path = "/admin/documents/JD-1?file=amendments/01-more";
    let page = server.get(path, Some(&alice)).await?;
    let shown = notices(&page);
    assert_eq!(shown.len(), 1, "{}", page.body);
    has(shown[0], &["Approval requested:</strong>", ASKED_MORE]);
    button(&page, &more, AMENDMENT);

    // Not on an older revision, nor where nothing is asked.
    change(&server, "JD-1", None, json!({"tags": ["a"]}))?;
    for path in ["/admin/documents/JD-1?version=1", "/admin/documents/JD-2"] {
        let quiet = server.get(path, Some(&alice)).await?;
        assert_eq!(quiet.status, 200, "{path}: {}", quiet.body);
        lacks(
            &quiet.body,
            &["approval-notice", "Approve or send feedback"],
        );
    }
    // An admin token's session reads it, and cannot answer it.
    let token = server.login().await?;
    let page = server.get("/admin/documents/JD-1", Some(&token)).await?;
    assert_eq!(notices(&page).len(), 2, "{}", page.body);
    lacks(&page.body, &["approvals/new", "doc-answer"]);
    server.stop().await
}

#[tokio::test]
async fn a_role_says_how_a_request_may_be_answered() -> TestResult<()> {
    let (server, people) = start_roles().await?;
    let ask = json!({"approval_requested": "Agreed?"});
    change(&server, "JD-3", None, ask)?;
    let base = "/admin/documents/JD-3/approvals";
    let revision = beside(&server)?.document_info("JD-3")?.revision.to_string();
    let before = shape_of(&server, "JD-3")?;
    let shown = [
        ("request", "Agreed?"),
        ("revision", revision.as_str()),
        ("content", "Not yet."),
    ];
    for ((cookie, csrf), (name, level)) in people.iter().zip(ROLE_PEOPLE) {
        let page = server.get("/admin/documents/JD-3", Some(cookie)).await?;
        assert_eq!(notices(&page).len(), 1, "{name}: {}", page.body);
        let approves = page.body.contains(">Approve or send feedback");
        assert_eq!(approves, level >= 4, "{name}");
        assert_eq!(page.body.contains(">Send feedback"), level == 3, "{name}");
        let buttons = page.body.matches("class=\"button doc-answer\"").count();
        assert_eq!(buttons, usize::from(level >= 3), "{name}");
        let tab = server.get(base, Some(cookie)).await?;
        assert_eq!(tab.status, 200, "{name}");
        has(&tab.body, &["No approvals yet", "Agreed?"]);
        let form = server.get(&format!("{base}/new"), Some(cookie)).await?;
        assert_eq!(form.status, if level >= 3 { 200 } else { 403 }, "{name}");
        if level >= 3 {
            let approve = format!("action=\"{base}\"");
            assert_eq!(form.body.contains(&approve), level >= 4, "{name}");
            has(&form.body, &[&format!("action=\"{base}/feedback\"")]);
        }
        if level < 4 {
            let refused = server.post_form(base, cookie, Some(csrf), &shown).await?;
            assert_eq!(refused.status, 403, "{name}: {}", refused.body);
        }
        if level < 3 {
            let to = format!("{base}/feedback");
            let refused = server.post_form(&to, cookie, Some(csrf), &shown).await?;
            assert_eq!(refused.status, 403, "{name}: {}", refused.body);
        }
    }
    // An admin token's session reads the tab and does nothing.
    let token = server.login().await?;
    let csrf = server.csrf(&token).await?;
    assert_eq!(server.get(base, Some(&token)).await?.status, 200);
    let page = server.get("/admin/documents/JD-3", Some(&token)).await?;
    assert_eq!(notices(&page).len(), 1, "{}", page.body);
    lacks(&page.body, &["doc-answer"]);
    let form = server.get(&format!("{base}/new"), Some(&token)).await?;
    assert_eq!(form.status, 403);
    for to in [base.to_owned(), format!("{base}/feedback")] {
        let refused = server.post_form(&to, &token, Some(&csrf), &shown).await?;
        assert_eq!(refused.status, 403, "{to}: {}", refused.body);
    }
    // Where the project is hidden there is no document.
    beside(&server)?.set_project_role("test", "joedocs", "will", Some(Role::NoAccess))?;
    let (will, _) = people.get(2).ok_or("no will")?;
    for path in [base.to_owned(), format!("{base}/new")] {
        let hidden = server.get(&path, Some(will)).await?;
        assert_eq!(hidden.status, 404, "{path}");
        lacks(&hidden.body, &["Agreed?"]);
    }
    assert_eq!(shape_of(&server, "JD-3")?, before);
    server.stop().await
}

#[tokio::test]
async fn a_request_is_approved_with_a_code() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, csrf, secret) = signed_in_as(&server, "alice", &initial).await?;
    change(&server, "JD-1", None, json!({"tags": ["a"]}))?;
    let page = server.get(PAGE, Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let head = segment(
        &page.body,
        "<section class=\"card approval-asked\"",
        "</section>",
    );
    has(
        head,
        &[
            ASKED_HTML,
            "mm-claude",
            "The main file, revision 3",
            "href=\"/admin/documents/JD-1?version=3\"",
            "target=\"_blank\"",
        ],
    );
    let form = segment(
        &page.body,
        "<form method=\"post\" action=\"/admin/documents/JD-1/approvals\"",
        "</form>",
    );
    has(
        form,
        &[
            "data-max-bytes=",
            "data-too-long hidden",
            "inputmode=\"numeric\" autocomplete=\"one-time-code\" pattern=\"[0-9]{6}\" maxlength=\"6\" required",
            "Approve revision 3</button>",
            "works once",
        ],
    );
    lacks(form, &["autofocus"]);
    assert_eq!(field_of(&page, "request"), ASKED);
    assert_eq!(field_of(&page, "revision"), "3");

    // A change to another file does not matter (D-12).
    rewrite(&server, Some(AMENDMENT), "More words.\n")?;
    let code = code_for(&server, &secret);
    let sent = [
        ("request", ASKED),
        ("revision", "3"),
        ("note", "Go *ahead*."),
        ("code", code.as_str()),
    ];
    let done = server.post_form(TAB, &alice, Some(&csrf), &sent).await?;
    assert_eq!(done.status, 303, "{}", done.body);
    let to = format!("{TAB}?done=approved&approval=1");
    assert_eq!(done.header("location"), Some(format!("{to}#a1").as_str()));
    let tab = server.get(&to, Some(&alice)).await?;
    assert_eq!(html_problems(&tab.body), Vec::<String>::new());
    has(
        &tab.body,
        &[
            "role=\"status\">JD-1-A1 recorded: alice approved revision 3.</p>",
            "aria-current=\"page\">Approvals (1)</a>",
        ],
    );
    let first = card(&tab, 1);
    has(
        &first,
        &[
            "Approved by alice",
            ASKED_HTML,
            "href=\"/admin/documents/JD-1?version=3\"",
            "with a code",
            "Unchanged",
            "<em>ahead</em>",
            &format!("href=\"{TAB}/1/withdraw\""),
        ],
    );
    let after = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(notices(&after).len(), 1, "the amendment still asks");
    has(&after.body, &["badge-status-review", "Approvals (1)</a>"]);

    let codes = audited(&server, "admin:approvals.approve", &code)?;
    assert_eq!(codes, ["ok"]);
    for entry in walk(server.dir.path())? {
        let bytes = std::fs::read(&entry)?;
        let kept = String::from_utf8_lossy(&bytes).contains(&code);
        assert!(!kept, "the code is in {}", entry.display());
    }
    server.stop().await
}

/// The outcomes of `tool` in the audit log, whose rows all name JD-1 and
/// hold the `code` nowhere.
fn audited(server: &Server, tool: &str, code: &str) -> TestResult<Vec<String>> {
    let conn = rusqlite::Connection::open(server.dir.path().join("state/joedocs.db"))?;
    let mut rows = conn.prepare("SELECT * FROM audit_log WHERE tool = ?1")?;
    let columns = rows.column_count();
    let rows = rows
        .query_map([tool], |row| {
            (0..columns)
                .map(|i| row.get::<_, rusqlite::types::Value>(i))
                .map(|value| value.map(|value| format!("{value:?}")))
                .collect::<Result<Vec<_>, _>>()
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for row in rows {
        let row = row.join(" ");
        assert!(row.contains("Text(\"JD-1\")"), "{row}");
        assert!(!row.contains(code), "{row}");
    }
    outcomes_of(server, tool)
}

/// Every text file of the vault below `root`.
fn walk(root: &std::path::Path) -> TestResult<Vec<std::path::PathBuf>> {
    let mut found = Vec::new();
    let mut open = vec![root.join("vault")];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                open.push(path);
            } else {
                found.push(path);
            }
        }
    }
    Ok(found)
}

#[tokio::test]
async fn a_refused_approval_keeps_the_note_and_empties_the_code() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, csrf, secret) = signed_in_as(&server, "alice", &initial).await?;
    let post = async |revision: &str, request: &str, code: &str| {
        let sent = [
            ("request", request),
            ("revision", revision),
            ("note", "Typed & kept."),
            ("code", code),
        ];
        server.post_form(TAB, &alice, Some(&csrf), &sent).await
    };
    let kept = |page: &Reply| {
        assert_eq!(field_of(page, "note"), "Typed & kept.");
        no_code_sent_back(page);
        assert_eq!(html_problems(&page.body), Vec::<String>::new());
    };
    let wrong = wrong_code_for(&server, &secret);
    for (code, status, why) in [
        ("", 400, "type the code your authenticator shows now"),
        (wrong.as_str(), 401, "wrong, or was used already"),
    ] {
        let page = post("1", ASKED, code).await?;
        assert_eq!(page.status, status, "{}", page.body);
        kept(&page);
        let alert = segment(&page.body, "id=\"approval-code-error\"", "</p>");
        has(alert, &["role=\"alert\"", why]);
        let field = segment(&page.body, "<input id=\"approval-code\"", ">");
        has(
            field,
            &["autofocus", "aria-invalid=\"true\"", "approval-code-error"],
        );
        lacks(&page.body, &["the admin token or code"]);
    }
    // The file changed meanwhile: the new revision, and what changed.
    rewrite(&server, None, "# Plan\n\nAnother text.\n")?;
    let code = code_for(&server, &secret);
    let page = post("1", ASKED, &code).await?;
    assert_eq!(page.status, 409, "{}", page.body);
    kept(&page);
    has(
        &page.body,
        &[
            "role=\"alert\"",
            "is at revision 3 now",
            "href=\"/admin/documents/JD-1/diff?from=1&#38;to=3&#38;file=Plan\"",
            "Approve revision 3</button>",
        ],
    );
    assert_eq!(field_of(&page, "revision"), "3");
    // The request was taken off: nothing can be sent, the note is there.
    beside(&server)?.change_front_matter(
        &agent(),
        "JD-1",
        &Fields::new(),
        &["approval_requested".to_owned()],
        None,
    )?;
    let page = post("3", ASKED, &code).await?;
    assert_eq!(page.status, 409, "{}", page.body);
    has(
        &page.body,
        &["asks for no approval now", "Typed &#38; kept."],
    );
    lacks(&page.body, &[">Approve revision", "Send feedback</button>"]);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    // Five wrong codes in a row lock the user (D-13).
    change(&server, "JD-1", None, json!({"approval_requested": ASKED}))?;
    let mut last = 0;
    for _ in 0..5 {
        last = post("5", ASKED, &wrong).await?.status;
    }
    assert!(matches!(last, 401 | 429), "{last}");
    let page = post("5", ASKED, &code).await?;
    assert_eq!(page.status, 429, "{}", page.body);
    kept(&page);
    has(&page.body, &["your user is locked until "]);
    assert!(page.header("retry-after").is_some(), "{}", page.head);
    assert_eq!(beside(&server)?.approvals("JD-1")?.len(), 0);
    server.stop().await
}

#[tokio::test]
async fn feedback_answers_a_request_and_approves_nothing() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &initial).await?;
    let path = format!("{PAGE}?file={AMENDMENT}");
    let page = server.get(&path, Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    let form = segment(
        &page.body,
        &format!("<form method=\"post\" action=\"{FEEDBACK}\""),
        "</form>",
    );
    has(
        form,
        &[
            "data-max-bytes=",
            "name=\"content\"",
            "Send feedback</button>",
            "approvals/feedback?file=amendments/01-more",
        ],
    );
    lacks(form, &["autofocus"]);
    assert_eq!(field_of(&page, "file"), AMENDMENT);
    // An empty text is refused, and the page comes back.
    let send = async |request: &str, revision: &str, content: &str| {
        let sent = [
            ("file", AMENDMENT),
            ("request", request),
            ("revision", revision),
            ("content", content),
            ("draft_sent", "send-1"),
        ];
        server.post_form(FEEDBACK, &alice, Some(&csrf), &sent).await
    };
    let page = send(ASKED_MORE, "2", "  ").await?;
    assert_eq!(page.status, 400, "{}", page.body);
    has(&page.body, &["role=\"alert\"", "Send feedback</button>"]);
    // Another request now: refused, the text kept.
    let page = send("Approve something else", "2", "Not *yet*.").await?;
    assert_eq!(page.status, 409, "{}", page.body);
    assert_eq!(field_of(&page, "content"), "Not *yet*.");
    assert_eq!(field_of(&page, "request"), ASKED_MORE);
    // The same request on another text: refused too, with what changed.
    rewrite(&server, Some(AMENDMENT), "More words.\n")?;
    let before = shape_of(&server, "JD-1")?;
    let page = send(ASKED_MORE, "2", "Not *yet*.").await?;
    assert_eq!(page.status, 409, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    assert_eq!(field_of(&page, "content"), "Not *yet*.");
    assert_eq!(field_of(&page, "revision"), "3");
    has(
        &page.body,
        &[
            "is at revision 3 now",
            "href=\"/admin/documents/JD-1/diff?from=2&#38;to=3&#38;file=amendments%2F01-more\"",
        ],
    );
    assert_eq!(shape_of(&server, "JD-1")?, before);
    // A change to another file is no obstacle.
    rewrite(&server, None, "# Plan\n\nAnother text.\n")?;
    let done = send(ASKED_MORE, "3", "Not *yet*.").await?;
    assert_eq!(done.status, 303, "{}", done.body);
    let to = "/admin/documents/JD-1/comments?done=feedback&comment=1&sent=send-1";
    assert_eq!(done.header("location"), Some(format!("{to}#c1").as_str()));
    let tab = server.get(to, Some(&alice)).await?;
    has(
        &tab.body,
        &[
            "Feedback sent as comment JD-1-1. It approved nothing.</p>",
            "data-draft-done=\"joedocs-draft:v2:alice:/admin/documents/JD-1/approvals/feedback?file=amendments/01-more\"",
            &format!(
                "<p class=\"comment-resolved\"><strong>Feedback on the request for {AMENDMENT}:</strong> {ASKED_MORE}</p>"
            ),
            "<em>yet</em>",
        ],
    );
    assert_eq!(beside(&server)?.approvals("JD-1")?.len(), 0);
    let page = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    assert_eq!(notices(&page).len(), 1, "{}", page.body);
    let asked = server.get(&path, Some(&alice)).await?;
    assert_eq!(asked.status, 200);
    has(&asked.body, &["asks for no approval now"]);
    let codes = audited(&server, "admin:approvals.feedback", "code")?;
    assert_eq!(codes, ["invalid_argument", "conflict", "conflict", "ok"]);
    server.stop().await
}

#[tokio::test]
async fn an_approval_is_withdrawn_with_a_reason_and_a_code() -> TestResult<()> {
    let (server, initial, bob_initial) = asking_server(|_| {}).await?;
    let (alice, csrf, secret) = signed_in_as(&server, "alice", &initial).await?;
    let (bob, _, _) = signed_in_as(&server, "bob", &bob_initial).await?;
    approve_as(&server, "alice", None, ASKED)?;
    record_the_first(&server)?;
    let path = format!("{TAB}/1/withdraw");
    let page = server.get(&path, Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(html_problems(&page.body), Vec::<String>::new());
    has(
        &page.body,
        &[
            "Withdraw JD-1-A1</h1>",
            "Approved by alice",
            "JD-1-A2",
            "is not undone",
            "id=\"approval-code\"",
        ],
    );
    let post = async |reason: &str, code: &str| {
        let sent = [("reason", reason), ("code", code)];
        server.post_form(&path, &alice, Some(&csrf), &sent).await
    };
    let wrong = wrong_code_for(&server, &secret);
    for (reason, status, why) in [
        ("Too soon", 401, "wrong, or was used already"),
        (" ", 400, "must not be empty"),
    ] {
        let page = post(reason, &wrong).await?;
        assert_eq!(page.status, status, "{}", page.body);
        has(&page.body, &["role=\"alert\"", why]);
        assert_eq!(field_of(&page, "reason"), reason);
        no_code_sent_back(&page);
    }
    let code = code_for(&server, &secret);
    let done = post("Too <soon>", &code).await?;
    assert_eq!(done.status, 303, "{}", done.body);
    let to = format!("{TAB}?done=withdrawn&approval=3");
    assert_eq!(done.header("location"), Some(format!("{to}#a3").as_str()));
    let tab = server.get(&to, Some(&bob)).await?;
    assert_eq!(html_problems(&tab.body), Vec::<String>::new());
    has(
        &tab.body,
        &[
            "role=\"status\">JD-1-A1 withdrawn by alice, in JD-1-A3.</p>",
            "Approvals (0)</a>",
        ],
    );
    let first = card(&tab, 1);
    has(
        &first,
        &[
            "Withdrawn",
            "id=\"a3\"",
            "Withdrawn by alice",
            "Too &#60;soon&#62;",
            "id=\"a2\"",
        ],
    );
    lacks(&tab.body, &["/withdraw\""]);
    // Once only, and nothing else can be: each says why.
    for (n, status, why) in [
        (1, 400, "is withdrawn already, by JD-1-A3"),
        (3, 400, "is a withdrawal"),
        (9, 404, "JD-1-A9"),
    ] {
        let page = server
            .get(&format!("{TAB}/{n}/withdraw"), Some(&alice))
            .await?;
        assert_eq!(page.status, status, "{n}: {}", page.body);
        has(&page.body, &[why]);
    }
    let codes = audited(&server, "admin:approvals.withdraw", &code)?;
    assert_eq!(codes, ["unauthorized", "invalid_argument", "ok"]);
    server.stop().await
}

#[tokio::test]
async fn an_approver_with_a_lower_role_withdraws_only_their_own() -> TestResult<()> {
    let (server, initial, bob_initial) = asking_server(|_| {}).await?;
    let (alice, csrf, secret) = signed_in_as(&server, "alice", &initial).await?;
    signed_in_as(&server, "bob", &bob_initial).await?;
    approve_as(&server, "alice", None, ASKED)?;
    beside(&server)?.set_user_role("bob", GlobalRole::Admin)?;
    approve_as(&server, "bob", Some(AMENDMENT), ASKED_MORE)?;
    beside(&server)?.set_user_role("alice", GlobalRole::Reader)?;
    let tab = server.get(TAB, Some(&alice)).await?;
    assert_eq!(tab.status, 200, "{}", tab.body);
    has(&card(&tab, 1), &["/1/withdraw\""]);
    lacks(&card(&tab, 2), &["/withdraw\""]);
    let own = server
        .get(&format!("{TAB}/1/withdraw"), Some(&alice))
        .await?;
    assert_eq!(own.status, 200, "{}", own.body);
    let path = format!("{TAB}/2/withdraw");
    let wrong = wrong_code_for(&server, &secret);
    let sent = [("reason", "Mine?"), ("code", wrong.as_str())];
    for refused in [
        server.get(&path, Some(&alice)).await?,
        server.post_form(&path, &alice, Some(&csrf), &sent).await?,
    ] {
        assert_eq!(refused.status, 403, "{}", refused.body);
    }
    // An admin token's session withdraws nothing.
    let token = server.login().await?;
    let tab = server.get(TAB, Some(&token)).await?;
    lacks(&tab.body, &["/withdraw\""]);
    let refused = server.get(&path, Some(&token)).await?;
    assert_eq!(refused.status, 403, "{}", refused.body);
    server.stop().await
}

/// JD-172 section 18: the eight cases the tab must tell apart.
#[tokio::test]
async fn the_tab_tells_the_eight_cases_apart() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    let empty = server.get(TAB, Some(&alice)).await?;
    has(
        &empty.body,
        &["Approvals (0)</a>", "No approvals yet", ASKED_HTML],
    );
    lacks(&empty.body, &["comment-list"]);

    // A1 a user's; A2 a key's that follows it.
    approve_as(&server, "alice", None, ASKED)?;
    record_the_first(&server)?;
    // A3 a key's alone, on the amendment, whose text then changes, and
    // which is then renamed.
    let approved = json!({"status": "approved", "approved_by": "Joe Lee"});
    change(&server, "JD-1", Some(AMENDMENT), approved)?;
    rewrite(&server, Some(AMENDMENT), "More, and more.\n")?;
    let mut store = beside(&server)?;
    let to = "amendments/01-renamed";
    store.rename_file(&agent(), "JD-1", AMENDMENT, to, None)?;
    // A4 a key's on a file that leaves the document.
    store.create_file(
        &agent(),
        &NewFile {
            document_id: "JD-1".into(),
            file: "amendments/02-gone".into(),
            content: "Gone.\n".into(),
            front_matter: fields(json!({
                "status": "approved", "approved_by": "Joe Lee", "planner_model": "unknown",
            })),
            ..NewFile::default()
        },
    )?;
    store.archive_file(&agent(), "JD-1", "amendments/02-gone", None, None)?;
    let gone = store.document_info("JD-1")?.revision;

    let tab = server.get(TAB, Some(&alice)).await?;
    assert_eq!(tab.status, 200, "{}", tab.body);
    assert_eq!(html_problems(&tab.body), Vec::<String>::new());
    // The one that follows is the same decision, and is not counted.
    has(&tab.body, &["aria-current=\"page\">Approvals (3)</a>"]);
    assert_eq!(tab.body.matches("<article ").count(), 3, "{}", tab.body);
    let first = card(&tab, 1);
    has(
        &first,
        &[
            "approval-user",
            "Approved by alice",
            "Unchanged",
            "id=\"a2\"",
            "Recorded in the document by mm-claude, <a href=\"/admin/documents/JD-1?version=4\">revision 4</a>",
            "Joe Lee",
        ],
    );
    lacks(&first, &["Recorded by the key"]);
    let third = card(&tab, 3);
    has(
        &third,
        &[
            "approval-key",
            "Recorded by the key mm-claude: approved by Joe Lee",
            "amendments/01-more",
            "now amendments/01-renamed",
            "/diff?from=5&#38;file=amendments%2F01-renamed",
            "approved_by",
        ],
    );
    lacks(&third, &["approval-user", "Unchanged", "with a code"]);
    let fourth = card(&tab, 4);
    has(
        &fourth,
        &[
            "amendments/02-gone",
            &format!("left the document in revision {gone}"),
        ],
    );
    lacks(&fourth, &["Unchanged", "/diff?"]);

    // The plan's own text changes: A1 says so, with what changed.
    rewrite(&server, None, "# Plan\n\nAnother text.\n")?;
    let tab = server.get(TAB, Some(&alice)).await?;
    let first = card(&tab, 1);
    has(&first, &["/diff?from=1&#38;file=Plan", "Changed"]);
    lacks(&first, &["Unchanged"]);
    server.stop().await
}

#[tokio::test]
async fn every_page_of_a_document_has_the_five_tabs() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    approve_as(&server, "alice", None, ASKED)?;
    for path in [
        "",
        "?view=source",
        "?file=amendments/01-more",
        "/history",
        "/comments",
        "/approvals",
    ] {
        let page = server
            .get(&format!("/admin/documents/JD-1{path}"), Some(&alice))
            .await?;
        assert_eq!(page.status, 200, "{path}");
        let tabs = segment(&page.body, "<nav class=\"tabs\"", "</nav>");
        assert_eq!(tabs.matches("<a ").count(), 5, "{path}: {tabs}");
        assert_eq!(tabs.matches("aria-current=\"page\"").count(), 1, "{path}");
        assert!(
            tabs.trim_end().ends_with("Approvals (1)</a>"),
            "{path}: {tabs}"
        );
    }
    server.stop().await
}

/// `approvals.require_totp = false`: no code is asked for, and the record
/// says how the approver was checked (REQ-09).
#[tokio::test]
async fn a_server_that_asks_for_no_code_says_so() -> TestResult<()> {
    let (server, initial, _) =
        asking_server(|config| config.approvals.require_totp = false).await?;
    let (alice, csrf, _) = signed_in_as(&server, "alice", &initial).await?;
    let page = server.get(PAGE, Some(&alice)).await?;
    lacks(&page.body, &["one-time-code", "authenticator"]);
    let sent = [("request", ASKED), ("revision", "1"), ("note", "")];
    let done = server.post_form(TAB, &alice, Some(&csrf), &sent).await?;
    assert_eq!(done.status, 303, "{}", done.body);
    let tab = server.get(TAB, Some(&alice)).await?;
    has(&card(&tab, 1), &["no code was asked for"]);
    lacks(&card(&tab, 1), &["with a code", "comment-body"]);
    let withdraw = server
        .get(&format!("{TAB}/1/withdraw"), Some(&alice))
        .await?;
    lacks(&withdraw.body, &["one-time-code"]);
    // So does its withdrawal (JD-174 LOW-01).
    let path = format!("{TAB}/1/withdraw");
    let sent = [("reason", "Too soon")];
    let done = server.post_form(&path, &alice, Some(&csrf), &sent).await?;
    assert_eq!(done.status, 303, "{}", done.body);
    let tab = server.get(TAB, Some(&alice)).await?;
    let card = card(&tab, 1);
    let withdrawn = segment(&card, "Withdrawn by alice", "</p>");
    has(withdrawn, &["no code was asked for"]);
    lacks(withdrawn, &["with a code"]);
    server.stop().await
}

/// After an earlier approval the page links what changed since (D-11).
#[tokio::test]
async fn the_page_says_what_changed_since_the_last_approval() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    let first = server.get(PAGE, Some(&alice)).await?;
    lacks(&first.body, &["changed since"]);
    approve_as(&server, "alice", None, ASKED)?;
    rewrite(&server, None, "# Plan\n\nAnother text.\n")?;
    change(
        &server,
        "JD-1",
        None,
        json!({"approval_requested": "Again?"}),
    )?;
    let page = server.get(PAGE, Some(&alice)).await?;
    has(
        &page.body,
        &[
            "JD-1-A1",
            "href=\"/admin/documents/JD-1/diff?from=1&#38;to=5&#38;file=Plan\"",
            "changed since",
        ],
    );
    // A page for a file that is not there is not found.
    let missing = server
        .get(&format!("{PAGE}?file=nope"), Some(&alice))
        .await?;
    assert_eq!(missing.status, 404, "{}", missing.body);
    server.stop().await
}

// --- STEP-06: the Board, the Overview and the project's page ----------------

/// [`requests_fixture`], with only the amendment of JD-1 asking; JD-2 has a
/// flag, a request on its main file and two more on other files; JD-3 is
/// closed and still asks; JD-4 links to both of the first.
fn lit_fixture(store: &mut Store) -> TestResult<()> {
    requests_fixture(store)?;
    let asks = ["approval_requested".to_owned()];
    store.change_front_matter(&agent(), "JD-1", &Fields::new(), &asks, None)?;
    let both = fields(json!({"attention": "Decide <it>", "approval_requested": ASKED}));
    store.change_front_matter(&agent(), "JD-2", &both, &[], None)?;
    for file in ["notes/b", "notes/a"] {
        store.create_file(
            &agent(),
            &NewFile {
                document_id: "JD-2".into(),
                file: file.into(),
                content: "More.\n".into(),
                front_matter: fields(json!({"approval_requested": format!("Approve {file}")})),
                ..NewFile::default()
            },
        )?;
    }
    for (title, status, content, front) in [
        (
            "Closed",
            "done",
            "Over.\n",
            json!({"approval_requested": "Too late"}),
        ),
        (
            "Links",
            "review",
            "See JD-1 and JD-2.\n",
            json!({"related": ["JD-1", "JD-2"]}),
        ),
    ] {
        store.create(
            &agent(),
            NewDocument {
                project: "joedocs".into(),
                doc_type: Some("notes".into()),
                status: Some(status.into()),
                title: title.into(),
                content: content.into(),
                front_matter: fields(front),
                multifile: true,
                ..NewDocument::default()
            },
        )?;
    }
    Ok(())
}

const BOTH: [&str; 2] = [
    "Approval requested: Approve &#60;this&#62; plan: &#34;A&#34; &#38; B (and 2 more)",
    "Decide &#60;it&#62;",
];

/// The marks of a flag's line and of a request's (JD-173 AMD01-D-09).
const FLAG: &str = "<span aria-hidden=\"true\">&#9873;</span>";
const ASKS: &str = "<span class=\"request-mark\" aria-hidden=\"true\">&#9670;</span>";

/// The two lines of a document with a flag and a request, the request's first
/// (JD-179 REQ-09).
fn both_lines() -> String {
    format!(
        "<p class=\"bcard-reason bcard-asks\">{ASKS} {}</p><p class=\"bcard-reason\">{FLAG} {}</p>",
        BOTH[0], BOTH[1]
    )
}

/// AC-01: a request on any file of a document lights its card, and counts
/// once, with the flag's text beside it, wherever attention is counted.
#[tokio::test]
async fn a_request_lights_the_card() -> TestResult<()> {
    let (server, initial, _) = start_with_two_users_on(lit_fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    let all = "/admin/board?status=draft,review,approved,done";
    let board = server.get(all, Some(&alice)).await?;
    assert_eq!(html_problems(&board.body), Vec::<String>::new());
    has(&board.body, &["data-lit=\"2\""]);
    let first = board_card(&board.body, "JD-1");
    let more = "Approval requested: Approve amendment 01";
    has(
        first,
        &[
            "class=\"bcard bcard-attention bcard-request\"",
            &format!("data-attention=\"{more}\""),
            &format!("{ASKS} {more}</p>"),
        ],
    );
    assert_eq!(first.matches("bcard-reason").count(), 1, "{first}");
    let second = board_card(&board.body, "JD-2");
    let shown = both_lines();
    has(
        second,
        &["class=\"bcard bcard-attention bcard-request\"", &shown],
    );
    has(
        second,
        &[&format!("data-attention=\"{}\"", BOTH.join(" · "))],
    );
    // A closed document is never lit, as with the flag.
    lacks(
        board_card(&board.body, "JD-3"),
        &["bcard-attention", "Too late"],
    );
    let only = server
        .get(&format!("{all}&attention=1"), Some(&alice))
        .await?;
    assert_eq!(board_cards(&only.body), ["JD-1", "JD-2"]);
    // The card's preview says the same.
    let preview = server
        .get("/admin/board/preview/JD-2?set=all", Some(&alice))
        .await?;
    has(&preview.body, &[&shown]);

    let overview = server.get("/admin/", Some(&alice)).await?;
    assert_eq!(html_problems(&overview.body), Vec::<String>::new());
    let panel = segment(
        &overview.body,
        "aria-labelledby=\"attention-heading\"",
        "</section>",
    );
    assert_eq!(panel.matches("<code>JD-").count(), 2, "{panel}");
    has(
        panel,
        &[
            &format!("<td>{ASKS} {more}</td>"),
            &format!("<td>{ASKS} {}<br>{FLAG} {}</td>", BOTH[0], BOTH[1]),
        ],
    );
    let project = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    has(&project.body, &["attention=1\">2</a></dd>"]);
    // The link map's cards are the Board's.
    let links = server.get("/admin/documents/JD-4", Some(&alice)).await?;
    has(&links.body, &[&format!("{ASKS} {more}</p>"), &shown]);
    // A flag alone is as it was, and so is a document nobody waits for.
    change(&server, "JD-4", None, json!({"attention": "Decide"}))?;
    let board = server.get(all, Some(&alice)).await?;
    has(
        board_card(&board.body, "JD-4"),
        &[
            "class=\"bcard bcard-attention\"",
            &format!("<p class=\"bcard-reason\">{FLAG} Decide</p>"),
        ],
    );
    server.stop().await
}

/// Answering the request puts the light out.
#[tokio::test]
async fn an_answered_request_lights_nothing() -> TestResult<()> {
    let (server, initial, _) = start_with_two_users_on(lit_fixture).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    approve_as(&server, "alice", Some(AMENDMENT), ASKED_MORE)?;
    let board = server.get("/admin/board", Some(&alice)).await?;
    lacks(
        board_card(&board.body, "JD-1"),
        &["bcard-attention", "bcard-reason"],
    );
    has(&board.body, &["data-lit=\"1\""]);
    let project = server.get("/admin/projects/joedocs", Some(&alice)).await?;
    has(&project.body, &["attention=1\">1</a></dd>"]);
    server.stop().await
}

/// JD-174 MED-04: an approved file that was archived, restored and changed.
/// Its link to what changed opens, and so does every link of its history,
/// where the revision that archived it has none.
#[tokio::test]
async fn a_restored_files_changes_open_from_its_approval_and_its_history() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    approve_as(&server, "alice", Some(AMENDMENT), ASKED_MORE)?;
    let mut store = beside(&server)?;
    let archived = store.archive_file(&agent(), "JD-1", AMENDMENT, None, None)?;
    store.restore_file(&agent(), "JD-1", AMENDMENT, archived.revision - 1)?;
    rewrite(&server, Some(AMENDMENT), "More, and more.\n")?;

    let tab = server.get(TAB, Some(&alice)).await?;
    let first = card(&tab, 1);
    has(&first, &["Changed since:"]);
    let changes = href_of(&first, "see what changed")?;
    let diff = server.get(&changes, Some(&alice)).await?;
    assert_eq!(diff.status, 200, "{}", diff.body);
    has(&diff.body, &["More, and more."]);

    let path = format!(
        "/admin/documents/JD-1/history?file={}",
        AMENDMENT.replace('/', "%2F")
    );
    let history = server.get(&path, Some(&alice)).await?;
    assert_eq!(history.status, 200, "{}", history.body);
    assert_eq!(html_problems(&history.body), Vec::<String>::new());
    let row = |revision: u64| {
        let from = format!("<tr data-revision=\"{revision}\">");
        let rest = history.body.split_once(&from).map_or("", |(_, rest)| rest);
        rest.split("</tr>").next().unwrap_or_default().to_owned()
    };
    let left = row(archived.revision);
    has(&left, &["archive_file", ">left</span>"]);
    lacks(&left, &["href=", "Restore</button>"]);
    let hrefs: Vec<String> = history
        .body
        .split("<tr data-revision")
        .skip(1)
        .flat_map(|row| row.split("href=\"").skip(1))
        .filter_map(|rest| rest.split('"').next())
        .filter(|href| href.starts_with("/admin/documents/JD-1"))
        .map(|href| href.replace("&#38;", "&").replace("&amp;", "&"))
        .collect();
    assert!(hrefs.len() > 6, "{hrefs:?}");
    for href in hrefs {
        let page = server.get(&href, Some(&alice)).await?;
        assert_eq!(page.status, 200, "{href}: {}", page.body);
    }
    // Restore works there too, from before the archive (R2-MED-02).
    let first = archived.revision - 1;
    let form = row(first);
    has(
        &form,
        &["Restore</button>", "/admin/documents/JD-1/restore-file"],
    );
    let field = |name: &str| {
        let from = format!("name=\"{name}\" value=\"");
        let rest = form.split_once(&from).map_or("", |(_, rest)| rest);
        rest.split('"').next().unwrap_or_default().to_owned()
    };
    let (file, version) = (field("file"), field("version"));
    assert_eq!((file.as_str(), &version), (AMENDMENT, &first.to_string()));
    let csrf = server.csrf(&alice).await?;
    let now = beside(&server)?.document_info("JD-1")?.revision;
    let restored = server
        .post_form(
            "/admin/documents/JD-1/restore-file",
            &alice,
            Some(&csrf),
            &[("file", &file), ("version", &version)],
        )
        .await?;
    assert_eq!(restored.status, 303, "{}", restored.body);
    assert_eq!(beside(&server)?.document_info("JD-1")?.revision, now + 1);
    let page = format!(
        "/admin/documents/JD-1?file={}",
        AMENDMENT.replace('/', "%2F")
    );
    let page = server.get(&page, Some(&alice)).await?;
    lacks(&page.body, &["More, and more."]);
    let tab = server.get(TAB, Some(&alice)).await?;
    lacks(&card(&tab, 1), &["Changed since:"]);
    server.stop().await
}

// --- JD-173 AMD01-REQ-12: quick links to approvals ---------------------------

/// JD-1's main file approved by alice (A1), recorded by the key (A2) and
/// withdrawn (A4), its amendment approved (A3), JD-2 recorded by the key
/// alone, and a note, JD-3, that links to them.
fn linking_note(server: &Server) -> TestResult<()> {
    approve_as(server, "alice", None, ASKED)?;
    record_the_first(server)?;
    approve_as(server, "alice", Some(AMENDMENT), ASKED_MORE)?;
    let mut store = codeless(server)?;
    let alice = Actor::new("alice", "joedocs-web").with_user(store.user("alice")?.id);
    store.withdraw_approval(&alice, "JD-1-A1", "Too soon", None)?;
    change(server, "JD-2", None, json!({"approved_by": "Joe Lee"}))?;
    store.create(
        &agent(),
        NewDocument {
            project: "joedocs".into(),
            doc_type: Some("notes".into()),
            title: "Linking".into(),
            content: "((JD-2-A1)), ((JD-1-A1)), ((JD-1-A2)), ((JD-1-A3)), ((JD-1-A4)), \
                      ((JD-1-A9)), ((JD-1-A3/x)) and JD-1-A3.\n"
                .into(),
            ..NewDocument::default()
        },
    )?;
    Ok(())
}

#[tokio::test]
async fn a_quick_link_opens_an_approval_and_search_finds_it() -> TestResult<()> {
    let (server, initial, _) = asking_server(|_| {}).await?;
    let (alice, _, _) = signed_in_as(&server, "alice", &initial).await?;
    linking_note(&server)?;
    let page = server.get("/admin/documents/JD-3", Some(&alice)).await?;
    assert_eq!(page.status, 200, "{}", page.body);
    for (id, n, label) in [
        ("JD-2", 1, "JD-2-A1: approval of Quiet"),
        ("JD-1", 1, "JD-1-A1: withdrawn approval of Plan"),
        ("JD-1", 2, "JD-1-A2: withdrawn approval of Plan"),
        ("JD-1", 3, "JD-1-A3: approval of Plan › amendments/01-more"),
        ("JD-1", 4, "JD-1-A4: withdrawal of JD-1-A1, Plan"),
    ] {
        let to = format!("/admin/documents/{id}/approvals");
        let link = format!("<a class=\"quicklink\" href=\"{to}#a{n}\">{label}</a>");
        has(&page.body, &[&link]);
        // The record is there, whatever card it stands in.
        let tab = server.get(&to, Some(&alice)).await?;
        has(&tab.body, &[&format!("id=\"a{n}\"")]);
        // Typed in the top bar, in any case, it opens; suggested, it is
        // first, before the page that lists what links to its document.
        let typed = format!("(({}-a{n}))", id.to_lowercase());
        let opened = search_for(&server, &alice, &typed, "", false).await?;
        assert_eq!(opened.status, 303, "{typed}: {}", opened.body);
        let address = format!("{to}#a{n}");
        assert_eq!(opened.header("location"), Some(address.as_str()));
        let offered = suggest(&server, Some(&alice), &typed).await?;
        assert_eq!(suggest_rows(&offered.body).0, [id, "search"], "{typed}");
        let mark = format!("<mark>{id}-A{n}</mark>");
        has(&offered.body, &[&format!("href=\"{address}\""), &mark]);
        let listed = search_for(&server, &alice, &typed, "&start=1", false).await?;
        assert_eq!(
            result_links(&listed.body),
            [address.as_str(), "/admin/documents/JD-3"],
            "{typed}"
        );
        let code = format!("<code class=\"nowrap\">{id}-A{n}</code>");
        has(&listed.body, &[&code]);
    }
    let none = "<span class=\"quicklink unresolved\" title=\"JD-1 has no approval A9\">((JD-1-A9))</span>, ((JD-1-A3/x)) and JD-1-A3.";
    has(&page.body, &[none]);
    let reply = search_for(&server, &alice, "((JD-1-A9))", "", false).await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    has(&reply.body, &["JD-1 has no approval A9"]);
    // On the link map each is a link to its document.
    let plan = server.get("/admin/documents/JD-1", Some(&alice)).await?;
    has(&plan.body, &["<span class=\"lm-count\">1</span>"]);
    server.stop().await
}
