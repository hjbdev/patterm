//! Each adapter against what its TypeScript original parsed from the same
//! synthetic transcripts, captured by `tests/sources/capture.ts`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;

use super::{Adapter, ParseOptions};
use crate::js;
use crate::read::Provider;

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sources/sources.json");
    js::parse_json(&fs::read_to_string(path).expect("the sources golden")).expect("golden JSON")
}

/// The fixtures copied somewhere the test may touch, with the mtime the
/// capture gave them.
fn fixtures(mtime: u64) -> (PathBuf, PathBuf) {
    let work = std::env::temp_dir().join(format!("patterm-history-parse-{}", uuid::Uuid::new_v4()));
    let root = work.join("sources");
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sources/fixtures"),
        &root,
        mtime,
    );
    (work, root)
}

fn copy(from: &Path, to: &Path, mtime: u64) {
    fs::create_dir_all(to).expect("a fixture directory");
    for entry in fs::read_dir(from).expect("fixtures") {
        let entry = entry.expect("a fixture");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("a file type").is_dir() {
            copy(&entry.path(), &target, mtime);
        } else {
            fs::copy(entry.path(), &target).expect("a copied fixture");
            let file = fs::File::options()
                .write(true)
                .open(&target)
                .expect("a fixture to touch");
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(mtime))
                .expect("an mtime");
        }
    }
}

/// Paths under the capture's root and the test's compare equal; nulls and
/// empty lists, which TypeScript leaves out as undefined, are dropped; and
/// numbers compare as JavaScript prints them.
fn normalize(value: &Value, root: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace(root, "<root>")),
        Value::Number(number) => {
            js::parse_json(&js::js_number(number.as_f64().unwrap_or(f64::NAN)))
                .unwrap_or(Value::Null)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| normalize(item, root)).collect())
        }
        Value::Object(object) => Value::Object(
            object
                .iter()
                .filter(|(_, value)| {
                    !value.is_null() && value.as_array().is_none_or(|items| !items.is_empty())
                })
                .map(|(key, value)| (key.clone(), normalize(value, root)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// A fingerprint without the digests, which hash the absolute paths.
fn fingerprint(value: &Value, root: &str) -> Value {
    let mut value = normalize(value, root);
    if let Some(object) = value.as_object_mut() {
        object.remove("digest");
        object.remove("contentHash");
        if let Some(metadata) = object.get_mut("metadata").and_then(Value::as_object_mut) {
            metadata.remove("physicalDigest");
        }
    }
    value
}

#[tokio::test(flavor = "multi_thread")]
async fn adapters_parse_like_typescript() {
    let golden = golden();
    let captured = golden["root"].as_str().expect("the capture root");
    let (work, root) = fixtures(golden["mtime"].as_u64().expect("the fixture mtime"));
    let ours = root.to_string_lossy().into_owned();
    let mut failures = Vec::new();
    for (provider, source) in [
        (Provider::Claude, "claude/projects"),
        (Provider::Codex, "codex/sessions"),
        (Provider::Opencode, "opencode/opencode.db"),
        (Provider::Agy, "agy/brain"),
    ] {
        let adapter = Adapter::new(provider, None);
        let expected = golden["parsed"][provider.as_str()]
            .as_array()
            .expect("parsed files");
        let mut files = adapter.discover_files(&root.join(source).to_string_lossy());
        files.sort();
        let want: Vec<String> = expected
            .iter()
            .map(|file| {
                file["file"]
                    .as_str()
                    .unwrap_or_default()
                    .replace(captured, "<root>")
            })
            .collect();
        let got: Vec<String> = files
            .iter()
            .map(|file| file.replace(&ours, "<root>"))
            .collect();
        assert_eq!(got, want, "{} files", provider.as_str());
        for (file, expected) in files.iter().zip(expected) {
            let name = file.replace(&ours, "<root>");
            let full = adapter.fingerprint(file).await.expect("a fingerprint");
            let full = serde_json::to_value(full).expect("a serialised fingerprint");
            if !expected["fingerprint"].is_null()
                && fingerprint(&full, &ours) != fingerprint(&expected["fingerprint"], captured)
            {
                failures.push(format!("{name}: fingerprint {full}"));
            }
            let quick = serde_json::to_value(adapter.quick_fingerprint(file))
                .expect("a serialised fingerprint");
            if fingerprint(&quick, &ours) != fingerprint(&expected["quick"], captured) {
                failures.push(format!("{name}: quick fingerprint {quick}"));
            }
            let mut stream = adapter
                .parse(file, &ParseOptions::default())
                .await
                .expect("a parse");
            let mut conversations = Vec::new();
            while let Some(conversation) = stream.next().await.expect("a conversation") {
                conversations
                    .push(serde_json::to_value(conversation).expect("a serialised conversation"));
            }
            let got = normalize(
                &serde_json::json!({ "parserVersion": stream.parser_version, "warnings": stream.warnings, "conversations": conversations }),
                &ours,
            );
            let want = normalize(
                &serde_json::json!({ "parserVersion": expected["parserVersion"], "warnings": expected["warnings"], "conversations": expected["conversations"] }),
                captured,
            );
            if got != want {
                failures.push(format!("{name}: {}", difference(&want, &got, "")));
            }
        }
    }
    let _ = fs::remove_dir_all(work);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The first place two values differ.
fn difference(expected: &Value, actual: &Value, at: &str) -> String {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for key in e.keys().chain(a.keys()) {
                if e.get(key) != a.get(key) {
                    return difference(
                        e.get(key).unwrap_or(&Value::Null),
                        a.get(key).unwrap_or(&Value::Null),
                        &format!("{at}.{key}"),
                    );
                }
            }
            format!("{at}: objects differ")
        }
        (Value::Array(e), Value::Array(a)) => {
            for (index, (x, y)) in e.iter().zip(a).enumerate() {
                if x != y {
                    return difference(x, y, &format!("{at}[{index}]"));
                }
            }
            format!("{at}: {} items, expected {}", a.len(), e.len())
        }
        _ => format!("{at}: expected {expected}, got {actual}"),
    }
}
