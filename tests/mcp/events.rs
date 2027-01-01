//! The MCP Events extension (JD-164 STEP-04 and STEP-05, beta): `events/list` and
//! `events/stream` as they are on the wire.

use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use joedocs::clock::{Clock as _, format_timestamp};

use super::answers::{asking, revoke, send};
use super::*;

/// How long an event may take after its change (AC-01).
const SOON: Duration = Duration::from_secs(4);

/// What reading past the end of a complete reply gives.
const ENDED: &str = "the stream ended";

const SUBSCRIPTION: &str = "io.modelcontextprotocol/subscriptionId";

/// The default options, with a heartbeat of `heartbeat`, which a client
/// may choose in.
fn options(heartbeat: RangeInclusive<Duration>) -> ServerOptions {
    let mut options = ServerOptions::from_config(&Config::default());
    options.events.heartbeat = heartbeat;
    options
}

/// One open `events/stream`.
struct EventStream {
    reply: reqwest::Response,
    /// What came and is not read yet.
    text: String,
}

impl EventStream {
    /// Opens a stream, which must start with its confirmation. Returns
    /// both.
    async fn open(wire: &Wire, params: Value) -> TestResult<(Self, Value)> {
        let reply = wire.post("events/stream", &stream(&params)).await?;
        assert_eq!(reply.status(), 200);
        let mut stream = Self {
            reply,
            text: String::new(),
        };
        let first = stream.next(SOON).await?;
        if first["method"] != "notifications/events/active" {
            return Err(format!("not a confirmation: {first}").into());
        }
        Ok((stream, first["params"].clone()))
    }

    /// The next message, which must come within `limit`. Every message is
    /// one of the specification's, with its fields.
    async fn next(&mut self, limit: Duration) -> TestResult<Value> {
        let message = tokio::time::timeout(limit, self.read())
            .await
            .map_err(|_| format!("no message within {limit:?}"))??;
        like_the_specification(&message)?;
        Ok(message)
    }

    /// The next event's `params`, passing over heartbeats.
    async fn event(&mut self, limit: Duration) -> TestResult<Value> {
        let end = Instant::now() + limit;
        loop {
            let message = self
                .next(end.saturating_duration_since(Instant::now()))
                .await?;
            match message["method"].as_str() {
                Some("notifications/events/heartbeat") => {}
                Some("notifications/events/event") => return Ok(message["params"].clone()),
                _ => return Err(format!("not an event: {message}").into()),
            }
        }
    }

    /// Reads to the stream's end, passing over heartbeats. Returns the
    /// error it was terminated with, if it was. After that comes its
    /// result, and then the reply ends as it should.
    async fn end(&mut self) -> TestResult<Option<Value>> {
        let mut terminated = None;
        loop {
            let message = self.next(SOON).await?;
            match message["method"].as_str() {
                Some("notifications/events/heartbeat") if terminated.is_none() => {}
                Some("notifications/events/terminated") if terminated.is_none() => {
                    terminated = Some(message["params"]["error"].clone());
                }
                None => break,
                _ => return Err(format!("not the end: {message}").into()),
            }
        }
        match tokio::time::timeout(SOON, self.read()).await? {
            Err(ended) if ended.to_string() == ENDED => Ok(terminated),
            other => Err(format!("more after the result: {other:?}").into()),
        }
    }

    async fn read(&mut self) -> TestResult<Value> {
        loop {
            while let Some(end) = self.text.find('\n') {
                let line: String = self.text.drain(..=end).collect();
                let data = line.strip_prefix("data:").unwrap_or_default().trim();
                if !data.is_empty() {
                    return Ok(serde_json::from_str(data)?);
                }
            }
            let chunk = self.reply.chunk().await?.ok_or(ENDED)?;
            self.text.push_str(std::str::from_utf8(&chunk)?);
        }
    }
}

/// An `events/stream` request for `document.changed` with `params` over
/// its defaults.
fn stream(params: &Value) -> Value {
    let mut all = json!({
        "name": "document.changed",
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "raw", "version": "1"},
            "io.modelcontextprotocol/clientCapabilities": {},
        },
    });
    for (key, value) in params.as_object().cloned().unwrap_or_default() {
        all[key] = value;
    }
    json!({"jsonrpc": "2.0", "id": 7, "method": "events/stream", "params": all})
}

/// Checks a message against the specification's example of its kind: the
/// same fields, each of the same type, and the subscription's ID.
fn like_the_specification(message: &Value) -> TestResult<()> {
    fn compare(ours: &Value, example: &Value, at: &str) -> TestResult<()> {
        let (Some(ours), Some(example)) = (ours.as_object(), example.as_object()) else {
            let same = std::mem::discriminant(ours) == std::mem::discriminant(example);
            return if same {
                Ok(())
            } else {
                Err(format!("{at}: {ours} is not like {example}").into())
            };
        };
        let mut keys = [ours, example].map(|o| o.keys().collect::<Vec<_>>());
        for keys in &mut keys {
            keys.sort();
        }
        if keys[0] != keys[1] {
            return Err(format!("{at}: {:?} is not {:?}", keys[0], keys[1]).into());
        }
        for (key, value) in ours {
            // The payload is the event type's own.
            if key != "data" {
                compare(value, &example[key], &format!("{at}.{key}"))?;
            }
        }
        Ok(())
    }
    let examples: Value =
        serde_json::from_str(include_str!("../fixtures/events-extension/messages.json"))?;
    let kind = message["method"].as_str().map_or("result", |method| {
        method.trim_start_matches("notifications/events/")
    });
    compare(message, &examples[kind], kind)?;
    let meta = [&message["params"]["_meta"], &message["result"]["_meta"]];
    assert!(meta.iter().any(|m| m[SUBSCRIPTION] == 7), "{message}");
    Ok(())
}

/// Checks `value` against the parts of JSON Schema the payload schema
/// uses, and that it has no property the schema does not name.
fn fits(value: &Value, schema: &Value, at: &str) -> TestResult<()> {
    let kind = match value {
        Value::Object(_) => "object",
        Value::Array(_) => "array",
        Value::String(_) => "string",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "integer",
        Value::Null => "null",
    };
    let allowed = match &schema["type"] {
        Value::Array(kinds) => kinds.iter().any(|k| k == kind),
        one => one == kind,
    };
    if !allowed {
        return Err(format!("{at}: {value} is not {}", schema["type"]).into());
    }
    for required in schema["required"].as_array().into_iter().flatten() {
        let name = required.as_str().ok_or("a required name is not text")?;
        if value.get(name).is_none() {
            return Err(format!("{at}: no {name}").into());
        }
    }
    for (key, inner) in value.as_object().into_iter().flatten() {
        let named = schema["properties"].get(key);
        let named = named.ok_or_else(|| format!("{at}: {key} is not in the schema"))?;
        fits(inner, named, &format!("{at}.{key}"))?;
    }
    for (i, inner) in value.as_array().into_iter().flatten().enumerate() {
        fits(inner, &schema["items"], &format!("{at}[{i}]"))?;
    }
    Ok(())
}

/// The one event type, as `events/list` gives it.
async fn event_type(wire: &Wire) -> TestResult<Value> {
    let listed = wire.result("events/list", json!({})).await?;
    assert_eq!(listed["resultType"], "complete");
    let events = listed["events"].as_array().ok_or("no events")?;
    assert_eq!(events.len(), 1, "{listed}");
    Ok(events[0].clone())
}

async fn comment(client: &Client, id: &str) -> TestResult<Value> {
    let args = json!({"document_id": id, "content": "COMMENT-TEXT"});
    ok(client, "add_comment", args).await
}

async fn append(client: &Client, id: &str) -> TestResult<Value> {
    let args = json!({"document_id": id, "content": "BODY-TEXT", "summary": "SUMMARY-TEXT"});
    ok(client, "append_to_document", args).await
}

/// A review of the plan `of`.
async fn new_review(client: &Client, of: &str) -> TestResult<Value> {
    let args = json!({"project": "joedocs", "type": "reviews", "title": "Review TITLE-TEXT",
        "content": "BODY-TEXT",
        "front_matter": {"related_plans": [of], "reviewer_model": "unknown"}});
    ok(client, "new_document", args).await
}

/// JD-164 D-25, D-26: the extension is announced to a client on
/// 2026-07-28, which it needs, and lists one event with both its schemas.
#[tokio::test]
async fn events_are_announced_and_listed() {
    let server = start().await.unwrap();
    let url = format!("http://{}/mcp", server.addr);
    let client = connect_discover(&url, &server.reader).await.unwrap();
    let capabilities = serde_json::to_value(&client.peer_info().unwrap().capabilities).unwrap();
    assert_eq!(
        capabilities["extensions"]["io.modelcontextprotocol/events"],
        json!({})
    );
    client.cancel().await.unwrap();

    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let event = event_type(&wire).await.unwrap();
    assert_eq!(event["name"], "document.changed");
    assert_eq!(event["delivery"], json!(["push"]));
    for text in ["title", "description"] {
        assert_ne!(event[text].as_str().unwrap(), "");
    }
    let input = &event["inputSchema"];
    assert_eq!(input["type"], "object");
    assert_eq!(input["required"], json!(["document_id"]));
    assert_eq!(input["additionalProperties"], false);
    assert_eq!(event["payloadSchema"]["type"], "object");
    server.stop().await.unwrap();
}

/// JD-164 AC-20: with `events.extension = false`, nothing is announced,
/// `events/*` is refused, and `check_for_changes` still works.
#[tokio::test]
async fn with_events_off_nothing_is_announced_and_the_tool_still_works() {
    let mut options = ServerOptions::from_config(&Config::default());
    options.events.extension = false;
    let server = start_with_options(|_| Ok(()), options).await.unwrap();
    let url = format!("http://{}/mcp", server.addr);
    let client = connect_discover(&url, &server.writer).await.unwrap();
    let capabilities = serde_json::to_value(&client.peer_info().unwrap().capabilities).unwrap();
    assert!(
        capabilities["extensions"]
            .get("io.modelcontextprotocol/events")
            .is_none(),
        "{capabilities}"
    );
    new_plan(&client, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    for method in ["events/list", "events/stream"] {
        let mut request = stream(&json!({"arguments": {"document_id": "JD-1"}}));
        request["method"] = json!(method);
        let refused = Wire::message(wire.post(method, &request).await.unwrap())
            .await
            .unwrap();
        assert_eq!(refused["error"]["code"], -32601, "{refused}");
    }
    let sent = json!({"documents": [{"document_id": "JD-1"}]});
    let answer = ok(&client, "check_for_changes", sent).await.unwrap();
    assert_eq!(answer["documents"][0]["revision"], 1);
    client.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-164 AC-01, AC-02, AC-04 and AC-05: a comment, a revision, a review
/// written later and a later round of it each send one event, soon, that
/// fits the event's schema and holds no text.
#[tokio::test]
async fn a_stream_sends_what_changed_in_a_plan_and_its_reviews() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan TITLE-TEXT").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let schema = event_type(&wire).await.unwrap()["payloadSchema"].clone();
    let arguments = json!({"arguments": {"document_id": "JD-1"}, "cursor": null});
    let (mut stream, active) = EventStream::open(&wire, arguments).await.unwrap();
    assert_eq!(active["truncated"], false);
    assert_eq!(active["heartbeatMs"], 30_000);

    let mut cursors = vec![active["cursor"].clone()];
    let mut next = async |stream: &mut EventStream| {
        let event = stream.event(SOON).await.unwrap();
        assert_eq!(event["name"], "document.changed");
        // When it changed, by the store's clock, not when it was sent.
        let clock = FixedClock::at(1_793_000_000);
        assert_eq!(event["timestamp"], format_timestamp(clock.now()));
        assert_eq!(event["eventId"], event["cursor"], "{event}");
        assert!(!cursors.contains(&event["cursor"]), "{event}");
        cursors.push(event["cursor"].clone());
        fits(&event["data"], &schema, "data").unwrap();
        assert!(!event.to_string().contains("-TEXT"), "{event}");
        event["data"]["changes"].clone()
    };

    comment(&writer, "JD-1").await.unwrap();
    let changes = next(&mut stream).await;
    let client = changes[0]["comments"][0]["client"].clone();
    assert_eq!(
        changes,
        json!([{"document_id": "JD-1", "type": "plans", "revisions": [],
                "comments": [{"id": "JD-1-1", "author": "laptop", "client": client}]}])
    );

    let args = json!({"document_id": "JD-1", "expected_revision": 1,
                      "set": {"status": "review", "attention": "FLAG-TEXT"}});
    ok(&writer, "change_document_front_matter", args)
        .await
        .unwrap();
    let changes = next(&mut stream).await;
    assert_eq!(changes[0]["revisions"][0]["revision"], 2);
    assert_eq!(
        changes[0]["status"],
        json!({"from": "draft", "to": "review"})
    );
    assert_eq!(changes[0]["attention"], "set");
    assert_eq!(changes[0]["comments"], json!([]));

    new_review(&writer, "JD-1").await.unwrap();
    let changes = next(&mut stream).await;
    assert_eq!(changes.as_array().unwrap().len(), 1, "{changes}");
    assert_eq!(changes[0]["document_id"], "JD-2");
    assert_eq!(changes[0]["type"], "reviews");
    assert_eq!(changes[0]["review_of"], "JD-1");
    assert_eq!(changes[0]["new"], true);

    append(&writer, "JD-2").await.unwrap();
    let changes = next(&mut stream).await;
    assert_eq!(changes[0]["document_id"], "JD-2");
    assert_eq!(changes[0]["revisions"][0]["revision"], 2);
    assert!(changes[0].get("new").is_none(), "{changes}");
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-164 AC-01 and AC-02: a position sent back gives at once what came
/// after it, and nothing twice.
#[tokio::test]
async fn a_stream_goes_on_from_the_position_sent() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let from = |cursor: &Value| json!({"arguments": {"document_id": "jd-1"}, "cursor": cursor});
    let (stream, active) = EventStream::open(&wire, from(&Value::Null)).await.unwrap();
    drop(stream);
    comment(&writer, "JD-1").await.unwrap();

    let (mut stream, again) = EventStream::open(&wire, from(&active["cursor"]))
        .await
        .unwrap();
    assert_eq!(again["cursor"], active["cursor"]);
    assert_eq!(again["truncated"], false);
    let event = stream.event(Duration::from_secs(1)).await.unwrap();
    assert_eq!(event["data"]["changes"][0]["comments"][0]["id"], "JD-1-1");
    drop(stream);

    let (mut stream, _) = EventStream::open(&wire, from(&event["cursor"]))
        .await
        .unwrap();
    comment(&writer, "JD-1").await.unwrap();
    let next = stream.event(SOON).await.unwrap();
    let comments = next["data"]["changes"][0]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 1, "{next}");
    assert_eq!(comments[0]["id"], "JD-1-2");
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-173 AC-12: an approval and a withdrawal each send an event, without
/// any text; and a cursor from 0.7.8, which has no approvals, misses none.
#[tokio::test]
async fn a_stream_tells_of_approvals_also_from_a_cursor_of_0_7_8() {
    let config = super::approvals::config();
    let server = start_from(&config, |_| Ok(()), ServerOptions::from_config(&config))
        .await
        .unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let schema = event_type(&wire).await.unwrap()["payloadSchema"].clone();
    let from = |cursor: &Value| json!({"arguments": {"document_id": "JD-1"}, "cursor": cursor});
    let (mut stream, _) = EventStream::open(&wire, from(&Value::Null)).await.unwrap();

    let named = json!({"document_id": "JD-1",
        "set": {"status": "approved", "approved_by": "NAME-TEXT"}});
    ok(&writer, "change_document_front_matter", named)
        .await
        .unwrap();
    let event = stream.event(SOON).await.unwrap();
    fits(&event["data"], &schema, "data").unwrap();
    let approval = event["data"]["changes"][0]["approvals"][0].clone();
    assert_eq!(approval["id"], "JD-1-A1", "{event}");
    assert_eq!(approval["kind"], "recorded_by_key");
    assert_eq!(approval["revision"], 2);

    {
        let mut store = store_from(&server.root, &config).unwrap();
        store
            .create_user("joe", "$argon2id$x", &joedocs::auth::OsRandom)
            .unwrap();
        let joe = Actor::new("joe", "joedocs-web").with_user(store.user("joe").unwrap().id);
        store
            .withdraw_approval(&joe, "JD-1-A1", "REASON-TEXT", None)
            .unwrap();
    }
    let withdrawal = stream.event(SOON).await.unwrap();
    fits(&withdrawal["data"], &schema, "data").unwrap();
    let change = &withdrawal["data"]["changes"][0];
    assert_eq!(change["revisions"], json!([]), "{withdrawal}");
    assert_eq!(change["approvals"][0]["id"], "JD-1-A2");
    assert_eq!(change["approvals"][0]["withdraws"], "JD-1-A1");
    for told in [&event, &withdrawal] {
        assert!(!told.to_string().contains("-TEXT"), "{told}");
    }
    drop(stream);

    let (mut stream, active) = EventStream::open(&wire, from(&json!("1;JD-1:1:0")))
        .await
        .unwrap();
    assert_eq!(active["truncated"], false, "{active}");
    let event = stream.event(Duration::from_secs(1)).await.unwrap();
    let approvals = event["data"]["changes"][0]["approvals"].as_array().unwrap();
    assert_eq!(approvals.len(), 2, "{event}");
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-179 AC-13: answers sent and revoked each send an event, without any
/// text; and a cursor from 0.7.9, which has no answers, misses none.
#[tokio::test]
async fn a_stream_tells_of_answers_also_from_a_cursor_of_0_7_9() {
    let (server, writer) = asking().await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let schema = event_type(&wire).await.unwrap()["payloadSchema"].clone();
    let from = |cursor: &Value| json!({"arguments": {"document_id": "JD-1"}, "cursor": cursor});
    let (mut stream, _) = EventStream::open(&wire, from(&Value::Null)).await.unwrap();

    let given = [("D-02", "ANSWER-TEXT", "COMMENT-TEXT")];
    let id = send(&server, "wendy", None, &given, false).unwrap();
    let sent = stream.event(SOON).await.unwrap();
    fits(&sent["data"], &schema, "data").unwrap();
    let change = &sent["data"]["changes"][0];
    assert_eq!(change["answers"][0]["id"], id, "{sent}");
    assert_eq!(change["answers"][0]["status"], "submitted");

    revoke(&server, "wendy", &id).unwrap();
    let revoked = stream.event(SOON).await.unwrap();
    fits(&revoked["data"], &schema, "data").unwrap();
    let change = &revoked["data"]["changes"][0];
    assert_eq!(change["comments"], json!([]), "{revoked}");
    assert_eq!(change["answers"][0]["id"], id);
    assert_eq!(change["answers"][0]["status"], "revoked");
    for told in [&sent, &revoked] {
        assert!(!told.to_string().contains("-TEXT"), "{told}");
    }
    drop(stream);

    let (mut stream, active) = EventStream::open(&wire, from(&json!("2;JD-1:2:1:0")))
        .await
        .unwrap();
    assert_eq!(active["truncated"], false, "{active}");
    let event = stream.event(Duration::from_secs(1)).await.unwrap();
    let change = &event["data"]["changes"][0];
    assert_eq!(change["comments"], json!([]), "{event}");
    assert_eq!(change["answers"].as_array().unwrap().len(), 1, "{event}");
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-164 D-09: changes close together make one event, whatever else is
/// written meanwhile.
#[tokio::test]
async fn three_quick_comments_make_one_event() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    new_plan(&writer, "Another").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let arguments = json!({"arguments": {"document_id": "JD-1"}});
    let (mut stream, _) = EventStream::open(&wire, arguments).await.unwrap();
    // A change elsewhere does not start the wait for JD-1's.
    append(&writer, "JD-2").await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    for _ in 0..3 {
        comment(&writer, "JD-1").await.unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    let event = stream.event(SOON).await.unwrap();
    let changes = event["data"]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{event}");
    assert_eq!(changes[0]["comments"].as_array().unwrap().len(), 3);
    assert!(stream.event(Duration::from_secs(3)).await.is_err());
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-164 AC-03: while nothing changes, only heartbeats come, each within
/// the interval granted and with the position.
#[tokio::test]
async fn a_quiet_stream_sends_heartbeats_only() {
    let beat = Duration::from_millis(400);
    let server = start_with_options(|_| Ok(()), options(beat..=beat))
        .await
        .unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let arguments = json!({"arguments": {"document_id": "JD-1"}});
    let (mut stream, active) = EventStream::open(&wire, arguments).await.unwrap();
    assert_eq!(active["heartbeatMs"], 400);
    let mut last = Instant::now();
    for _ in 0..5 {
        let message = stream.next(beat * 3).await.unwrap();
        assert_eq!(
            message["method"], "notifications/events/heartbeat",
            "{message}"
        );
        assert_eq!(message["params"]["cursor"], active["cursor"]);
        assert!(last.elapsed() >= beat / 2, "{:?}", last.elapsed());
        last = Instant::now();
    }
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// A check that fails is told as an error the stream goes on from, and is
/// made again, so the change is not lost.
#[tokio::test]
async fn a_check_that_fails_is_made_again() {
    let beat = Duration::from_millis(400);
    let server = start_with_options(|_| Ok(()), options(beat..=beat))
        .await
        .unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let arguments = json!({"arguments": {"document_id": "JD-1"}});
    let (mut stream, _) = EventStream::open(&wire, arguments).await.unwrap();
    append(&writer, "JD-1").await.unwrap();
    // The index misses a table when the check comes.
    let conn = joedocs::db::open(&server.root.join("state/joedocs.db")).unwrap();
    conn.execute_batch("ALTER TABLE revision_files RENAME TO away")
        .unwrap();
    let error = loop {
        let message = stream.next(SOON).await.unwrap();
        if message["method"] != "notifications/events/heartbeat" {
            break message;
        }
    };
    assert_eq!(error["method"], "notifications/events/error", "{error}");
    assert_eq!(error["params"]["error"]["code"], -32603);
    assert!(!error.to_string().contains("revision_files"), "{error}");
    conn.execute_batch("ALTER TABLE away RENAME TO revision_files")
        .unwrap();
    let mut tries = 0;
    let event = loop {
        let message = stream.next(SOON).await.unwrap();
        if message["method"] == "notifications/events/event" {
            break message;
        }
        tries += 1;
        assert!(tries < 5, "{message}");
    };
    let changes = &event["params"]["data"]["changes"];
    assert_eq!(changes[0]["revisions"][0]["revision"], 2, "{event}");
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// A heartbeat of 10 to 30 seconds is granted: 30 unless the client asks
/// for less.
#[tokio::test]
async fn the_heartbeat_granted_is_within_bounds() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    for (asked, granted) in [
        (Value::Null, 30_000),
        (json!(1), 10_000),
        (json!(20_000), 20_000),
        (json!(600_000), 30_000),
    ] {
        let params = json!({"arguments": {"document_id": "JD-1"}, "heartbeatMs": asked});
        let (_, active) = EventStream::open(&wire, params).await.unwrap();
        assert_eq!(active["heartbeatMs"], granted, "{asked}");
    }
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// What `events/stream` refuses, with the specification's codes. A
/// document the key may not read gets the answer of one that is not there.
#[tokio::test]
async fn a_stream_is_refused_with_the_specification_s_codes() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let refused = async |params: Value| {
        let reply = wire.post("events/stream", &stream(&params)).await.unwrap();
        assert_eq!(reply.status(), 200);
        Wire::message(reply).await.unwrap()["error"].clone()
    };
    let error = refused(json!({"name": "document.created"})).await;
    assert_eq!(error["code"], -32023, "{error}");
    assert_eq!(error["data"], json!({"kind": "event"}));
    for arguments in [
        Value::Null,
        json!({}),
        json!({"document_id": 1}),
        json!({"document_id": "Plan"}),
        json!({"document_id": "JD-1", "project": "joedocs"}),
    ] {
        let error = refused(json!({"arguments": arguments})).await;
        assert_eq!(error["code"], -32602, "{arguments}: {error}");
    }
    let mut hidden = Vec::new();
    for id in ["SC-1", "JD-99"] {
        let error = refused(json!({"arguments": {"document_id": id}})).await;
        assert_eq!(error["code"], -32024, "{error}");
        hidden.push(error.to_string().replace(id, "ID"));
    }
    assert_eq!(hidden[0], hidden[1]);

    // The deliveries that are not offered.
    for (method, mode) in [("events/poll", "poll"), ("events/subscribe", "webhook")] {
        let mut request = stream(&json!({"arguments": {"document_id": "JD-1"}}));
        request["method"] = json!(method);
        let reply = wire.post(method, &request).await.unwrap();
        let error = Wire::message(reply).await.unwrap()["error"].clone();
        assert_eq!(error["code"], -32026, "{error}");
        assert_eq!(
            error["data"],
            json!({"feature": "deliveryMode", "value": mode})
        );
    }
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// The `Mcp-Name` header must name the event, as the specification says.
#[tokio::test]
async fn a_stream_needs_the_mcp_name_header() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let body = stream(&json!({"arguments": {"document_id": "JD-1"}})).to_string();
    for (name, status) in [
        (None, 400),
        (Some("document.created"), 400),
        (Some("document.changed"), 200),
        (Some("=?base64?ZG9jdW1lbnQuY2hhbmdlZA==?="), 200),
        (Some("=?base64?ZG9jdW1lbnQuY3JlYXRlZA==?="), 400),
    ] {
        let mut request = reqwest::Client::new()
            .post(format!("http://{}/mcp", server.addr))
            .header("Authorization", format!("Bearer {}", server.reader))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "events/stream");
        if let Some(name) = name {
            request = request.header("Mcp-Name", name);
        }
        let reply = request.body(body.clone()).send().await.unwrap();
        assert_eq!(reply.status(), status, "{name:?}");
        if status == 400 {
            let refused = Wire::message(reply).await.unwrap();
            assert_eq!(refused["error"]["code"], -32020, "{refused}");
        }
    }
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// An older protocol has no Events: they are not announced to its clients,
/// and `events/*` is refused as a server without them refuses it.
#[tokio::test]
async fn an_older_protocol_has_no_events() {
    let server = start().await.unwrap();
    let client = server.client(&server.reader).await.unwrap();
    let capabilities = serde_json::to_value(&client.peer_info().unwrap().capabilities).unwrap();
    assert!(
        capabilities["extensions"]
            .get("io.modelcontextprotocol/events")
            .is_none(),
        "{capabilities}"
    );
    client.cancel().await.unwrap();
    let wire = Wire::open(&server, "2025-11-25").await.unwrap();
    for method in ["events/list", "events/stream"] {
        let params = json!({"name": "document.changed", "arguments": {"document_id": "JD-1"}});
        let body = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
        let refused = Wire::message(wire.post(method, &body).await.unwrap())
            .await
            .unwrap();
        assert_eq!(refused["error"]["code"], -32601, "{refused}");
    }
    server.stop().await.unwrap();
}

/// The error of a refused `events/stream` with `params`.
async fn refusal(wire: &Wire, params: Value) -> TestResult<Value> {
    let reply = wire.post("events/stream", &stream(&params)).await?;
    Ok(Wire::message(reply).await?["error"].clone())
}

/// JD-164 AC-06, D-13: a key has at most 16 streams, and a closed one frees
/// its place. Another key has its own.
#[tokio::test]
async fn a_key_has_at_most_sixteen_streams() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let arguments = json!({"arguments": {"document_id": "JD-1"}});
    let mut streams = Vec::new();
    for _ in 0..16 {
        let (stream, _) = EventStream::open(&wire, arguments.clone()).await.unwrap();
        streams.push(stream);
    }
    let refused = refusal(&wire, arguments.clone()).await.unwrap();
    assert_eq!(refused["code"], -32025, "{refused}");
    let limit = json!({"limit": "subscriptionsPerKey", "max": 16});
    assert_eq!(refused["data"], limit);
    let other = Wire::to(server.addr, &server.writer, "2026-07-28")
        .await
        .unwrap();
    EventStream::open(&other, arguments.clone()).await.unwrap();

    drop(streams.pop());
    let end = Instant::now() + SOON;
    while let Err(error) = EventStream::open(&wire, arguments.clone()).await {
        assert!(Instant::now() < end, "the place is still taken: {error}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(streams);
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-164 AC-06, D-13: a stream ends for good when its key is revoked or
/// rotated, or loses the project: at the next heartbeat when nothing
/// changes, and before the next event, which is not sent.
#[tokio::test]
async fn a_stream_ends_when_its_key_loses_access() {
    let revoke: &[&str] = &["key", "revoke", "viewer"];
    let rotate: &[&str] = &["key", "rotate", "viewer"];
    let ungrant: &[&str] = &["key", "ungrant", "viewer", "joedocs"];
    let no_key = "the API key is not valid or has been revoked";
    let no_document = "no document JD-1 that this key may read";
    let beat = Duration::from_millis(400);
    let long = Duration::from_secs(30);
    for (beat, command, reason) in [
        (beat, revoke, no_key),
        (beat, ungrant, no_document),
        (long, revoke, no_key),
        (long, rotate, no_key),
        (long, ungrant, no_document),
    ] {
        let server = start_with_options(|_| Ok(()), options(beat..=beat))
            .await
            .unwrap();
        let writer = server.client(&server.writer).await.unwrap();
        new_plan(&writer, "Plan").await.unwrap();
        let wire = Wire::open(&server, "2026-07-28").await.unwrap();
        let arguments = json!({"arguments": {"document_id": "JD-1"}});
        let (mut stream, _) = EventStream::open(&wire, arguments).await.unwrap();
        admin_output(&server.root, command).unwrap();
        if beat == long {
            comment(&writer, "JD-1").await.unwrap();
        }
        let error = stream.end().await.unwrap().expect("terminated");
        let forbidden = json!({
            "code": -32024, "message": "Forbidden", "data": {"reason": reason},
        });
        assert_eq!(error, forbidden, "{command:?} {beat:?}");
        writer.cancel().await.unwrap();
        server.stop().await.unwrap();
    }
}

/// JD-164 AC-06, D-13: when the document is archived, a last event says so
/// and the stream ends for good. A client that was away gets the same.
#[tokio::test]
async fn an_archived_document_ends_its_stream() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let mut params = json!({"arguments": {"document_id": "JD-1"}});
    let (mut stream, active) = EventStream::open(&wire, params.clone()).await.unwrap();
    let args = json!({"document_id": "JD-1", "reason": "Done"});
    ok(&writer, "archive_document", args).await.unwrap();
    let archived = json!({
        "code": -32024, "message": "Forbidden", "data": {"reason": "JD-1 is archived"},
    });
    let event = stream.event(SOON).await.unwrap();
    assert_eq!(event["data"]["changes"][0]["archived"], true, "{event}");
    assert_eq!(stream.end().await.unwrap(), Some(archived.clone()));

    params["cursor"] = active["cursor"].clone();
    let (mut stream, _) = EventStream::open(&wire, params.clone()).await.unwrap();
    assert_eq!(stream.event(SOON).await.unwrap(), event, "the same event");
    assert_eq!(stream.end().await.unwrap(), Some(archived.clone()));

    // Nothing more can come: from now, and from after the last event.
    for cursor in [json!(null), event["cursor"].clone()] {
        params["cursor"] = cursor;
        assert_eq!(refusal(&wire, params.clone()).await.unwrap(), archived);
    }
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-164 REQ-05: a position the server cannot read, or that is ahead of
/// the store, starts from now, and the client is told that events may be
/// missing.
#[tokio::test]
async fn a_position_the_server_cannot_use_starts_from_now() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    append(&writer, "JD-1").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let from = |cursor: &Value| json!({"arguments": {"document_id": "JD-1"}, "cursor": cursor});
    let (_, active) = EventStream::open(&wire, from(&json!(null))).await.unwrap();
    assert_eq!(active["truncated"], false);
    let now = active["cursor"].as_str().unwrap();
    for cursor in [
        "",
        &now.replace("JD-1", "JD-2"),
        &now.replace(":2:", ":9:"),
        &now.replace(":0", ":9"),
    ] {
        let (_, active) = EventStream::open(&wire, from(&json!(cursor)))
            .await
            .unwrap();
        assert_eq!(active["truncated"], true, "{cursor}");
        assert_eq!(active["cursor"], now, "{cursor}");
    }
    let (mut stream, _) = EventStream::open(&wire, from(&json!("elsewhere")))
        .await
        .unwrap();
    comment(&writer, "JD-1").await.unwrap();
    let event = stream.event(SOON).await.unwrap();
    let change = &event["data"]["changes"][0];
    assert_eq!(change["comments"][0]["id"], "JD-1-1", "{event}");
    assert_eq!(change["revisions"], json!([]), "only what is new");
    // The position of a confirmation has the reviews there are, so none of
    // them is new to a client that comes back with it.
    new_review(&writer, "JD-1").await.unwrap();
    let (_, active) = EventStream::open(&wire, from(&json!("elsewhere")))
        .await
        .unwrap();
    let now = active["cursor"].as_str().unwrap();
    assert!(now.contains("JD-2:1:0"), "{now}");
    // One it can use is kept, though it is behind.
    let behind = json!(now.replace(":2:", ":1:"));
    let (_, active) = EventStream::open(&wire, from(&behind)).await.unwrap();
    assert_eq!(active["truncated"], false);
    assert_eq!(active["cursor"], behind);
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// JD-164 STEP-05: a client may say how old the changes it still wants are.
#[tokio::test]
async fn an_age_limit_leaves_out_older_changes() {
    let server = start().await.unwrap();
    let writer = server.client(&server.writer).await.unwrap();
    new_plan(&writer, "Plan").await.unwrap();
    let wire = Wire::open(&server, "2026-07-28").await.unwrap();
    let mut params = json!({"arguments": {"document_id": "JD-1"}});
    let (_, start) = EventStream::open(&wire, params.clone()).await.unwrap();
    append(&writer, "JD-1").await.unwrap();
    append(&writer, "JD-1").await.unwrap();
    let conn = joedocs::db::open(&server.root.join("state/joedocs.db")).unwrap();
    conn.execute_batch(
        "UPDATE revisions SET created_at = '2020-01-01T00:00:00Z' WHERE revision < 3",
    )
    .unwrap();

    params["maxAgeMs"] = json!(60_000);
    let (_, active) = EventStream::open(&wire, params.clone()).await.unwrap();
    assert_eq!(active["truncated"], false, "ignored with no position");
    params["cursor"] = start["cursor"].clone();
    for (age, truncated, revisions) in [(60_000, true, vec![3]), (u64::MAX, false, vec![2, 3])] {
        params["maxAgeMs"] = json!(age);
        let (mut stream, active) = EventStream::open(&wire, params.clone()).await.unwrap();
        assert_eq!(active["truncated"], truncated, "{age}");
        assert_eq!(active["cursor"] == start["cursor"], !truncated, "{age}");
        let event = stream.event(SOON).await.unwrap();
        let listed: Vec<_> = event["data"]["changes"][0]["revisions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["revision"].as_u64().unwrap())
            .collect();
        assert_eq!(listed, revisions, "{event}");
    }
    params["maxAgeMs"] = json!(-1);
    assert_eq!(refusal(&wire, params).await.unwrap()["code"], -32602);
    writer.cancel().await.unwrap();
    server.stop().await.unwrap();
}

/// The binary on a store of its own.
struct Binary {
    dir: TempDir,
}

/// A running `joedocs serve`.
struct Serving {
    child: std::process::Child,
    addr: std::net::SocketAddr,
}

impl Binary {
    fn new() -> TestResult<Self> {
        let binary = Self {
            dir: TempDir::new()?,
        };
        admin_output(binary.dir.path(), &["init"])?;
        admin_output(
            binary.dir.path(),
            &["project", "add", "joedocs", "--key", "JD"],
        )?;
        Ok(binary)
    }

    fn key(&self, name: &str, grant: &str) -> TestResult<String> {
        let args = ["key", "create", name, "--grant", grant];
        let printed = admin_output(self.dir.path(), &args)?;
        Ok(printed.lines().last().ok_or("no token")?.to_owned())
    }

    fn serve(&self) -> TestResult<Serving> {
        use std::io::{BufRead as _, BufReader};
        let root = self.dir.path();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_joedocs"));
        command
            .env_clear()
            .env("HOME", root)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("JOEDOCS__STORAGE__HOME", root.join("vault"))
            .env("JOEDOCS__STORAGE__STATE_DIR", root.join("state"))
            .env("JOEDOCS__SERVER__BIND", "127.0.0.1:0")
            .current_dir(root);
        if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
            command.env("LLVM_PROFILE_FILE", profile);
        }
        let mut child = command
            .arg("serve")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().ok_or("no output")?).read_line(&mut line)?;
        let addr = line
            .trim()
            .trim_start_matches("JoeDocs MCP endpoint: http://")
            .trim_end_matches("/mcp")
            .parse()?;
        Ok(Serving { child, addr })
    }
}

impl Serving {
    fn terminate(&self) -> TestResult<()> {
        let id = self.child.id().to_string();
        let sent = std::process::Command::new("kill")
            .args(["-TERM", &id])
            .status()?;
        assert!(sent.success());
        Ok(())
    }

    /// Waits for the server to stop by itself, for at most `limit`.
    async fn stopped(mut self, limit: Duration) -> TestResult<()> {
        let end = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait()? {
                assert!(status.success(), "{status}");
                return Ok(());
            }
            if Instant::now() > end {
                self.child.kill()?;
                return Err(format!("still running after {limit:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// JD-164 AC-07, D-12: a server told to stop ends its streams with the
/// specification's empty result, and never as terminated, which would
/// remove the subscription. It stops within 5 seconds. After a restart the
/// old position gives every change that was missed.
#[tokio::test]
async fn a_restart_ends_streams_and_loses_nothing() {
    let binary = Binary::new().unwrap();
    let writer = binary.key("laptop", "joedocs:write").unwrap();
    let reader = binary.key("viewer", "joedocs:read").unwrap();
    let serving = binary.serve().unwrap();
    let url = format!("http://{}/mcp", serving.addr);
    let client = connect(&url, &writer).await.unwrap();
    new_plan(&client, "Plan").await.unwrap();
    client.cancel().await.unwrap();
    let wire = Wire::to(serving.addr, &reader, "2026-07-28").await.unwrap();
    let mut params = json!({"arguments": {"document_id": "JD-1"}});
    let mut streams = Vec::new();
    for _ in 0..3 {
        streams.push(EventStream::open(&wire, params.clone()).await.unwrap());
    }
    serving.terminate().unwrap();
    for (stream, _) in &mut streams {
        assert_eq!(stream.end().await.unwrap(), None, "not terminated");
    }
    serving.stopped(Duration::from_secs(5)).await.unwrap();

    let serving = binary.serve().unwrap();
    let url = format!("http://{}/mcp", serving.addr);
    let client = connect(&url, &writer).await.unwrap();
    comment(&client, "JD-1").await.unwrap();
    append(&client, "JD-1").await.unwrap();
    client.cancel().await.unwrap();
    let wire = Wire::to(serving.addr, &reader, "2026-07-28").await.unwrap();
    params["cursor"] = streams[0].1["cursor"].clone();
    let (mut stream, active) = EventStream::open(&wire, params).await.unwrap();
    assert_eq!(active["truncated"], false);
    let event = stream.event(SOON).await.unwrap();
    let change = &event["data"]["changes"][0];
    assert_eq!(change["comments"][0]["id"], "JD-1-1", "{event}");
    assert_eq!(change["revisions"][0]["revision"], 2, "{event}");
    // A client that has gone does not keep the server either.
    drop(stream);
    serving.terminate().unwrap();
    serving.stopped(Duration::from_secs(5)).await.unwrap();
}
