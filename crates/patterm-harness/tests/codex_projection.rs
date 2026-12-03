//! The Codex projection against today's TypeScript service, on the same
//! synthetic app-server stream.
//!
//! `tests/goldens/codex/projection.json` was made by
//! `tests/golden/capture-codex.ts` (its header says how to run it): the real
//! `CodexAppServerService` against a replay fake answering from
//! `tests/fixtures/codex/projection.json`, recording each step's snapshot,
//! the older page and the task outputs in the client contract's shape. This
//! binary plays the same fixture as a fake app-server for the Rust driver,
//! drives the projection the way a host does, and compares after the same
//! masking (`golden/mod.rs`).

#![cfg(unix)]
#![expect(clippy::unwrap_used, reason = "a fake that misbehaves fails its test")]

mod golden;
mod support;

use std::process::ExitCode;
use std::time::Duration;

use patterm_harness::Event;
use patterm_harness::codex::{
    CodexDriver, CodexEvent, CodexLaunch, CodexProjection, CodexSetting, CodexSettings,
    CollaborationMode,
};
use serde_json::json;
use support::Scratch;
use tokio::sync::mpsc::UnboundedReceiver;

const FIXTURE: &str = "PATTERM_FIXTURE";

fn main() -> ExitCode {
    support::main(
        fake::run,
        &[("projection_matches_typescript", || {
            Box::pin(projection_matches_typescript())
        })],
    )
}

type Events = UnboundedReceiver<Event<CodexEvent>>;

async fn projection_matches_typescript() {
    let scratch = Scratch::new("codex-projection");
    let fixture = golden::load_fixture("codex/projection.json", &scratch.0);
    let fixture_file = scratch.0.join("fixture.json");
    std::fs::write(&fixture_file, fixture.to_string()).unwrap();
    let (driver, mut events) = CodexDriver::start(CodexLaunch {
        executable: support::executable(),
        cwd: scratch.0.clone(),
        env: vec![
            (support::FAKE.into(), "codex".into()),
            (FIXTURE.into(), fixture_file.display().to_string()),
        ],
        runtime_dir: scratch.0.join("run"),
        config: Vec::new(),
        identity: None,
        resume_id: None,
        context: String::new(),
        settings: CodexSettings {
            model: Some("gpt-test".into()),
            ..CodexSettings::default()
        },
        capture: None,
    })
    .await
    .unwrap();
    let mut projection = CodexProjection::new(driver.thread_id(), Some(scratch.0.join("images")));
    projection.seed(&driver).await.unwrap();

    let mut steps = Vec::new();
    for step in fixture["steps"].as_array().unwrap() {
        if step["mode"] == "plan" {
            driver.configure(CodexSetting::Mode(CollaborationMode::Plan));
        }
        if step["frames"]
            .as_array()
            .is_some_and(|frames| !frames.is_empty())
        {
            driver.rename(step["name"].as_str().unwrap()).await.unwrap();
            play(&mut events, &mut projection, &driver).await;
        }
        drain(&mut events, &mut projection, &driver);
        projection.refresh(&driver).await;
        let snapshot = serde_json::to_value(projection.snapshot(&driver.snapshot())).unwrap();
        steps.push(json!({ "name": step["name"], "snapshot": snapshot }));
    }
    let mut older = Vec::new();
    for cursor in fixture["older"].as_array().unwrap() {
        let cursor = cursor.as_str().unwrap();
        let page = projection.older(&driver, cursor).await.unwrap();
        older.push(json!({ "cursor": cursor, "page": page }));
    }
    let mut outputs = Vec::new();
    for task in fixture["taskOutputs"].as_array().unwrap() {
        let task = task.as_str().unwrap();
        let output = projection
            .task_output(&driver, task, None, None)
            .await
            .unwrap();
        outputs.push(json!({ "task": task, "output": output }));
    }
    driver.stop().await;

    let actual = golden::mask(
        &json!({ "steps": steps, "older": older, "taskOutputs": outputs }),
        &scratch.0,
    );
    let expected = golden::golden("codex/projection.json");
    for (index, step) in actual["steps"].as_array().unwrap().iter().enumerate() {
        let golden = &expected["steps"][index];
        let name = golden["name"].as_str().unwrap();
        let snapshot = golden::comparable(step["snapshot"].clone(), &golden["snapshot"]);
        golden::assert_same(&snapshot, &golden["snapshot"], name);
    }
    let mut older = actual["older"].clone();
    for (index, page) in older.as_array_mut().unwrap().iter_mut().enumerate() {
        let rows = page["page"]["messages"].as_array_mut().unwrap();
        golden::drop_unstamped(rows, &expected["older"][index]["page"]["messages"]);
    }
    golden::assert_same(&older, &expected["older"], "older");
    golden::assert_same(
        &actual["taskOutputs"],
        &expected["taskOutputs"],
        "taskOutputs",
    );
}

// Applies events until the fake says the step's frames are all sent.
async fn play(events: &mut Events, projection: &mut CodexProjection, driver: &CodexDriver) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("the step in time")
            .expect("driver open");
        let done = matches!(&event.event, CodexEvent::Notification { method, .. } if method == "fake/stepDone");
        projection.apply(&event, &driver.snapshot());
        if done {
            return;
        }
    }
}

fn drain(events: &mut Events, projection: &mut CodexProjection, driver: &CodexDriver) {
    while let Ok(event) = events.try_recv() {
        projection.apply(&event, &driver.snapshot());
    }
}

/// The fake app-server: answers requests from the fixture, and plays a step
/// when asked to rename the thread to its name.
mod fake {
    use futures_util::{SinkExt as _, StreamExt as _};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::Message;

    pub fn run() {
        let args: Vec<String> = std::env::args().collect();
        let listen = args
            .iter()
            .position(|arg| arg == "--listen")
            .and_then(|index| args.get(index + 1))
            .and_then(|value| value.strip_prefix("unix://"))
            .unwrap()
            .to_owned();
        let fixture: Value = serde_json::from_str(
            &std::fs::read_to_string(std::env::var(super::FIXTURE).unwrap()).unwrap(),
        )
        .unwrap();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(serve(&listen, &fixture));
    }

    async fn serve(socket: &str, fixture: &Value) {
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut sink, mut stream) = socket.split();
        while let Some(Ok(message)) = stream.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            for line in answer(fixture, &serde_json::from_str(&text).unwrap()) {
                if sink
                    .send(Message::Text(line.to_string().into()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    }

    fn answer(fixture: &Value, message: &Value) -> Vec<Value> {
        let Some(method) = message["method"].as_str() else {
            return Vec::new();
        };
        let id = &message["id"];
        let params = &message["params"];
        let reply = |result: &Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        match method {
            "thread/name/set" => {
                let step = fixture["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|step| step["name"] == params["name"])
                    .unwrap();
                let mut lines = vec![reply(&json!({}))];
                lines.extend(step["frames"].as_array().unwrap().iter().cloned());
                lines.push(json!({ "method": "fake/stepDone", "params": {} }));
                lines
            }
            "thread/items/list" => {
                let thread = params["threadId"].as_str().unwrap_or_default();
                let cursor = params["cursor"].as_str().unwrap_or_default();
                let page = &fixture["items"][thread][cursor];
                let empty = json!({ "data": [], "nextCursor": null });
                vec![reply(if page.is_null() { &empty } else { page })]
            }
            "thread/read" => {
                let thread = &fixture["threads"][params["threadId"].as_str().unwrap_or_default()];
                let thread = if thread.is_null() {
                    json!({ "id": params["threadId"] })
                } else {
                    thread.clone()
                };
                vec![reply(&json!({ "thread": thread }))]
            }
            _ => match fixture["responses"].get(method) {
                Some(result) => vec![reply(result)],
                None => vec![
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown {method}") } }),
                ],
            },
        }
    }
}
