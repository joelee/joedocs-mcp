//! Fills a scratch store with sample documents over MCP, for
//! `just scratch-server` (`scripts/scratch-server.sh` runs it once, when the
//! store is new). Developer tooling: not published, not part of the server.
//!
//! Reads the MCP endpoint from `SCRATCH_MCP_URL` and an API key with write on
//! the `demo` and `sandbox` projects from `SCRATCH_TOKEN`. The content is the
//! same on every run: no clock or randomness.
//!
//! `demo` gets more than one page of documents (the web interface and
//! `list` show 200), in every default type and status, plus documents with
//! diagrams, callouts and links, several revisions, a multi-file backlog, a
//! multi-file research with files in nested directories, and an archived
//! one; `sandbox` gets a few. Last come the link map's documents (JD-122):
//! a plan linked both ways with a predecessor and a successor, its
//! sub-files' links, a hub, an issue with one link, long and wide-character
//! titles, and a link to `sandbox`, outside a set of `demo` alone.
//!
//! Then a document with comments (JD-137): comments, a reply, an edited
//! one, and two that the script removes (and restores one of) with
//! `joedocs comment`, as only an administrator may; their IDs go to
//! standard output as `comments to remove: <removed> <restored>`.
//!
//! Last, quick links (JD-138): a plan with files for them to name, and a
//! note that uses every form, resolved and not, with a comment that links
//! the plan's amendment.
//!
//! Then a sample brief (JD-141), a `briefs` document waiting for a plan.
//!
//! Then approvals (JD-173): a plan that asks for one, and a plan that the
//! user `SCRATCH_APPROVER` approved in the web interface, with an amendment
//! approved in a chat, whose approval the user withdrew, and one that asks.
//! A plan with a flag and a request, a plan with the user's feedback, and a
//! note with a quick link to each kind of record. What the person does goes
//! through the pages, with their one-time password from
//! `SCRATCH_APPROVER_PASSWORD`. And a note with every heading level, for "On
//! this page".
//!
//! Then questions to answer (JD-179): a note with every kind, one that asks
//! in its other files, a plan that asks for an approval too, a note with
//! the user's answers in every status, and one with answers to finish later.
//!
//! `SCRATCH_ONLY=links` writes only the link map's documents,
//! `SCRATCH_ONLY=comments` only the comments' document,
//! `SCRATCH_ONLY=quicklinks` only the quick links' documents,
//! `SCRATCH_ONLY=briefs` only the brief, `SCRATCH_ONLY=approvals` only
//! the approvals' documents, the note with every heading level and the
//! questions, `SCRATCH_ONLY=requests` only the last three of the approvals'
//! documents, `SCRATCH_ONLY=questions` only the questions, and
//! `SCRATCH_ONLY=finish` only the last of those, to add them to a store
//! seeded before they existed.

use std::error::Error;
use std::io::Write as _;

use rmcp::model::{CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt as _};
use serde_json::{Value, json};

#[path = "scratch/approver.rs"]
mod approver;
#[path = "scratch/questions.rs"]
mod questions;

use approver::Approver;

type Client = RunningService<RoleClient, ClientConfig>;
type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const TYPES: [&str; 8] = [
    "home", "plans", "ideas", "issues", "reviews", "research", "specs", "notes",
];
const STATUSES: [&str; 8] = [
    "draft",
    "review",
    "approved",
    "in-progress",
    "done",
    "parked",
    "superseded",
    "rejected",
];
/// Documents made in bulk in `demo`: more than one page of 200.
const BULK: usize = 210;

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::var("SCRATCH_MCP_URL").map_err(|_| "SCRATCH_MCP_URL is not set")?;
    let token = std::env::var("SCRATCH_TOKEN").map_err(|_| "SCRATCH_TOKEN is not set")?;
    // reqwest is built with rustls but no crypto provider, as in the tests.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
    );
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("scratch-seed", "1.0"),
    )
    .serve(transport)
    .await?;

    let only = std::env::var("SCRATCH_ONLY").unwrap_or_default();
    if only.is_empty() {
        bulk(&client).await?;
        showcase(&client).await?;
        histories(&client).await?;
        backlog(&client).await?;
        archived(&client).await?;
        sandbox(&client).await?;
        research(&client).await?;
        builds(&client).await?;
        project_files(&client).await?;
    }
    if only.is_empty() || only == "links" {
        links(&client).await?;
    }
    if only.is_empty() || only == "comments" {
        comments(&client).await?;
    }
    if only.is_empty() || only == "quicklinks" {
        quick_links(&client).await?;
    }
    if only.is_empty() || only == "briefs" {
        briefs(&client).await?;
    }
    let server = url.trim_end_matches("/mcp");
    if only.is_empty() || only == "approvals" {
        let mut person = person(server).await?;
        let plan = approvals(&client, &mut person).await?;
        requests(&client, &mut person, &plan).await?;
        headings(&client).await?;
        questions::questions(&client, &mut person).await?;
    }
    if only == "requests" {
        let plan = approvals_sample(&client).await?;
        requests(&client, &mut person(server).await?, &plan).await?;
    }
    if only == "questions" {
        questions::questions(&client, &mut person(server).await?).await?;
    }
    if only == "finish" {
        questions::finish_later(&client, &mut person(server).await?).await?;
    }

    client.cancel().await?;
    say("sample data written")?;
    Ok(())
}

/// One line of progress on standard error.
fn say(message: &str) -> Result<()> {
    writeln!(std::io::stderr(), "scratch-seed: {message}")?;
    Ok(())
}

/// Calls `tool`, failing on a tool error, and returns its structured result.
async fn call(client: &Client, tool: &str, args: Value) -> Result<Value> {
    let args = args.as_object().cloned().unwrap_or_default();
    let result = client
        .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(args))
        .await?;
    let content = result.structured_content.unwrap_or(Value::Null);
    if result.is_error == Some(true) {
        return Err(format!("{tool} failed: {content}").into());
    }
    Ok(content)
}

/// Creates a document and returns its ID and revision.
async fn create(
    client: &Client,
    project: &str,
    (doc_type, status): (&str, &str),
    title: &str,
    content: &str,
    front_matter: Value,
) -> Result<(String, u64)> {
    let made = call(
        client,
        "new_document",
        json!({
            "project": project,
            "type": doc_type,
            "status": status,
            "title": title,
            "content": content,
            "front_matter": with_required_keys(doc_type, front_matter),
            "summary": "Sample data",
        }),
    )
    .await?;
    let id = made["document_id"]
        .as_str()
        .ok_or("new_document returned no document_id")?
        .to_owned();
    let revision = made["revision"].as_u64().unwrap_or(1);
    Ok((id, revision))
}

/// The model a sample document names as its author's.
const SAMPLE_MODEL: &str = "claude opus 5.5/high";

/// The keys a new document of `doc_type` must have, filled in where a
/// sample gives none, so it passes the key list: an issue's (0.7.0), and
/// the model an agent names (0.7.5).
fn with_required_keys(doc_type: &str, mut front_matter: Value) -> Value {
    let required: &[(&str, &str)] = match doc_type {
        "issues" => &[
            ("kind", "bug"),
            ("severity", "low"),
            ("repository", "example/sample"),
            ("found_in", "0.7.0"),
            ("reported_by", "user"),
        ],
        "plans" => &[("planner_model", SAMPLE_MODEL)],
        "ideas" => &[("architect_model", SAMPLE_MODEL)],
        "reviews" => &[("reviewer_model", SAMPLE_MODEL)],
        "research" => &[("coordinator_model", SAMPLE_MODEL)],
        _ => return front_matter,
    };
    if !front_matter.is_object() {
        front_matter = json!({});
    }
    if let Some(map) = front_matter.as_object_mut() {
        for (key, value) in required {
            map.entry(*key).or_insert_with(|| json!(value));
        }
    }
    front_matter
}

/// The model a sample file of a `doc_type` document names as its author's,
/// for the files an agent must name one on.
fn with_file_model(doc_type: &str, file: &str) -> Value {
    let folder = file.rsplit_once('/').map(|(folder, _)| folder);
    match (doc_type, folder) {
        ("plans", Some("amendments")) => json!({ "planner_model": SAMPLE_MODEL }),
        ("research", Some("sources" | "notes" | "critiques" | "responses")) => {
            json!({ "skill_model": SAMPLE_MODEL })
        }
        _ => json!({}),
    }
}

/// Replaces `old` with `new` in a document and returns the new revision.
async fn edit(client: &Client, id: &str, revision: u64, old: &str, new: &str) -> Result<u64> {
    let changed = call(
        client,
        "edit_document",
        json!({
            "document_id": id,
            "expected_revision": revision,
            "edits": [{"old": old, "new": new}],
            "summary": "Sample revision",
        }),
    )
    .await?;
    changed["revision"]
        .as_u64()
        .ok_or_else(|| "edit_document returned no revision".into())
}

/// `BULK` short documents in `demo`, cycling through every type and status.
async fn bulk(client: &Client) -> Result<()> {
    for i in 0..BULK {
        let doc_type = TYPES[i % TYPES.len()];
        let status = STATUSES[(i / TYPES.len()) % STATUSES.len()];
        let title = format!("Sample {doc_type} {:03}", i + 1);
        let content = format!(
            "# {title}\n\nA sample {doc_type} document, status `{status}`, for trying the \
             web interface: paging, sorting and filters.\n\n- Item one\n- Item two\n"
        );
        let tags = json!({"tags": ["sample", doc_type]});
        create(client, "demo", (doc_type, status), &title, &content, tags).await?;
        if (i + 1) % 50 == 0 {
            say(&format!("{} sample documents", i + 1))?;
        }
    }
    Ok(())
}

/// Documents that show the renderer: diagrams, callouts, tables, tasks and
/// links between documents.
async fn showcase(client: &Client) -> Result<()> {
    let overview = "# Architecture overview\n\n\
        > [!note] About this document\n\
        > Sample content for the scratch server. See [[Release checklist]] and \
        [[Product backlog]].\n\n\
        ## Components\n\n\
        ```mermaid\n\
        flowchart LR\n\
        A[\"Agents\"] -->|MCP| S[\"JoeDocs server\"]\n\
        S --> V[\"Vault\"]\n\
        S --> H[\"History\"]\n\
        S --> D[\"Index\"]\n\
        ```\n\n\
        ## Sign-in\n\n\
        ```plantuml\n\
        @startuml\n\
        actor User\n\
        User -> Server : password and code\n\
        Server --> User : session\n\
        @enduml\n\
        ```\n\n\
        ## Decisions\n\n\
        | Decision | Why |\n\
        |---|---|\n\
        | Markdown files | Readable in Obsidian |\n\
        | Git history | Every revision kept |\n\n\
        > [!warning] Sample warning\n\
        > Callouts render with their own colour.\n\n\
        A ==highlight== and a #sample tag.\n";
    create(
        client,
        "demo",
        ("specs", "approved"),
        "Architecture overview",
        overview,
        // `team` is the demo project's own key, from its key file.
        json!({"tags": ["architecture"], "team": "platform", "x_owner": "dev"}),
    )
    .await?;
    say("showcase document")?;
    Ok(())
}

/// Plans at each stage of a 0.7.1 build, for the Board's marks (JD-128):
/// being built, fixing an amendment, built, and built after an amendment.
async fn builds(client: &Client) -> Result<()> {
    for (status, title, front_matter) in [
        (
            "in-progress",
            "Search ranking plan",
            json!({"implementation_status": "in-progress", "current_step": "STEP-03"}),
        ),
        (
            "in-progress",
            "Export formats plan",
            json!({"implementation_status": "fixing", "amendment": 2,
                   "current_step": "AMD02-STEP-01"}),
        ),
        (
            "review",
            "Mobile layout plan",
            json!({"implementation_status": "completed"}),
        ),
        (
            "review",
            "Offline sync plan",
            json!({"implementation_status": "completed", "amendment": 1}),
        ),
    ] {
        create(
            client,
            "demo",
            ("plans", status),
            title,
            &format!("# {title}\n\nSample plan for the Board's build marks.\n"),
            front_matter,
        )
        .await?;
    }
    say("plans being built and built")?;
    Ok(())
}

/// Three documents with several revisions each, for History and diffs.
async fn histories(client: &Client) -> Result<()> {
    let checklist = "# Release checklist\n\n- [ ] Changelog\n- [ ] Version\n- [ ] Tag\n";
    let (id, rev) = create(
        client,
        "demo",
        ("notes", "review"),
        "Release checklist",
        checklist,
        json!({}),
    )
    .await?;
    let rev = edit(client, &id, rev, "- [ ] Changelog", "- [x] Changelog").await?;
    let rev = edit(client, &id, rev, "- [ ] Version", "- [x] Version").await?;
    edit(client, &id, rev, "- [ ] Tag", "- [ ] Tag\n- [ ] Announce").await?;

    let tuning = "# Search tuning notes\n\nRanking: title first.\n\nOpen question: stemming.\n";
    let (id, rev) = create(
        client,
        "demo",
        ("research", "draft"),
        "Search tuning notes",
        tuning,
        json!({}),
    )
    .await?;
    let rev = edit(
        client,
        &id,
        rev,
        "Ranking: title first.",
        "Ranking: title first, then body.",
    )
    .await?;
    let rev = edit(
        client,
        &id,
        rev,
        "Open question: stemming.",
        "Stemming: on, with English rules.",
    )
    .await?;
    edit(
        client,
        &id,
        rev,
        "with English rules.",
        "with English rules.\n\nNext: phrase queries.",
    )
    .await?;

    let onboarding = "# Onboarding guide\n\n1. Install\n2. Sign in\n";
    let (id, rev) = create(
        client,
        "demo",
        ("home", "approved"),
        "Onboarding guide",
        onboarding,
        json!({}),
    )
    .await?;
    let rev = edit(client, &id, rev, "2. Sign in", "2. Sign in\n3. Add a key").await?;
    let rev = edit(client, &id, rev, "1. Install", "1. Install the binary").await?;
    edit(
        client,
        &id,
        rev,
        "3. Add a key",
        "3. Add a key\n4. Connect an agent",
    )
    .await?;
    say("documents with history")?;
    Ok(())
}

/// A multi-file document: a backlog with one file per item.
async fn backlog(client: &Client) -> Result<()> {
    let made = call(
        client,
        "new_document",
        json!({
            "project": "demo",
            "type": "notes",
            "status": "draft",
            "title": "Product backlog",
            "content": "# Product backlog\n\nOne file per item, each with its own `state`.\n",
            "summary": "Sample data",
        }),
    )
    .await?;
    let id = made["document_id"]
        .as_str()
        .ok_or("new_document returned no document_id")?
        .to_owned();
    let items = [
        ("items/dark-mode", "Dark mode", "planned"),
        ("items/export-pdf", "Export to PDF", "future"),
        ("items/bulk-edit", "Bulk edit", "in-progress"),
    ];
    for (file, title, state) in items {
        call(
            client,
            "new_document_file",
            json!({
                "document_id": id,
                "file": file,
                "content": format!("# {title}\n\nA sample backlog item.\n"),
                "front_matter": {"state": state, "kind": "feature"},
                "summary": "Sample data",
            }),
        )
        .await?;
    }
    say("multi-file backlog")?;
    Ok(())
}

/// A multi-file research document laid out as the research workflow writes
/// one, with files in directories and a nested one, for the Files panel.
/// Written last, so the other sample documents keep their IDs.
async fn research(client: &Client) -> Result<()> {
    let made = call(
        client,
        "new_document",
        json!({
            "project": "demo",
            "type": "research",
            "status": "draft",
            "title": "Research - Sample layout",
            "content": "# Research - Sample layout\n\nA sample research document: its files sit in folders, as the research workflow writes them.\n",
            "front_matter": with_required_keys("research", json!({})),
            "summary": "Sample data",
        }),
    )
    .await?;
    let id = made["document_id"]
        .as_str()
        .ok_or("new_document returned no document_id")?
        .to_owned();
    let files: Vec<Value> = [
        "brief",
        "plan",
        "report",
        "coordinator/state",
        "coordinator/tasks",
        "coordinator/log",
        "sources/S-001-official-guide",
        "sources/S-002-vendor-paper",
        "sources/S-003-survey",
        "sources/archive/S-000-superseded-draft",
        "notes/RQ-01",
        "notes/RQ-02",
        "critiques/methodology-sample",
        "critiques/citations-sample",
    ]
    .iter()
    .map(|file| {
        json!({
            "file": file,
            "content": format!("# {file}\n\nA sample file.\n"),
            "front_matter": with_file_model("research", file),
        })
    })
    .collect();
    call(
        client,
        "write_document_files",
        json!({"document_id": id, "files": files, "summary": "Sample data"}),
    )
    .await?;
    say("multi-file research with directories")?;
    Ok(())
}

/// A document that is then archived, for the Archive page.
async fn archived(client: &Client) -> Result<()> {
    let (id, _) = create(
        client,
        "demo",
        ("notes", "done"),
        "Old meeting notes",
        "# Old meeting notes\n\nKept only in the archive.\n",
        json!({}),
    )
    .await?;
    call(
        client,
        "archive_document",
        json!({"document_id": id, "reason": "Sample archived document"}),
    )
    .await?;
    say("archived document")?;
    Ok(())
}

/// A few documents in the second project.
async fn sandbox(client: &Client) -> Result<()> {
    let docs = [
        ("home", "approved", "Sandbox home"),
        ("ideas", "draft", "Try a new layout"),
        ("issues", "review", "Login button misaligned"),
        ("plans", "parked", "Later experiment"),
    ];
    for (doc_type, status, title) in docs {
        let content = format!("# {title}\n\nSample document in the sandbox project.\n");
        create(
            client,
            "sandbox",
            (doc_type, status),
            title,
            &content,
            json!({}),
        )
        .await?;
    }
    say("sandbox documents")?;
    Ok(())
}

/// `demo`'s own `AGENTS.md` and `ABOUT.md` (JD-89): two revisions of
/// `AGENTS.md`, a wiki link and a diagram, so the Project page, its
/// history and diffs, and the `AGENTS.md` notice on the Board and the
/// Overview have something to show.
async fn project_files(client: &Client) -> Result<()> {
    let writes = [
        (
            "AGENTS",
            "# Working on demo\n\nRead [[Sample plans 002]] before changing anything.\n\n- Plans go in `plans`, ideas in `ideas`.\n- Every change needs a review.\n",
            "Write the first instructions",
        ),
        (
            "ABOUT",
            "# About demo\n\nSample data for trying the web interface.\n\n```mermaid\nflowchart LR\n  I[Idea] --> P[Plan] --> B[Build] --> R[Review]\n```\n",
            "Say what the project is",
        ),
        (
            "AGENTS",
            "# Working on demo\n\nRead [[Sample plans 002]] before changing anything.\n\n- Plans go in `plans`, ideas in `ideas`.\n- Every change needs a review, and a plan for anything larger than a fix.\n",
            "Ask for a plan for larger changes",
        ),
    ];
    // The project's key file and fields were written first (JD-124), so
    // start from its revision now.
    let project = call(client, "get_project", json!({"project": "demo"})).await?;
    let mut expected = project["revision"]
        .as_u64()
        .ok_or("get_project returned no revision")?;
    for (file, content, summary) in writes {
        let written = call(
            client,
            "update_project",
            json!({
                "project": "demo",
                "file": file,
                "content": content,
                "expected_revision": expected,
                "summary": summary,
            }),
        )
        .await?;
        expected = written["revision"]
            .as_u64()
            .ok_or("update_project returned no revision")?;
    }
    say("demo's AGENTS.md and ABOUT.md")?;
    Ok(())
}

/// Adds a file to the multi-file document `id`.
async fn add_file(client: &Client, id: &str, file: &str, front_matter: Value) -> Result<()> {
    call(
        client,
        "new_document_file",
        json!({
            "document_id": id,
            "file": file,
            "content": format!("# {file}\n\nA sample file with links in its front matter.\n"),
            "front_matter": front_matter,
            "summary": "Sample data",
        }),
    )
    .await?;
    Ok(())
}

/// A sample document for the link map, with `front_matter`; returns its ID.
async fn linked(
    client: &Client,
    project: &str,
    kind: (&str, &str),
    title: &str,
    front_matter: Value,
) -> Result<String> {
    let content = format!("# {title}\n\nA sample document for the link map.\n");
    Ok(create(client, project, kind, title, &content, front_matter)
        .await?
        .0)
}

/// Sets front matter on a document.
async fn set(client: &Client, id: &str, front_matter: Value) -> Result<()> {
    call(
        client,
        "change_document_front_matter",
        json!({"document_id": id, "set": front_matter}),
    )
    .await?;
    Ok(())
}

/// The link map's documents (JD-122 STEP-03): the four pages to look at
/// are the plan "Delivery plan - Link map", its `builder/log` file, the hub
/// "Roadmap - link map sample", and the issue "Map labels clip".
async fn links(client: &Client) -> Result<()> {
    let hub = linked(
        client,
        "demo",
        ("notes", "approved"),
        "Roadmap - link map sample",
        json!({}),
    )
    .await?;
    let older = linked(
        client,
        "demo",
        ("plans", "superseded"),
        "Delivery plan - Link map, first sketch",
        json!({}),
    )
    .await?;
    let idea = linked(
        client,
        "demo",
        ("ideas", "approved"),
        "Link map on the document page",
        json!({"related": [hub]}),
    )
    .await?;
    let issue = linked(
        client,
        "demo",
        ("issues", "review"),
        "Nodes overlap on narrow screens",
        json!({}),
    )
    .await?;
    let long = linked(
        client,
        "demo",
        ("specs", "draft"),
        "A very long specification title that goes on and on, to see how a node cuts it and the card shows it whole",
        json!({}),
    )
    .await?;
    let wide = linked(
        client,
        "demo",
        ("research", "review"),
        "設計レビュー：リンクマップの表示と幅の広い文字の確認",
        json!({}),
    )
    .await?;
    let outside = linked(
        client,
        "sandbox",
        ("notes", "draft"),
        "Sandbox note the plan names",
        json!({}),
    )
    .await?;
    let made = call(
        client,
        "new_document",
        json!({
            "project": "demo",
            "type": "plans",
            "status": "approved",
            "title": "Delivery plan - Link map",
            "content": format!(
                "# Delivery plan - Link map\n\nBuilt from [[Link map on the document page]]; see {long} and {wide} for the details, and {hub} for where it fits.\n"
            ),
            "front_matter": {
                "planner_model": SAMPLE_MODEL,
                "source_ideas": [idea],
                "source_issues": [issue],
                "related": [hub, outside, "docs/link-map.md"],
            },
            "summary": "Sample data",
        }),
    )
    .await?;
    let plan = made["document_id"]
        .as_str()
        .ok_or("new_document returned no document_id")?
        .to_owned();
    // The predecessor names the plan as its successor, and the idea names
    // it back: linked both ways.
    set(client, &older, json!({"superseded_by": plan})).await?;
    set(client, &idea, json!({"related_plans": [plan]})).await?;
    plan_neighbours(client, &plan, &issue).await?;
    hub_links(client, &hub).await?;
    say("link map documents")?;
    Ok(())
}

/// The documents that name the link map's plan, and its sub-files' links.
async fn plan_neighbours(client: &Client, plan: &str, issue: &str) -> Result<()> {
    let review = linked(
        client,
        "demo",
        ("reviews", "done"),
        "Review - Link map build",
        json!({"related_plans": [plan]}),
    )
    .await?;
    add_file(
        client,
        plan,
        "builder/log",
        json!({"related": [issue, review]}),
    )
    .await?;
    add_file(
        client,
        plan,
        "amendments/01-labels",
        json!({"source_reviews": [review], "planner_model": SAMPLE_MODEL}),
    )
    .await?;
    linked(
        client,
        "demo",
        ("plans", "draft"),
        "Delivery plan - Link map, second take",
        json!({"previous_plan": plan}),
    )
    .await?;
    linked(
        client,
        "demo",
        ("issues", "draft"),
        "Map labels clip",
        json!({"related_plans": [plan]}),
    )
    .await?;
    Ok(())
}

/// A dozen documents name the hub: eight issues, more than a group shows,
/// then one of each of four other types.
async fn hub_links(client: &Client, hub: &str) -> Result<()> {
    for n in 0..12 {
        let doc_type = if n < 8 {
            "issues"
        } else {
            TYPES[n % TYPES.len()]
        };
        linked(
            client,
            "demo",
            (doc_type, STATUSES[n % STATUSES.len()]),
            &format!("Hub link sample {:02}", n + 1),
            json!({"related": [hub]}),
        )
        .await?;
    }
    Ok(())
}

/// Adds comment `content` to `id`, answering `reply_to` when given, and
/// returns its ID.
async fn comment(
    client: &Client,
    id: &str,
    content: &str,
    reply_to: Option<&str>,
) -> Result<String> {
    let mut args = json!({ "document_id": id, "content": content });
    if let Some(reply_to) = reply_to {
        args["reply_to"] = json!(reply_to);
    }
    let added = call(client, "add_comment", args).await?;
    Ok(added["comment_id"]
        .as_str()
        .ok_or("add_comment returned no comment_id")?
        .to_owned())
}

/// A plan in review with comments (JD-137): a question, its reply, an
/// edited comment, and two more the script removes, one of them restored.
/// Prints their IDs for the script.
async fn comments(client: &Client) -> Result<()> {
    let (id, _) = create(
        client,
        "demo",
        ("plans", "review"),
        "Delivery plan - Comments sample",
        "# Delivery plan - Comments sample\n\nA plan to comment on: see the **Comments** tab.\n",
        json!({}),
    )
    .await?;
    let question = comment(
        client,
        &id,
        "Question on STEP-02: does the migration need a backup first?",
        None,
    )
    .await?;
    comment(
        client,
        &id,
        "Yes: `docs/upgrading.md` says so, and the step now names it.",
        Some(&question),
    )
    .await?;
    let typo = comment(client, &id, "Typo in the scope: \"recieve\".", None).await?;
    call(
        client,
        "edit_comment",
        json!({ "comment_id": typo, "content": "Typo in the scope: \"recieve\" should be \"receive\"." }),
    )
    .await?;
    let removed = comment(
        client,
        &id,
        "An off-topic comment, removed by an administrator.",
        None,
    )
    .await?;
    let restored = comment(
        client,
        &id,
        "A comment removed by mistake, then restored.",
        None,
    )
    .await?;
    writeln!(
        std::io::stdout(),
        "comments to remove: {removed} {restored}"
    )?;
    say(&format!("comments on {id}"))
}

/// Adds a sub-file to the plan `id` with `content`.
async fn add_text_file(client: &Client, id: &str, file: &str, content: &str) -> Result<()> {
    call(
        client,
        "new_document_file",
        json!({ "document_id": id, "file": file, "content": content, "front_matter": with_file_model("plans", file),
                "summary": "Sample data" }),
    )
    .await?;
    Ok(())
}

/// Quick links (JD-138): the plan "Delivery plan - Quick links sample",
/// whose revisions, files and comment they name, and the note "Quick links
/// sample", which uses every form, resolved and not, with a comment that
/// links the plan's amendment.
/// The plan quick links name, with revisions, files (one archived, two
/// fitting one short form) and a comment. Returns its ID.
async fn quick_link_plan(client: &Client, title: &str) -> Result<String> {
    let (plan, _) = create(
        client,
        "demo",
        ("plans", "approved"),
        title,
        &format!("# {title}\n\nA plan whose revisions, files and comment quick links name.\n"),
        json!({}),
    )
    .await?;
    call(
        client,
        "append_to_document",
        json!({ "document_id": plan, "content": "A second revision.", "summary": "Sample data" }),
    )
    .await?;
    // Revision 3, 4 and 5: the files; 6: one archived.
    add_text_file(
        client,
        &plan,
        "amendments/01-review-fixes",
        "# Amendment 01 - Review fixes\n\nThe fixes a review asked for.\n",
    )
    .await?;
    add_text_file(
        client,
        &plan,
        "notes/x (draft)",
        "# Draft notes (x)\n\nA file with brackets in its name.\n",
    )
    .await?;
    add_text_file(client, &plan, "old/gone", "# Gone\n\nArchived next.\n").await?;
    call(
        client,
        "archive_document_file",
        json!({ "document_id": plan, "file": "old/gone", "reason": "Sample archived file" }),
    )
    .await?;
    // Revision 7 and 8: two amendments numbered 02, so `AMD02` fits both;
    // the second has no heading, so its links show its path.
    add_text_file(
        client,
        &plan,
        "amendments/02-scope",
        "# Amendment 02 - Scope\n\nOne amendment numbered 02.\n",
    )
    .await?;
    add_text_file(
        client,
        &plan,
        "amendments/02-wording",
        "Another amendment numbered 02, with no heading.\n",
    )
    .await?;
    comment(client, &plan, "A comment that quick links name.", None).await?;
    Ok(plan)
}

async fn quick_links(client: &Client) -> Result<()> {
    let title = "Delivery plan - Quick links sample";
    let plan = quick_link_plan(client, title).await?;
    let (gone, _) = create(
        client,
        "demo",
        ("notes", "done"),
        "Quick links sample - archived target",
        "# Archived target\n\nArchived, so links to it are unresolved.\n",
        json!({}),
    )
    .await?;
    call(
        client,
        "archive_document",
        json!({ "document_id": gone, "reason": "Sample archived document" }),
    )
    .await?;
    let p = &plan;
    let content = format!(
        "# Quick links sample\n\n\
         Every form of quick link (JD-138), as the web interface renders them.\n\n\
         ## Links\n\n\
         - The plan: (({p}))\n\
         - Its first revision: (({p}r1))\n\
         - A comment on it: (({p}-1))\n\
         - Its amendment by path: (({p}/amendments/01-review-fixes))\n\
         - The amendment at revision 3: (({p}r3/amendments/01-review-fixes.md))\n\
         - A file with brackets in its name: (({p}/notes/x (draft)))\n\
         - The path in another case: (({p}/AMENDMENTS/01-Review-Fixes))\n\
         - The amendment by its short form: (({p}/AMD01))\n\
         - A file with no heading, labelled by its path: (({p}/amendments/02-wording))\n\
         - The main file by its name: (({p}/{title}))\n\
         - The plan by wiki link: [[{title}]]\n\n\
         ## Unresolved (rest the pointer on one for the reason)\n\n\
         - No such document: ((DEMO-99999))\n\
         - An archived document: (({gone}))\n\
         - A revision past the latest: (({p}r999))\n\
         - A comment number never given: (({p}-99))\n\
         - A file the plan does not have: (({p}/amendments/09-none))\n\
         - An archived file: (({p}/old/gone))\n\
         - A file before it existed: (({p}r1/notes/x (draft)))\n\
         - A short form two files fit: (({p}/AMD02))\n\n\
         ## Text, never a link\n\n\
         - In code: `(({p}))`\n\
         - With a heading: (({p}/amendments/01-review-fixes#Scope))\n\
         - Lower case: ((demo-1))\n"
    );
    let (note, _) = create(
        client,
        "demo",
        ("notes", "draft"),
        "Quick links sample",
        &content,
        json!({}),
    )
    .await?;
    comment(
        client,
        &note,
        &format!("This comment links the plan's amendment: (({p}/amendments/01-review-fixes))."),
        None,
    )
    .await?;
    say(&format!(
        "quick links on {note}, naming {plan}; {plan}'s link map shows {note} linking in, from its text and its comment"
    ))
}

/// A brief (the type JD-141 added, editable in the browser), to try the
/// edit page on.
async fn briefs(client: &Client) -> Result<()> {
    let text = "# Faster search on phones\n\n## What\n\nSearch suggestions should show within a quarter of a second on a phone.\n\n## Why\n\nOn a slow connection the list lags behind the typing.\n\n## Done when\n\n- [ ] Measured on a phone\n- [ ] A plan cites this brief in `source_briefs`\n";
    create(
        client,
        "demo",
        ("briefs", "draft"),
        "Faster search on phones",
        text,
        json!({"tags": ["sample", "briefs"], "attention": "Brief waiting for a plan"}),
    )
    .await?;
    say("a brief")?;
    Ok(())
}

/// A plan with one step, for the approvals' samples.
fn small_plan(title: &str, outcome: &str) -> String {
    format!(
        "# Delivery plan - {title}\n\n> [!abstract] In short\n> {outcome} One step, no open decisions.\n\n## 1. Objective and outcome\n\n{outcome}\n\n## 11. Steps\n\n### STEP-01 - Measure first\n\n- **Objective:** know today's times.\n- **Verification:** the times are in the plan's log.\n\n## 14. Acceptance criteria\n\n- [ ] AC-01 Half the time of today.\n"
    )
}

/// The sample's person, signed in for the first time.
async fn person(server: &str) -> Result<Approver> {
    let user = std::env::var("SCRATCH_APPROVER").map_err(|_| "SCRATCH_APPROVER is not set")?;
    let password = std::env::var("SCRATCH_APPROVER_PASSWORD")
        .map_err(|_| "SCRATCH_APPROVER_PASSWORD is not set")?;
    Approver::sign_in(server, &user, &password).await
}

/// The front matter of a draft plan that asks for its approval.
fn asking() -> Value {
    json!({ "approval_requested": "Approve this plan", "implementation_status": "not-started",
        "build_ready": false, "blocking_decisions": 0 })
}

const APPROVALS_SAMPLE: &str = "Approvals sample";

/// Requests for approval and approvals of both kinds (JD-173). Returns the
/// ID of the plan with the approvals.
async fn approvals(client: &Client, person: &mut Approver) -> Result<String> {
    let title = "Approval request sample";
    let (waits, _) = create(
        client,
        "demo",
        ("plans", "draft"),
        &format!("Delivery plan - {title}"),
        &small_plan(title, "Search answers in half the time."),
        asking(),
    )
    .await?;

    let title = APPROVALS_SAMPLE;
    let (id, _) = create(
        client,
        "demo",
        ("plans", "draft"),
        &format!("Delivery plan - {title}"),
        &small_plan(title, "The Board opens in half the time."),
        asking(),
    )
    .await?;
    person
        .approve(&id, "Good. Measure on a phone as well.")
        .await?;
    // The agent marks it, builds it, and adds an amendment that the user
    // approved in the chat and then withdrew on the page, then one that asks.
    let mark = |file: Option<&str>, set: Value, summary: &str| {
        let mut args = json!({ "document_id": id, "set": set, "summary": summary });
        if let Some(file) = file {
            args["file"] = json!(file);
        }
        args
    };
    let approved = json!({ "status": "approved", "build_ready": true, "approved_by": person.name });
    let write = "change_document_front_matter";
    let mut record = mark(None, approved.clone(), "Approve delivery plan");
    record["approval"] = json!(format!("{id}-A1"));
    call(client, write, record).await?;
    let built = json!({ "status": "review", "implementation_status": "completed" });
    call(client, write, mark(None, built, "Build complete")).await?;
    let (first, second) = ("amendments/01-review-fixes", "amendments/02-phones");
    let amendment = "# Amendment 01 - Review fixes\n\n> [!abstract] In short\n> Fixes the two findings of the review.\n";
    add_text_file(client, &id, first, amendment).await?;
    call(
        client,
        write,
        mark(Some(first), approved, "Approve amendment 01"),
    )
    .await?;
    person
        .withdraw(&id, 3, "Too early: fix the first finding only.")
        .await?;
    let amendment =
        "# Amendment 02 - Phones\n\n> [!abstract] In short\n> The same times on a phone.\n";
    add_text_file(client, &id, second, amendment).await?;
    let asks = json!({ "status": "draft", "approval_requested": "Approve amendment 02" });
    call(
        client,
        write,
        mark(Some(second), asks, "Ask for the approval of amendment 02"),
    )
    .await?;
    say(&format!(
        "approvals: {waits} asks for one; {id} has one by {}, one an agent recorded and {} withdrew, and its amendment 02 asks",
        person.name, person.name
    ))?;
    Ok(id)
}

/// The ID of the plan that [`approvals`] wrote in an earlier run.
async fn approvals_sample(client: &Client) -> Result<String> {
    let title = format!("Delivery plan - {APPROVALS_SAMPLE}");
    let found = call(
        client,
        "search_documents",
        json!({ "project": "demo", "type": "plans", "query": format!("title:\"{APPROVALS_SAMPLE}\"") }),
    )
    .await?;
    let items = found["items"].as_array().ok_or("no items")?;
    let sample = items.iter().find(|item| item["title"] == title.as_str());
    let id = sample.and_then(|item| item["id"].as_str());
    Ok(id.ok_or(format!("no plan \"{title}\""))?.to_owned())
}

/// What a request can meet (JD-173 AMD01): a flag beside it, the person's
/// feedback, and quick links to the records of `plan`, the approvals' sample.
async fn requests(client: &Client, person: &mut Approver, plan: &str) -> Result<()> {
    let title = "Flag and request sample";
    let mut both = asking();
    both["attention"] = json!("Question: which phone do we measure on?");
    let (flagged, _) = create(
        client,
        "demo",
        ("plans", "draft"),
        &format!("Delivery plan - {title}"),
        &small_plan(title, "The Board opens in half the time on a phone."),
        both,
    )
    .await?;
    let title = "Feedback sample";
    let (answered, _) = create(
        client,
        "demo",
        ("plans", "draft"),
        &format!("Delivery plan - {title}"),
        &small_plan(title, "Pages print in half the time."),
        asking(),
    )
    .await?;
    person
        .feedback(
            &answered,
            "Please measure **printing on A5** too, in a step of its own.",
        )
        .await?;
    let text = format!(
        "# Approval links sample\n\nA quick link opens a record on the Approvals tab, also when you type it in the search box.\n\n- the user's approval: (({plan}-A1))\n- what the agent wrote for it: (({plan}-A2))\n- an approval given in a chat, withdrawn since: (({plan}-A3))\n- its withdrawal: (({plan}-A4))\n- none with this number: (({plan}-A99))\n"
    );
    let (links, _) = create(
        client,
        "demo",
        ("notes", "approved"),
        "Approval links sample",
        &text,
        json!({"tags": ["sample"]}),
    )
    .await?;
    say(&format!(
        "requests: {flagged} has a flag and a request, {answered} has feedback by {}, {links} links to the records of {plan}",
        person.name
    ))
}

/// A note with every heading level, for "On this page" (JD-171).
async fn headings(client: &Client) -> Result<()> {
    let text = "# Heading levels sample\n\nThe list beside this text shows levels 1 to 3, or as many as `admin.web_toc_depth` says. Links to the deeper ones still work, such as [the sixth](#h-the-sixth-level).\n\n## The second level\n\n### The third level\n\nThe last one in the list.\n\n#### The fourth level\n\n##### The fifth level\n\n###### The sixth level\n\nToo deep for the list.\n\n## The second level again\n\n### Another third level\n";
    let (id, _) = create(
        client,
        "demo",
        ("notes", "approved"),
        "Heading levels sample",
        text,
        json!({"tags": ["sample"]}),
    )
    .await?;
    say(&format!("every heading level on {id}"))
}
