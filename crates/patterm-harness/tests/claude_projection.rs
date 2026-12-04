//! Claude projection goldens: the Rust driver and projection must show what
//! the TypeScript host, service and client normalisers show for the same
//! native frames.
//!
//! How the goldens were made: `tests/golden/capture-claude.ts` runs the real
//! TypeScript Claude Integrated host in-process against
//! `tests/golden/fake-claude.mjs`, which replays each synthetic fixture in
//! `tests/fixtures/claude/<name>.json`. It sends the fixture's prompts with
//! fixed client uuids, waits for each turn's `fixture_mark`, then reads the
//! snapshot through `ClaudeStreamService.conversation()` and `controls()` and
//! the client normalisers (`normalisePermissions`, `normaliseQuestions`,
//! `normaliseForms`, `normaliseTasks`, `normaliseUsage`, `normaliseGoal`),
//! writing `<name>.golden.json`. Rerun it after changing a fixture; the
//! commands are at the top of the script.
//!
//! This binary is also its own fake CLI and replays the same fixtures. Both
//! sides apply the same normalisations, each needed for the comparison
//! rather than hiding a difference:
//!
//! - times (`createdAt`, `completedAt`, `observedAt`, `lastModelActivityAt`,
//!   `lastTurnBoundaryAt`) become `<time>`;
//! - uuids inside an `id` become `<uuid>`: stderr, result and error notices
//!   take random ones;
//! - the controls revision is `<revision>`: both salt it per run;
//! - the snapshot revision and empty or null fields are dropped, since each
//!   side omits some the other writes;
//! - TS host rows say `created_at`/`completed_at` and the capture renames
//!   them; it drops `tool.output`, which is always the row's text for
//!   Claude and which the Rust row does not carry;
//! - numbers compare by value, since JavaScript writes 25 where Rust's
//!   f64 writes 25.0;
//! - the client always writes a task's `stoppable` and the capture drops a
//!   false one, which Rust omits; and it restores a limit's `observedAt`,
//!   which the client drops and Rust keeps;
//! - task output `version`s are `<version>`: a file's carries its
//!   modification time, and TypeScript hashed others with SHA-1 where Rust
//!   uses SHA-256, neither of which leaves the host.
//!
//! A fixture's `task_files` are written under Claude's task and transcript
//! directories after its turns, and each of its `task_outputs` is read as
//! the task drawer reads it: `ClaudeStreamService.taskOutput` in TypeScript,
//! `read_task_output` with the projection's live workflow in Rust.

#![expect(
    clippy::unwrap_used,
    reason = "a fixture that misbehaves fails its test"
)]

mod support;

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use patterm_harness::Event;
use patterm_harness::claude::projection::{
    ClaudeProjection, ClaudeSession, ClaudeTaskLocation, read_task_output, task_root,
};
use patterm_harness::claude::{ClaudeDriver, ClaudeEvent, ClaudeLaunch, UserContent};
use serde_json::{Map, Value, json};
use support::Scratch;
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

const FIXTURE: &str = "PATTERM_GOLDEN_FIXTURE";
const SESSION_ID: &str = "11111111-1111-4111-8111-111111111111";
const TIMES: [&str; 5] = [
    "createdAt",
    "completedAt",
    "observedAt",
    "lastModelActivityAt",
    "lastTurnBoundaryAt",
];

fn main() -> ExitCode {
    support::main(
        fake,
        &[
            ("streaming", || Box::pin(golden("streaming"))),
            ("tools", || Box::pin(golden("tools"))),
            ("notices", || Box::pin(golden("notices"))),
            ("pending", || Box::pin(golden("pending"))),
        ],
    )
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude")
}

fn prompt_id(index: usize) -> Uuid {
    Uuid::parse_str(&format!("00000000-0000-4000-8000-{:012}", index + 1)).unwrap()
}

async fn golden(name: &str) {
    let fixture_path = fixtures().join(format!("{name}.json"));
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(&fixture_path).unwrap()).unwrap();
    let scratch = Scratch::new(&format!("claude-golden-{name}"));
    let cwd = scratch.0.join("work");
    let config_dir = scratch.0.join("config");
    std::fs::create_dir_all(&cwd).unwrap();
    let launch = ClaudeLaunch {
        executable: support::executable(),
        cwd: cwd.clone(),
        env: vec![
            (support::FAKE.into(), "claude".into()),
            (FIXTURE.into(), fixture_path.to_string_lossy().into_owned()),
        ],
        session_id: Uuid::parse_str(SESSION_ID).unwrap(),
        resume: false,
        mcp_config: scratch.0.join("mcp.json"),
        context: "Synthetic context".into(),
        context_file: scratch.0.join("context.md"),
        settings: None,
        memory_hook: None,
        model: None,
        effort: None,
        capture: None,
    };
    let (driver, mut events) = ClaudeDriver::start(launch).unwrap();
    let mut projection = ClaudeProjection::new(
        Some(scratch.0.join("images")),
        Some(ClaudeSession {
            config_dir: config_dir.clone(),
            cwd: cwd.clone(),
            session_id: SESSION_ID.into(),
        }),
    );
    // The TS capture waits for the initialize reply before its first prompt.
    drain_until(&driver, &mut events, &mut projection, |driver| {
        !driver.snapshot().controls.models.is_empty()
    })
    .await;
    for (index, turn) in fixture["turns"].as_array().unwrap().iter().enumerate() {
        let text = turn["prompt"].as_str().unwrap();
        projection.prompt(prompt_id(index), text, (0, 0), &[]);
        driver
            .prompt(
                prompt_id(index),
                vec![UserContent::Text { text: text.into() }],
            )
            .unwrap();
        drain_until(&driver, &mut events, &mut projection, |driver| {
            driver
                .snapshot()
                .unhandled
                .get("fixture_mark")
                .copied()
                .unwrap_or(0)
                > index as u64
        })
        .await;
    }
    if let Some(lines) = fixture.get("goal_transcript").and_then(Value::as_array) {
        let mangled: String = cwd
            .to_string_lossy()
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character
                } else {
                    '-'
                }
            })
            .collect();
        let directory = config_dir.join("projects").join(mangled);
        std::fs::create_dir_all(&directory).unwrap();
        let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(directory.join(format!("{SESSION_ID}.jsonl")), body).unwrap();
    }
    let snapshot = projection.snapshot(&driver.snapshot());
    let location = ClaudeTaskLocation {
        session: ClaudeSession {
            config_dir: config_dir.clone(),
            cwd: cwd.clone(),
            session_id: SESSION_ID.into(),
        },
        task_root: task_root(Some(&scratch.0.join("tmp"))),
    };
    write_task_files(&fixture, &location);
    let mut outputs = Map::new();
    for task_id in fixture["task_outputs"].as_array().into_iter().flatten() {
        let task_id = task_id.as_str().unwrap();
        // The service asks the host for a workflow's live state by task id,
        // or for a workflow agent's by its run id.
        let run_id = task_id
            .strip_prefix("wf-agent:")
            .and_then(|rest| rest.split_once(':'))
            .map(|(run_id, _)| run_id);
        let live = projection.workflow(task_id, run_id).cloned();
        let output = read_task_output(&location, task_id, None, None, live)
            .await
            .unwrap();
        let output = serde_json::to_value(output).unwrap();
        outputs.insert(task_id.into(), output);
    }
    driver.stop();
    let mut actual = serde_json::to_value(&snapshot).unwrap();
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

// `$TASKS` is Claude's task directory, `$PROJECTS` its transcripts. A
// string is written as is, a list as JSONL, anything else as JSON.
fn write_task_files(fixture: &Value, location: &ClaudeTaskLocation) {
    for (name, content) in fixture["task_files"].as_object().into_iter().flatten() {
        let (root, rest) = name.split_once('/').unwrap();
        let root = match root {
            "$TASKS" => location.task_root.clone(),
            _ => location.session.config_dir.join("projects"),
        };
        let file = root.join(rest);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let body = match content {
            Value::String(text) => text.clone(),
            Value::Array(lines) => lines.iter().map(|line| format!("{line}\n")).collect(),
            other => other.to_string(),
        };
        std::fs::write(file, body).unwrap();
    }
}

// Each path where the Rust snapshot differs, with both values.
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
        _ if golden != actual => out.push(format!("{path}: golden {golden} | rust {actual}")),
        _ => {}
    }
}

async fn drain_until(
    driver: &ClaudeDriver,
    events: &mut UnboundedReceiver<Event<ClaudeEvent>>,
    projection: &mut ClaudeProjection,
    done: impl Fn(&ClaudeDriver) -> bool,
) {
    loop {
        while let Ok(event) = events.try_recv() {
            projection.apply(&event.event, &driver.snapshot());
        }
        if done(driver) {
            // Events the driver emitted while handling the last frame.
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
                !matches!(key.as_str(), "revision" | "historyCursor")
                    && !value.as_array().is_some_and(Vec::is_empty)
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
            let mut out = Map::new();
            for (name, item) in row {
                if item.is_null() {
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
        Value::String(text) if key == "id" => Value::String(mask_uuids(&text)),
        other => other,
    }
}

fn mask_uuids(text: &str) -> String {
    let shape = [8, 4, 4, 4, 12];
    let mut out = String::new();
    let mut rest = text;
    'scan: while !rest.is_empty() {
        let mut position = 0;
        let bytes = rest.as_bytes();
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

/// Replays the fixture as Claude: see `tests/golden/fake-claude.mjs`, which
/// plays it for the TypeScript capture.
fn fake() {
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(std::env::var(FIXTURE).unwrap()).unwrap())
            .unwrap();
    let turns = fixture["turns"].as_array().cloned().unwrap_or_default();
    let mut turns = turns.into_iter();
    let mut out = std::io::stdout();
    let mut write = |frame: &Value| {
        writeln!(out, "{frame}").unwrap();
        out.flush().unwrap();
    };
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        match message["type"].as_str().unwrap_or_default() {
            "control_request" => {
                let response = if message["request"]["subtype"] == "initialize" {
                    fixture
                        .get("initialize")
                        .cloned()
                        .unwrap_or_else(|| json!({}))
                } else {
                    json!({})
                };
                write(&json!({ "type": "control_response", "response": {
                    "subtype": "success", "request_id": message["request_id"], "response": response,
                } }));
            }
            "user" => {
                let uuid = message["uuid"].as_str().unwrap_or_default();
                let frames = turns
                    .next()
                    .map(|turn| turn["frames"].clone())
                    .unwrap_or_else(|| json!([]));
                for frame in frames.as_array().unwrap() {
                    if let Some(text) = frame.get("stderr").and_then(Value::as_str) {
                        eprintln!("{text}");
                    } else if let Some(pause) = frame.get("pause_ms").and_then(Value::as_u64) {
                        std::thread::sleep(Duration::from_millis(pause));
                    } else {
                        let frame: Value =
                            serde_json::from_str(&frame.to_string().replace("$PROMPT", uuid))
                                .unwrap();
                        write(&frame);
                    }
                }
                write(&json!({ "type": "fixture_mark" }));
            }
            _ => {}
        }
    }
}
