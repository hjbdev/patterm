//! Antigravity (ACP) projection goldens: the Rust driver and projection must
//! show what the TypeScript host, service and client normalisers show for the
//! same native updates.
//!
//! How the goldens were made: `tests/golden/capture-acp.ts` runs the real
//! TypeScript ACP Integrated host in-process against
//! `tests/golden/fake-agy.mjs`, which replays each synthetic fixture in
//! `tests/fixtures/acp/<name>.json`. It sends the fixture's prompts with fixed
//! client uuids, waits for each turn's `mark-<n>` title, then reads the
//! snapshot and every older page through `AcpProviderService` and the client
//! normalisers (`normalisePermissions`, `normaliseForms`, `normaliseTasks`,
//! `normaliseUsage`), writing `<name>.golden.json`. Rerun it after changing a
//! fixture; the commands are at the top of the script.
//!
//! This binary is also its own fake `agy acp` and replays the same fixtures.
//! Both sides apply the normalisations `claude_projection.rs` lists, and
//! these, each needed for the comparison rather than hiding a difference:
//!
//! - uuids are also masked in history cursors, which carry the host's id;
//!   chunk and notice rows have random ids, so the order of rows still shows;
//! - empty `attachments` are dropped: the TS prompt row carries `[]`;
//! - notice rows lose `createdAt`: the Rust transcript stamps every row, the
//!   TS host never stamped its notices;
//! - task output `version`s are `<version>`: a file's carries its
//!   modification time, and TypeScript hashed others with SHA-1 where Rust
//!   uses SHA-256, neither of which leaves the host.
//!
//! A fixture's `task_files` are written under agy's brain directory after
//! the snapshot, and each of its `task_outputs` is read as the task drawer
//! reads it: `AcpProviderService.taskOutput` in TypeScript, `task_query` and
//! `read_task_output` in Rust. A refusal is recorded as its `error` text.

#![expect(
    clippy::unwrap_used,
    reason = "a fixture that misbehaves fails its test"
)]

mod support;

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use patterm_harness::Event;
use patterm_harness::acp::projection::{AcpProjection, read_task_output};
use patterm_harness::acp::{AcpDriver, AcpEvent, AcpLaunch, AcpStatus};
use serde_json::{Map, Value, json};
use support::Scratch;
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

const FIXTURE: &str = "PATTERM_GOLDEN_FIXTURE";
const TIMES: [&str; 5] = [
    "createdAt",
    "completedAt",
    "observedAt",
    "lastModelActivityAt",
    "lastTurnBoundaryAt",
];

type Events = UnboundedReceiver<Event<AcpEvent>>;

fn main() -> ExitCode {
    support::main(
        fake,
        &[
            ("rows", || Box::pin(golden("rows"))),
            ("pending", || Box::pin(golden("pending"))),
            ("paging", || Box::pin(golden("paging"))),
            ("splice", || Box::pin(golden("splice"))),
        ],
    )
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp")
}

fn prompt_id(index: usize) -> Uuid {
    Uuid::parse_str(&format!("00000000-0000-4000-8000-{:012}", index + 1)).unwrap()
}

async fn golden(name: &str) {
    let fixture_path = fixtures().join(format!("{name}.json"));
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(&fixture_path).unwrap()).unwrap();
    let scratch = Scratch::new(&format!("acp-golden-{name}"));
    let brain = scratch.0.join("brain");
    std::fs::create_dir_all(&brain).unwrap();
    let mcp_servers: Vec<Value> = fixture["mcpServers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let names = mcp_servers
        .iter()
        .filter_map(|server| server["name"].as_str().map(str::to_owned))
        .collect();
    let launch = AcpLaunch {
        executable: support::executable(),
        cwd: scratch.0.clone(),
        env: vec![
            (support::FAKE.into(), "agy".into()),
            (FIXTURE.into(), fixture_path.to_string_lossy().into_owned()),
        ],
        resume_id: None,
        context: "Synthetic context".into(),
        model: None,
        reasoning: None,
        restore_saved_settings: false,
        mcp_servers,
        settings_directory: scratch.0.join("settings"),
        brain: brain.clone(),
        capture: None,
    };
    let (driver, mut events) = AcpDriver::start(launch).unwrap();
    let mut projection = AcpProjection::new(Some(scratch.0.join("images")), names);
    drain_until(&driver, &mut events, &mut projection, |driver| {
        driver.snapshot().status == AcpStatus::Idle
    })
    .await;
    for (index, turn) in fixture["turns"].as_array().unwrap().iter().enumerate() {
        let text = turn["prompt"].as_str().unwrap().to_owned();
        let id = prompt_id(index);
        projection.prompt(&id.to_string(), &[]);
        let prompt = driver.prompt(
            id,
            text.clone(),
            vec![ContentBlock::Text(TextContent::new(text))],
        );
        tokio::pin!(prompt);
        loop {
            tokio::select! {
                result = &mut prompt => { result.unwrap(); break; }
                Some(event) = events.recv() => projection.apply(&event.event, &driver.snapshot()),
            }
        }
        let mark = format!("mark-{}", index + 1);
        drain_until(&driver, &mut events, &mut projection, |driver| {
            driver.snapshot().controls.title.as_deref() == Some(mark.as_str())
        })
        .await;
    }
    // The TS host settles its end-of-turn status on the next tick.
    tokio::time::sleep(Duration::from_millis(50)).await;
    while let Ok(event) = events.try_recv() {
        projection.apply(&event.event, &driver.snapshot());
    }
    let snapshot = projection.snapshot(&driver.snapshot());
    let mut older = Vec::new();
    let mut cursor = snapshot.history_cursor.clone();
    while let Some(next) = cursor {
        let page = projection.older(&next).unwrap();
        let mut entry = json!({ "messages": page.messages });
        if let Some(cursor) = &page.cursor {
            entry["cursor"] = json!(cursor);
        }
        older.push(entry);
        cursor = page.cursor;
    }
    // Written after the snapshot, as the capture does, so the driver's
    // trackers cannot change it.
    write_task_files(&fixture, &brain);
    let mut outputs = Map::new();
    for task_id in fixture["task_outputs"].as_array().into_iter().flatten() {
        let task_id = task_id.as_str().unwrap();
        let query = projection.task_query(&driver, &brain, task_id);
        let output = read_task_output(query, task_id, None, None)
            .await
            .map_or_else(
                |error| json!({ "error": error.to_string() }),
                |output| serde_json::to_value(output).unwrap(),
            );
        outputs.insert(task_id.into(), output);
    }
    driver.stop().await;
    let mut actual = serde_json::to_value(&snapshot).unwrap();
    actual["older"] = Value::Array(older);
    if fixture.get("task_outputs").is_some() {
        actual["taskOutputs"] = Value::Object(outputs);
    }
    let actual = normalise(actual);
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures().join(format!("{name}.golden.json"))).unwrap(),
    )
    .unwrap();
    let mut differences = Vec::new();
    diff("", &golden, &actual, &mut differences);
    assert!(
        differences.is_empty(),
        "{name} differs from its golden:\n{}",
        differences.join("\n")
    );
}

// `$BRAIN` is agy's brain directory. A string is written as is, a list as
// JSONL, anything else as JSON.
fn write_task_files(fixture: &Value, brain: &Path) {
    for (name, content) in fixture["task_files"].as_object().into_iter().flatten() {
        let file = brain.join(name.split_once('/').unwrap().1);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let body = match content {
            Value::String(text) => text.clone(),
            Value::Array(lines) => lines.iter().map(|line| format!("{line}\n")).collect(),
            other => other.to_string(),
        };
        std::fs::write(file, body).unwrap();
    }
}

async fn drain_until(
    driver: &AcpDriver,
    events: &mut Events,
    projection: &mut AcpProjection,
    done: impl Fn(&AcpDriver) -> bool,
) {
    loop {
        while let Ok(event) = events.try_recv() {
            projection.apply(&event.event, &driver.snapshot());
        }
        if done(driver) {
            while let Ok(event) = events.try_recv() {
                projection.apply(&event.event, &driver.snapshot());
            }
            return;
        }
        match tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
            Ok(Some(event)) => projection.apply(&event.event, &driver.snapshot()),
            Ok(None) => panic!("driver closed"),
            Err(_) => panic!("timed out"),
        }
    }
}

fn normalise(value: Value) -> Value {
    let Value::Object(top) = normalise_value(value, "") else {
        unreachable!()
    };
    Value::Object(
        top.into_iter()
            .filter(|(key, value)| {
                key != "revision" && !value.as_array().is_some_and(Vec::is_empty)
            })
            .collect(),
    )
}

fn normalise_value(value: Value, key: &str) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| normalise_value(item, ""))
                .collect(),
        ),
        Value::Object(row) => {
            let notice = row.get("kind") == Some(&json!("notice"));
            let mut out = Map::new();
            for (name, item) in row {
                if item.is_null() || (notice && name == "createdAt") {
                    continue;
                }
                let item = if key == "controls" && name == "revision" {
                    json!("<revision>")
                } else {
                    normalise_value(item, &name)
                };
                out.insert(name, item);
            }
            Value::Object(out)
        }
        Value::String(_) if TIMES.contains(&key) => json!("<time>"),
        Value::String(_) if key == "version" => json!("<version>"),
        Value::String(text) if matches!(key, "id" | "cursor" | "historyCursor") => {
            Value::String(mask_uuids(&text))
        }
        other => other,
    }
}

fn mask_uuids(text: &str) -> String {
    let shape = [8, 4, 4, 4, 12];
    let mut out = String::new();
    let mut rest = text;
    'scan: while !rest.is_empty() {
        let bytes = rest.as_bytes();
        let mut position = 0;
        for (index, length) in shape.iter().enumerate() {
            if !bytes
                .get(position..position + length)
                .is_some_and(|part| part.iter().all(u8::is_ascii_hexdigit))
            {
                break;
            }
            position += length;
            if index < 4 {
                if bytes.get(position) != Some(&b'-') {
                    break;
                }
                position += 1;
            } else {
                out.push_str("<uuid>");
                rest = &rest[position..];
                continue 'scan;
            }
        }
        let mut characters = rest.chars();
        if let Some(character) = characters.next() {
            out.push(character);
        }
        rest = characters.as_str();
    }
    out
}

fn diff(path: &str, golden: &Value, actual: &Value, out: &mut Vec<String>) {
    match (golden, actual) {
        (Value::Object(left), Value::Object(right)) => {
            for key in left
                .keys()
                .chain(right.keys().filter(|key| !left.contains_key(*key)))
            {
                let missing = Value::String("<missing>".into());
                diff(
                    &format!("{path}.{key}"),
                    left.get(key).unwrap_or(&missing),
                    right.get(key).unwrap_or(&missing),
                    out,
                );
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                diff(&format!("{path}[{index}]"), left, right, out);
            }
        }
        // JavaScript has one number type: 25 and 25.0 are the same value.
        (Value::Number(left), Value::Number(right)) if left.as_f64() == right.as_f64() => {}
        (Value::Array(left), Value::Array(right)) => out.push(format!(
            "{path}: golden has {} items, rust {}\n  golden {golden}\n  rust   {actual}",
            left.len(),
            right.len()
        )),
        _ if golden != actual => out.push(format!("{path}: golden {golden} | rust {actual}")),
        _ => {}
    }
}

/// Replays the fixture as `agy acp`: see `tests/golden/fake-agy.mjs`, which
/// plays it for the TypeScript capture.
fn fake() {
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(std::env::var(FIXTURE).unwrap()).unwrap())
            .unwrap();
    let session = fixture["sessionId"].clone();
    let mut options = fixture["configOptions"].clone();
    let mut turns = fixture["turns"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter();
    let mut out = std::io::stdout();
    let mut write = |mut frame: Value| {
        frame["jsonrpc"] = json!("2.0");
        writeln!(out, "{frame}").unwrap();
        out.flush().unwrap();
    };
    let update = |value: &Value| json!({ "method": "session/update", "params": { "sessionId": session, "update": value } });
    let mut count = 0;
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let id = message["id"].clone();
        let reply = |result: Value| json!({ "id": id, "result": result });
        match message["method"].as_str() {
            Some("initialize") => write(reply(json!({
                "protocolVersion": 1,
                "agentCapabilities": { "loadSession": true, "_meta": { "antigravity": { "systemPrompt": { "append": true } } } },
            }))),
            Some("session/new") => write(reply(
                json!({ "sessionId": session, "configOptions": options }),
            )),
            Some("session/set_config_option") => {
                for option in options.as_array_mut().unwrap() {
                    if option["id"] == message["params"]["configId"] {
                        option["currentValue"] = message["params"]["value"].clone();
                    }
                }
                write(reply(json!({ "configOptions": options })));
            }
            Some("session/prompt") => {
                count += 1;
                let turn = turns.next().unwrap_or_else(|| json!({ "frames": [] }));
                let text = message["params"]["prompt"][0]["text"].clone();
                for frame in turn["frames"].as_array().unwrap() {
                    if frame.get("echo").is_some() {
                        write(update(
                            &json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": text } }),
                        ));
                    } else if let Some(value) = frame.get("update") {
                        write(update(value));
                    } else if let Some(request) = frame.get("request") {
                        write(request.clone());
                    }
                }
                if let Some(stop) = turn.get("stopReason") {
                    let mut result = json!({ "stopReason": stop });
                    if let Some(usage) = turn.get("usage") {
                        result["usage"] = usage.clone();
                    }
                    write(reply(result));
                }
                write(update(
                    &json!({ "sessionUpdate": "session_info_update", "title": format!("mark-{count}") }),
                ));
            }
            Some(_) if !id.is_null() => {
                write(json!({ "id": id, "error": { "code": -32601, "message": "unknown" } }));
            }
            _ => {}
        }
    }
}
