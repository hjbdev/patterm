//! The OpenCode projection against today's TypeScript service, on the same
//! synthetic daemon.
//!
//! `tests/goldens/opencode/projection.json` was made by
//! `tests/golden/capture-opencode.ts` (its header says how to run it): the
//! real `OpenCodeServerService` against a fake daemon answering from
//! `tests/fixtures/opencode/projection.json`, recording each step's row
//! events and snapshot, the older page and the task outputs in the client
//! contract's shape. This binary serves the same fixture from the driver
//! tests' fake daemon, drives the projection the way a host does, and
//! compares after the same masking (`golden/mod.rs`).
//!
//! Only row events (`replace` and `append`) are compared: status, pending
//! and turn events follow timers and lookups the two implementations
//! schedule differently, and each snapshot checks what they lead to.

#![expect(clippy::unwrap_used, reason = "a fake that misbehaves fails its test")]

#[path = "opencode/fake.rs"]
#[expect(dead_code, reason = "the driver tests use the rest")]
mod fake;
mod golden;
mod support;

use std::process::ExitCode;
use std::time::Duration;

use fake::{Fake, fake_cli};
use patterm_harness::Event;
use patterm_harness::opencode::{OpenCodeEvent, OpenCodeProjection, OpenCodeSession};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

fn main() -> ExitCode {
    support::main(
        fake_cli,
        &[("projection_matches_typescript", || {
            Box::pin(projection_matches_typescript())
        })],
    )
}

type Events = UnboundedReceiver<Event<OpenCodeEvent>>;

struct Host {
    session: OpenCodeSession,
    events: Events,
    projection: OpenCodeProjection,
    // Row events since the step began.
    rows: Vec<Value>,
}

async fn projection_matches_typescript() {
    let fake = Fake::start("opencode-projection").await;
    let fixture = golden::load_fixture("opencode/projection.json", &fake.scratch.0);
    let own = fixture["session"].as_str().unwrap();
    stub(&fake, &fixture["routes"]);
    let client = fake.client();
    let (session, events) = client.session(fake.spec(own));
    session.subscribe().await.unwrap();
    let projection = OpenCodeProjection::new(own, Some(fake.scratch.0.join("images")));
    let mut host = Host {
        session,
        events,
        projection,
        rows: Vec::new(),
    };
    let first = host.session.snapshot().await.unwrap();
    host.projection.seed(&first);

    let mut steps = Vec::new();
    for (index, step) in fixture["steps"].as_array().unwrap().iter().enumerate() {
        stub(&fake, &step["routes"]);
        host.drain();
        host.rows.clear();
        let sentinel = format!("sentinel_{index}");
        for event in step["events"].as_array().unwrap() {
            fake.emit_envelope(event);
        }
        let item = json!({ "type": "user", "payload": { "text": sentinel } });
        let data = json!({ "sessionID": own, "inboxID": sentinel, "item": item });
        fake.emit("session.inbox.enqueued", data);
        host.until(&sentinel).await;
        // Activity settles, and lookups for subagent events finish.
        tokio::time::sleep(Duration::from_millis(250)).await;
        host.drain();
        let native = host.session.snapshot().await.unwrap();
        host.drain();
        host.projection.refresh(&host.session).await.unwrap();
        let snapshot = serde_json::to_value(host.projection.snapshot(&native)).unwrap();
        let rows: Vec<Value> = host
            .rows
            .drain(..)
            .filter(|event| event["message"]["id"] != sentinel.as_str())
            .collect();
        steps.push(json!({ "name": step["name"], "events": rows, "snapshot": snapshot }));
    }
    let mut older = Vec::new();
    for cursor in fixture["older"].as_array().unwrap() {
        let cursor = cursor.as_str().unwrap();
        let page = host.projection.older(&host.session, cursor).await.unwrap();
        older.push(json!({ "cursor": cursor, "page": page }));
    }
    let mut outputs = Vec::new();
    for task in fixture["taskOutputs"].as_array().unwrap() {
        let task = task.as_str().unwrap();
        let output = host
            .projection
            .task_output(&host.session, task, None, None)
            .await
            .unwrap();
        outputs.push(json!({ "task": task, "output": output }));
    }
    host.session.unsubscribe();

    let actual = json!({ "steps": steps, "older": older, "taskOutputs": outputs });
    // Instructions carry Patterm's context and memory; they are never rows.
    let secret = fixture["secret"].as_str().unwrap();
    assert!(
        !actual.to_string().contains(secret),
        "instructions text reached the transcript"
    );
    let actual = golden::mask(&actual, &fake.scratch.0);
    let expected = golden::golden("opencode/projection.json");
    for (index, step) in actual["steps"].as_array().unwrap().iter().enumerate() {
        let golden = &expected["steps"][index];
        let name = golden["name"].as_str().unwrap();
        let events: Vec<Value> = step["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| {
                let mut event = event.clone();
                event.as_object_mut().unwrap().remove("revision");
                event
            })
            .collect();
        golden::assert_same(
            &Value::Array(events),
            &golden["events"],
            &format!("{name}.events"),
        );
        let snapshot = golden::comparable(step["snapshot"].clone(), &golden["snapshot"]);
        golden::assert_same(&snapshot, &golden["snapshot"], name);
    }
    golden::assert_same(&actual["older"], &expected["older"], "older");
    golden::assert_same(
        &actual["taskOutputs"],
        &expected["taskOutputs"],
        "taskOutputs",
    );
}

impl Host {
    // Applies events until the step's sentinel prompt arrives.
    async fn until(&mut self, sentinel: &str) {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("the step in time")
                .expect("driver open");
            let done = matches!(&event.event, OpenCodeEvent::Native(native)
                if native.data.get("inboxID").and_then(Value::as_str) == Some(sentinel));
            self.apply(&event).await;
            if done {
                return;
            }
        }
    }

    fn drain(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            assert!(
                !matches!(event.event, OpenCodeEvent::Subagent(_)),
                "a subagent between steps"
            );
            self.projection.apply(&event);
            self.collect();
        }
    }

    // As a host does: a new subagent's stored parts are read straight away.
    async fn apply(&mut self, event: &Event<OpenCodeEvent>) {
        self.projection.apply(event);
        if matches!(event.event, OpenCodeEvent::Subagent(_)) {
            self.projection.seed_subagents(&self.session).await;
        }
        self.collect();
    }

    fn collect(&mut self) {
        for event in self.projection.transcript().take_events() {
            let event = serde_json::to_value(event).unwrap();
            if matches!(event["kind"].as_str(), Some("replace" | "append")) {
                self.rows.push(event);
            }
        }
    }
}

fn stub(fake: &Fake, routes: &Value) {
    for (route, reply) in routes.as_object().into_iter().flatten() {
        fake.stub(route, reply.clone());
    }
}
