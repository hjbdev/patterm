//! Imports the fixture the TypeScript services built and checks that every
//! read and search returns what they returned, before and after the same
//! edits. `tests/goldens/capture.ts` records both.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use patterm_history::{
    ArtifactSearch, ConversationSearch, GetQuery, History, ListQuery, MessageSearch,
    NewConversation, NewMessage, Options, Selection, SessionState, SessionTitle,
};
use serde_json::Value;

fn goldens_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens")
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn run(history: &History, method: &str, input: &Value, sessions: &[SessionState]) -> Value {
    let reader = history.reader();
    let input = input.clone();
    match method {
        "list" => {
            let query: ListQuery = serde_json::from_value(input).unwrap();
            serde_json::to_value(reader.list(&query, sessions).await.unwrap()).unwrap()
        }
        "get" => {
            let query: GetQuery = serde_json::from_value(input).unwrap();
            serde_json::to_value(reader.get(&query).await.unwrap()).unwrap()
        }
        "search_messages" => {
            let query: MessageSearch = serde_json::from_value(input).unwrap();
            serde_json::to_value(reader.search_messages(&query).await.unwrap()).unwrap()
        }
        "search_conversations" => {
            let query: ConversationSearch = serde_json::from_value(input).unwrap();
            // With each hit's score, which the capture records too.
            let found = reader.search_conversations(&query, sessions).await.unwrap();
            let hits = found.conversations.iter().map(|hit| {
                let mut value = serde_json::to_value(hit).unwrap();
                value["score"] = serde_json::json!(hit.score);
                value
            });
            serde_json::json!({ "conversations": hits.collect::<Vec<_>>() })
        }
        "search_artifacts" => {
            let query: ArtifactSearch = serde_json::from_value(input).unwrap();
            serde_json::to_value(reader.search_artifacts(&query).await.unwrap()).unwrap()
        }
        other => panic!("unknown method {other}"),
    }
}

/// Numbers compare as f64, since the TypeScript side has no integers.
fn normalise(value: &Value) -> Value {
    match value {
        Value::Number(n) => serde_json::json!(n.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.iter().map(normalise).collect()),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(k, v)| (k.clone(), normalise(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Ranked hits with equal scores: TypeScript left their order to SQLite, and
/// Rust breaks ties by doc ID, which the import renumbers. Each run of equal
/// scores compares as a set, except a run the limit cut short, which can
/// hold different members and compares by size.
fn ranked(items: &[Value]) -> Option<Vec<(f64, Vec<String>)>> {
    let mut groups: Vec<(f64, Vec<String>)> = Vec::new();
    for item in items {
        let score = item.get("score")?.as_f64()?;
        let mut item = item.clone();
        item.as_object_mut()?.remove("score");
        let text = item.to_string();
        match groups.last_mut() {
            Some((last, members)) if (*last - score).abs() <= 1e-9 * score.abs().max(1.0) => {
                members.push(text)
            }
            _ => groups.push((score, vec![text])),
        }
    }
    for (_, members) in &mut groups {
        members.sort();
    }
    Some(groups)
}

fn same_ranking(expected: &[Value], actual: &[Value], limit: Option<usize>) -> bool {
    let (Some(mut expected), Some(mut actual)) = (ranked(expected), ranked(actual)) else {
        return false;
    };
    if expected.len() != actual.len() {
        return false;
    }
    if limit.is_some_and(|limit| expected.iter().map(|g| g.1.len()).sum::<usize>() == limit)
        && let (Some(e), Some(a)) = (expected.pop(), actual.pop())
        && (e.1.len() != a.1.len() || (e.0 - a.0).abs() > 1e-9 * e.0.abs().max(1.0))
    {
        return false;
    }
    expected
        .iter()
        .zip(&actual)
        .all(|(e, a)| (e.0 - a.0).abs() <= 1e-9 * e.0.abs().max(1.0) && e.1 == a.1)
}

fn matches(expected: &Value, actual: &Value, limit: Option<usize>) -> bool {
    if expected == actual {
        return true;
    }
    let hits = |value: &Value| match value {
        Value::Array(items) => Some(items.clone()),
        Value::Object(object) => object
            .get("results")
            .or_else(|| object.get("conversations"))
            .and_then(Value::as_array)
            .cloned(),
        _ => None,
    };
    match (hits(expected), hits(actual)) {
        (Some(e), Some(a)) if e.first().is_some_and(|item| item.get("score").is_some()) => {
            let rest = |value: &Value| match value {
                Value::Object(object) => object
                    .iter()
                    .filter(|(k, _)| *k != "results" && *k != "conversations")
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                _ => serde_json::Map::new(),
            };
            rest(expected) == rest(actual) && same_ranking(&e, &a, limit)
        }
        _ => false,
    }
}

/// Where two values first differ, for the failure message.
fn first_difference(expected: &Value, actual: &Value, at: &str) -> String {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for key in e.keys().chain(a.keys()) {
                let (x, y) = (
                    e.get(key).unwrap_or(&Value::Null),
                    a.get(key).unwrap_or(&Value::Null),
                );
                if x != y || e.contains_key(key) != a.contains_key(key) {
                    return first_difference(x, y, &format!("{at}.{key}"));
                }
            }
            format!("{at}: equal")
        }
        (Value::Array(e), Value::Array(a)) => {
            for (index, (x, y)) in e.iter().zip(a).enumerate() {
                if x != y {
                    return first_difference(x, y, &format!("{at}[{index}]"));
                }
            }
            format!("{at}: {} items, expected {}", a.len(), e.len())
        }
        _ => format!("{at}: expected {expected}, got {actual}"),
    }
}

async fn apply(history: &History, edit: &Value) {
    let writer = history.writer();
    let text = |key: &str| edit[key].as_str().unwrap().to_owned();
    match edit["op"].as_str().unwrap() {
        "session_title" => {
            let session = SessionTitle {
                harness: text("provider"),
                resume_id: text("provider_conversation_id"),
                interface_mode: "integrated".to_owned(),
                display_name: Some(text("title")),
                ..SessionTitle::default()
            };
            history.sync_session_titles(&[session]).await.unwrap();
        }
        "delete" => assert!(
            writer
                .delete_conversation(&text("conversation_id"))
                .await
                .unwrap()
        ),
        "append" => {
            let messages: Vec<NewMessage> =
                serde_json::from_value(edit["messages"].clone()).unwrap();
            writer
                .append_messages(&text("conversation_id"), &messages)
                .await
                .unwrap();
        }
        "replace" => {
            let messages: Vec<NewMessage> =
                serde_json::from_value(edit["messages"].clone()).unwrap();
            writer
                .replace_messages(&text("conversation_id"), &messages)
                .await
                .unwrap();
        }
        "upsert" => {
            let conversation: NewConversation =
                serde_json::from_value(edit["conversation"].clone()).unwrap();
            writer.upsert_conversation(&conversation).await.unwrap();
        }
        other => panic!("unknown edit {other}"),
    }
}

#[tokio::test]
async fn reads_and_searches_match_the_typescript_services() {
    let goldens: Value =
        serde_json::from_str(&std::fs::read_to_string(goldens_dir().join("goldens.json")).unwrap())
            .unwrap();
    let scratch = Scratch(
        std::env::temp_dir().join(format!("patterm-history-goldens-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&scratch.0);
    let quiet = scratch.0.join("quiet");
    for pair in goldens["quiet"].as_array().unwrap() {
        let dir = quiet.join(pair[0].as_str().unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(pair[1].as_str().unwrap()), b"").unwrap();
    }
    let target = scratch.0.join("history.db");
    // A WAL left by an earlier database would replay over the import.
    let stale = scratch.0.join("history.db-wal");
    std::fs::write(&stale, b"stale").unwrap();
    let refused = patterm_history::import(
        &goldens_dir().join("fixture.db"),
        &target,
        Selection::All,
        0,
    )
    .await;
    assert!(
        refused.is_err_and(|error| error.to_string().contains("history.db-wal already exists")),
        "a stale WAL beside the target is refused"
    );
    assert_eq!(std::fs::read(&stale).unwrap(), b"stale");
    assert!(!target.exists());
    std::fs::remove_file(&stale).unwrap();
    let report = patterm_history::import(
        &goldens_dir().join("fixture.db"),
        &target,
        Selection::All,
        0,
    )
    .await
    .unwrap();
    for (table, count) in goldens["counts"].as_object().unwrap() {
        assert_eq!(
            report.rows.get(table.as_str()).copied(),
            count.as_u64(),
            "{table} rows"
        );
    }

    let history = History::open(
        &target,
        Options {
            quiet_replies: Some(quiet),
            readers: 2,
            ..Options::default()
        },
    )
    .await
    .unwrap();
    let mut failures = Vec::new();
    let mut phase = "imported";
    let mut checked = 0;
    for case in goldens["cases"].as_array().unwrap() {
        if case["phase"] != phase {
            for edit in goldens["edits"].as_array().unwrap() {
                apply(&history, edit).await;
            }
            phase = "edited";
        }
        let sessions: Vec<SessionState> = serde_json::from_value(
            case.get("sessions")
                .cloned()
                .unwrap_or(Value::Array(vec![])),
        )
        .unwrap();
        let actual = normalise(
            &run(
                &history,
                case["method"].as_str().unwrap(),
                &case["input"],
                &sessions,
            )
            .await,
        );
        let expected = normalise(&case["expected"]);
        let limit = case["input"]
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        if !matches(&expected, &actual, limit) {
            failures.push(format!(
                "{} {}: {}",
                case["phase"],
                case["name"],
                first_difference(&expected, &actual, "")
            ));
        }
        checked += 1;
    }
    history.check_index().await.unwrap();

    // Rotation: rows written after it use the new dictionary, older rows
    // still read back, and the old dictionary stays while rows use it.
    let writer = history.writer();
    assert!(writer.train_dictionary().await.unwrap().is_some());
    let replace = goldens["edits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|edit| edit["op"] == "replace")
        .unwrap();
    apply(&history, replace).await;
    assert_eq!(writer.prune_dictionaries().await.unwrap(), 0);
    let page = history
        .reader()
        .get(&GetQuery {
            conversation_id: "c01".to_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(
        page.messages
            .iter()
            .any(|message| message.tool_output_summary.is_some())
    );
    history.check_index().await.unwrap();
    history.close().await;
    assert!(
        failures.is_empty(),
        "{} of {checked} cases differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
