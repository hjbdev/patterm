//! Shared by the projection golden tests: fixture loading and the masking
//! and comparison that `contract.ts` applies on the TypeScript side.

#![allow(dead_code, reason = "each test binary uses part of it")]

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Map, Value};

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The fixture with `$SCRATCH` filled in, its scratch files written.
pub fn load_fixture(name: &str, scratch: &Path) -> Value {
    let text = std::fs::read_to_string(crate_dir().join("tests/fixtures").join(name)).unwrap();
    let fixture: Value =
        serde_json::from_str(&text.replace("$SCRATCH", &scratch.display().to_string())).unwrap();
    for (file, data) in fixture["scratchFiles"].as_object().into_iter().flatten() {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.as_str().unwrap())
            .unwrap();
        std::fs::write(scratch.join(file), bytes).unwrap();
    }
    fixture
}

pub fn golden(name: &str) -> Value {
    let text = std::fs::read_to_string(crate_dir().join("tests/goldens").join(name)).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Host times, random ids and opaque versions, as `contract.ts` masks them.
pub fn mask(value: &Value, scratch: &Path) -> Value {
    let text = value
        .to_string()
        .replace(&scratch.display().to_string(), "$SCRATCH");
    let uuid =
        regex::Regex::new("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap();
    let time = regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$").unwrap();
    fn walk(value: Value, key: &str, uuid: &regex::Regex, time: &regex::Regex) -> Value {
        match value {
            Value::String(_) if key == "version" => Value::from("<version>"),
            Value::String(_) if key == "revision" => Value::from("<revision>"),
            Value::String(text) if time.is_match(&text) && text.as_str() >= "2026-06" => {
                Value::from("<now>")
            }
            Value::String(text) => Value::from(uuid.replace_all(&text, "<uuid>").into_owned()),
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|item| walk(item, "", uuid, time))
                    .collect(),
            ),
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, value)| {
                        let value = walk(value, &key, uuid, time);
                        (key, value)
                    })
                    .collect(),
            ),
            other => other,
        }
    }
    walk(serde_json::from_str(&text).unwrap(), "", &uuid, &time)
}

/// A Rust snapshot made comparable with a captured one: the revision and
/// the turn boundary time are the host's own, and Rust rows always carry
/// the host's first sight of them where TypeScript rows may have none.
pub fn comparable(mut snapshot: Value, expected: &Value) -> Value {
    let object = snapshot.as_object_mut().unwrap();
    object.remove("revision");
    object.remove("lastTurnBoundaryAt");
    if let Some(Value::Array(rows)) = object.get_mut("messages") {
        drop_unstamped(rows, &expected["messages"]);
    }
    snapshot
}

pub fn drop_unstamped(rows: &mut [Value], expected: &Value) {
    for row in rows {
        let golden = expected
            .as_array()
            .into_iter()
            .flatten()
            .find(|candidate| candidate["id"] == row["id"]);
        let Some(Value::Object(golden)) = golden else {
            continue;
        };
        let row: &mut Map<String, Value> = row.as_object_mut().unwrap();
        for key in ["createdAt", "completedAt"] {
            if !golden.contains_key(key) && row.get(key) == Some(&Value::from("<now>")) {
                row.remove(key);
            }
        }
    }
}

/// Panics at the first difference, naming its path.
pub fn assert_same(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Object(left), Value::Object(right)) => {
            for key in left.keys().chain(right.keys()) {
                assert_same(
                    left.get(key).unwrap_or(&Value::Null),
                    right.get(key).unwrap_or(&Value::Null),
                    &format!("{path}.{key}"),
                );
            }
        }
        (Value::Array(left), Value::Array(right)) => {
            for index in 0..left.len().max(right.len()) {
                assert_same(
                    left.get(index).unwrap_or(&Value::Null),
                    right.get(index).unwrap_or(&Value::Null),
                    &format!("{path}[{index}]"),
                );
            }
        }
        (Value::Number(left), Value::Number(right)) if left.as_f64() == right.as_f64() => {}
        _ => assert_eq!(actual, expected, "differs at {path}"),
    }
}
