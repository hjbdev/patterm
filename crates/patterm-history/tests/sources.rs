//! The importer and the reads it feeds against the TypeScript originals: the
//! same synthetic transcripts imported three times, the tables after each
//! import, then each read. `tests/sources/capture.ts` records the goldens.
//! Row IDs are random on both sides, so each compares as a label made from
//! what the row is, such as a conversation's native ID.

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use patterm_history::{
    ArchiveQuery, ArtifactSearch, FamiliesQuery, History, ImportInputs, ImportRequest, LinkContext,
    MediaQuery, MessageSearch, NewMessage, Options, ParentLink, ProseQuery, ResumedConversation,
    SessionTitle, Source,
};
use serde_json::{Map, Value, json};
use sqlx::{Column, Row, TypeInfo, ValueRef};

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sources/sources.json");
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn touch(path: &Path, seconds: u64) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
        .unwrap();
}

fn copy(from: &Path, to: &Path, mtime: u64) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target, mtime);
        } else {
            fs::copy(entry.path(), &target).unwrap();
            touch(&target, mtime);
        }
    }
}

/// Replaces the capture's root with this run's in every string.
fn rooted(value: &Value, from: &str, to: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace(from, to)),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| rooted(item, from, to)).collect())
        }
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(k, v)| (k.clone(), rooted(v, from, to)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Labels for one database's random IDs, from a dump of its tables.
fn labels(tables: &Value, root: &str) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    let rows = |table: &str| tables[table].as_array().cloned().unwrap_or_default();
    for row in rows("conversations") {
        let label = format!(
            "conv:{}:{}",
            row["provider"].as_str().unwrap(),
            row["provider_conversation_id"].as_str().unwrap()
        );
        labels.insert(row["id"].as_str().unwrap().to_owned(), label);
    }
    for row in rows("conversation_messages") {
        let conversation = &labels[row["conversation_id"].as_str().unwrap()];
        labels.insert(
            row["id"].as_str().unwrap().to_owned(),
            format!("msg:{conversation}:{}", row["seq"]),
        );
    }
    for row in rows("conversation_import_files") {
        labels.insert(
            row["id"].as_str().unwrap().to_owned(),
            format!(
                "file:{}",
                row["path"].as_str().unwrap().replace(root, "<root>")
            ),
        );
    }
    let mut batches = rows("conversation_import_batches");
    batches.sort_by(|a, b| a["started_at"].as_str().cmp(&b["started_at"].as_str()));
    for (index, row) in batches.iter().enumerate() {
        labels.insert(
            row["id"].as_str().unwrap().to_owned(),
            format!("batch:{index}"),
        );
    }
    labels
}

/// Keys that hold wall-clock times or digests of absolute paths.
fn volatile(key: &str, object: &Map<String, Value>) -> bool {
    let batch = object.contains_key("files_seen") || object.contains_key("filesSeen");
    let watermark = object.contains_key("watermark_kind");
    let import_file = object.contains_key("parser_version") && object.contains_key("source_kind");
    matches!(
        key,
        "created_at"
            | "imported_at"
            | "createdAt"
            | "importedAt"
            | "last_imported_at"
            | "lastImportedAt"
            | "finished_at"
            | "finishedAt"
    ) || (batch && matches!(key, "started_at" | "startedAt"))
        || (watermark && matches!(key, "id" | "updated_at" | "last_batch_id"))
        || (import_file && key == "content_hash")
}

/// IDs become labels, the root `<root>`, numbers floats, and volatile keys
/// go. Import file metadata, which holds a digest of the paths, is compared
/// parsed, without it.
fn normalize(value: &Value, labels: &HashMap<String, String>, root: &str) -> Value {
    match value {
        Value::String(text) => Value::String(
            labels
                .get(text)
                .cloned()
                .unwrap_or_else(|| text.replace(root, "<root>")),
        ),
        Value::Number(number) => json!(number.as_f64()),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| normalize(item, labels, root))
                .collect(),
        ),
        Value::Object(object) => {
            let import_file =
                object.contains_key("parser_version") && object.contains_key("source_kind");
            Value::Object(
                object
                    .iter()
                    .filter(|(key, _)| !volatile(key, object))
                    .map(|(key, value)| {
                        let key = labels
                            .get(key)
                            .cloned()
                            .unwrap_or_else(|| key.replace(root, "<root>"));
                        let value = match (import_file && key == "metadata", value.as_str()) {
                            (true, Some(text)) => {
                                let mut parsed: Value = serde_json::from_str(text).unwrap();
                                if let Some(fingerprint) = parsed["fingerprint"].as_object_mut() {
                                    fingerprint.remove("physicalDigest");
                                }
                                normalize(&parsed, labels, root)
                            }
                            // bm25 sums in a different order in each SQLite.
                            _ if key == "score" => {
                                json!(format!("{:.9e}", value.as_f64().unwrap_or_default()))
                            }
                            _ => normalize(value, labels, root),
                        };
                        (key, value)
                    })
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// Rows in a stable order once their IDs are labels.
fn sorted_tables(tables: &Value, labels: &HashMap<String, String>, root: &str) -> Value {
    let object = tables.as_object().unwrap();
    Value::Object(
        object
            .iter()
            .map(|(table, rows)| {
                let mut rows: Vec<Value> = rows
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| normalize(row, labels, root))
                    .collect();
                rows.sort_by_key(|row| row.to_string());
                (table.clone(), Value::Array(rows))
            })
            .collect(),
    )
}

/// The columns the TypeScript dump has, read the way node:sqlite reads them.
async fn dump(path: &Path, golden: &Value) -> Value {
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .read_only(true);
    let mut db = <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options)
        .await
        .unwrap();
    // No dictionary is trained here, so payloads are stored as plain text.
    let compressed: i64 =
        sqlx::query_scalar("select count(*) from conversation_messages where dict_id is not null")
            .fetch_one(&mut db)
            .await
            .unwrap();
    assert_eq!(compressed, 0);
    let mut out = Map::new();
    for (table, rows) in golden.as_object().unwrap() {
        let select: Vec<String> = match rows.as_array().unwrap().first() {
            Some(row) => row.as_object().unwrap().keys().cloned().collect(),
            None => {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "select count(*) from {table}"
                )))
                .fetch_one(&mut db)
                .await
                .unwrap();
                assert_eq!(count, 0, "{table} should be empty");
                out.insert(table.clone(), json!([]));
                continue;
            }
        };
        let sql = format!("select {} from {table}", select.join(", "));
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut db)
            .await
            .unwrap();
        let rows: Vec<Value> = rows
            .iter()
            .map(|row| {
                Value::Object(
                    row.columns()
                        .iter()
                        .map(|column| {
                            let raw = row.try_get_raw(column.ordinal()).unwrap();
                            let value = if raw.is_null() {
                                Value::Null
                            } else {
                                match raw.type_info().name() {
                                    "INTEGER" => json!(row.get::<i64, _>(column.ordinal())),
                                    "REAL" => json!(row.get::<f64, _>(column.ordinal())),
                                    _ => json!(row.get::<String, _>(column.ordinal())),
                                }
                            };
                            (column.name().to_owned(), value)
                        })
                        .collect(),
                )
            })
            .collect();
        out.insert(table.clone(), Value::Array(rows));
    }
    out.into()
}

#[tokio::test(flavor = "multi_thread")]
async fn imports_and_reads_like_typescript() {
    let golden = golden();
    let captured = golden["root"].as_str().unwrap();
    let work = std::env::temp_dir().join(format!("patterm-history-ingest-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    let root: PathBuf = work.join("sources");
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sources/fixtures"),
        &root,
        golden["mtime"].as_u64().unwrap(),
    );
    let ours = root.to_string_lossy().into_owned();
    let here = |value: &Value| rooted(value, captured, &ours);

    let database = work.join("history.db");
    let history = History::open(&database, Options::default()).await.unwrap();
    let inputs = ImportInputs {
        sources: serde_json::from_value::<Vec<Value>>(here(&golden["sources"]))
            .unwrap()
            .into_iter()
            .map(|source| Source {
                id: source["id"].as_str().map(str::to_owned),
                provider: serde_json::from_value(source["provider"].clone()).unwrap(),
                kind: serde_json::from_value(source["kind"].clone()).unwrap(),
                path: source["path"].as_str().unwrap().to_owned(),
            })
            .collect(),
        link: serde_json::from_value::<LinkContext>(golden["link"].clone()).unwrap(),
        secrets: vec![golden["secret"].as_str().unwrap().to_owned()],
    };

    let mut failures = Vec::new();
    for (index, run) in golden["runs"].as_array().unwrap().iter().enumerate() {
        if index == 2 {
            let grow = &golden["grow"];
            let file = PathBuf::from(here(&grow["file"]).as_str().unwrap());
            let mut text = fs::read_to_string(&file).unwrap();
            text.push_str(grow["line"].as_str().unwrap());
            fs::write(&file, text).unwrap();
            touch(&file, grow["mtime"].as_u64().unwrap());
        }
        let request: ImportRequest = serde_json::from_value(here(&run["request"])).unwrap();
        let mut steps = 0;
        let outcome = history
            .ingest(&request, &inputs, &mut |_| steps += 1)
            .await
            .unwrap();
        let expected_tables = &run["tables"];
        let tables = dump(&database, expected_tables).await;
        let (theirs, mine) = (labels(expected_tables, captured), labels(&tables, &ours));
        let mut result = run["result"].clone();
        result.as_object_mut().unwrap().remove("timelineEvent");
        let pairs = [
            (
                "result",
                normalize(&result, &theirs, captured),
                normalize(&serde_json::to_value(&outcome).unwrap(), &mine, &ours),
            ),
            ("progress", json!(run["progressSteps"]), json!(steps)),
            (
                "tables",
                sorted_tables(expected_tables, &theirs, captured),
                sorted_tables(&tables, &mine, &ours),
            ),
        ];
        for (what, want, got) in pairs {
            if want != got {
                failures.push(format!(
                    "run {index} {what}: {}",
                    difference(&want, &got, "")
                ));
            }
        }
        if index == 0 {
            let titles: Vec<SessionTitle> =
                serde_json::from_value(golden["titles"].clone()).unwrap();
            let retitled = history.sync_session_titles(&titles).await.unwrap();
            assert_eq!(
                retitled.len() as u64,
                golden["retitled"].as_u64().unwrap(),
                "retitled"
            );
        }
    }

    let tables = dump(&database, &golden["runs"][2]["tables"]).await;
    let mine = labels(&tables, &ours);
    let theirs = labels(&golden["runs"][2]["tables"], captured);
    let id = |label: &str| {
        mine.iter()
            .find(|(_, value)| *value == label)
            .map(|(key, _)| key.clone())
            .unwrap()
    };
    let main = id("conv:claude:11111111-1111-4111-8111-111111111111");
    let resumed = id("conv:claude:22222222-2222-4222-8222-222222222222");
    let guardian = id("conv:codex:019a0000-0000-7000-8000-000000000002");
    let links: Vec<ParentLink> = serde_json::from_value(golden["parentLinks"].clone()).unwrap();
    let reader = history.reader();
    let first_three: Vec<String> = {
        let mut ids: Vec<(i64, String)> = tables["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["conversation_id"] == json!(main))
            .map(|row| {
                (
                    row["seq"].as_i64().unwrap(),
                    row["id"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        ids.sort();
        ids.into_iter().take(3).map(|(_, id)| id).collect()
    };
    let media = reader
        .media(
            &MediaQuery {
                project_id: "proj-app".into(),
                ..MediaQuery::default()
            },
            &ResumedConversation::default(),
        )
        .await
        .unwrap();
    let mut media_data = Vec::new();
    for item in &media.items {
        media_data.push(reader.media_data("proj-app", &item.sha256).await.unwrap());
    }
    let mut by_ids = reader
        .conversations_by_ids(&[main.clone(), guardian.clone()])
        .await
        .unwrap();
    by_ids.sort_by_key(|conversation| mine[&conversation.id].clone());
    let session = |id: &str| ResumedConversation {
        provider: Some("claude".into()),
        resume_id: Some(id.into()),
    };
    let reads = json!({
        "families": reader.families(&FamiliesQuery { project_id: "proj-app".into(), ..FamiliesQuery::default() }, &links).await.unwrap(),
        "familiesWeb": reader.families(&FamiliesQuery { project_id: "proj-web".into(), provider: Some(patterm_history::Provider::Opencode), ..FamiliesQuery::default() }, &[]).await.unwrap(),
        "familyRoots": reader.family_roots("proj-app", &[guardian.clone(), resumed.clone(), main.clone()], &links).await.unwrap(),
        "tail": reader.tail(&main, 3, None).await.unwrap(),
        "tailBefore": reader.tail(&main, 2, Some(3)).await.unwrap(),
        "archive": reader.archive(&ArchiveQuery { provider: "claude".into(), resume_id: "11111111-1111-4111-8111-111111111111".into(), project_id: "proj-app".into(), before: "2099-01-02T10:05:00.000Z".into(), offset: 1, limit: 3 }).await.unwrap(),
        "conversationsByIds": by_ids,
        "messageTexts": reader.message_texts(&first_three).await.unwrap(),
        "newProse": reader.new_prose(&ProseQuery {
            imported_since: "2000-01-01T00:00:00.000Z".into(),
            first_since: "2000-01-01T00:00:00.000Z".into(),
            marks: HashMap::from([(main.clone(), 2)]),
            exclude_sessions: ["sess-api".to_owned()].into(),
            limit: 4,
        }).await.unwrap(),
        "conversationForSession": reader.conversation_for_session("proj-app", "sess-resumed", Some("claude"), Some("22222222-2222-4222-8222-222222222222")).await.unwrap(),
        "importStatus": reader.import_status(20, &[]).await.unwrap(),
        "media": media,
        "mediaSession": reader.media(&MediaQuery { project_id: "proj-app".into(), session_id: Some("sess-resumed".into()), kind: Some("pasted".into()), ..MediaQuery::default() }, &session("11111111-1111-4111-8111-111111111111")).await.unwrap(),
        "mediaData": media_data,
        "searchArtifacts": reader.search_artifacts(&ArtifactSearch { query: "Summarise the open pull requests".into(), project_id: Some("proj-app".into()), kinds: None, limit: 20 }).await.unwrap(),
        "searchMessages": reader.search_messages(&MessageSearch { query: "Summarise the open pull requests".into(), project_id: "proj-app".into(), provider: None, limit: 20 }).await.unwrap(),
    });
    for (name, want) in golden["reads"].as_object().unwrap() {
        let mut want = normalize(want, &theirs, captured);
        let mut got = normalize(&reads[name], &mine, &ours);
        // Both sides sort these by random IDs.
        if name == "conversationsByIds" {
            for list in [&mut want, &mut got] {
                list.as_array_mut()
                    .unwrap()
                    .sort_by_key(|row| row["id"].to_string());
            }
        }
        if want != got {
            failures.push(format!("read {name}: {}", difference(&want, &got, "")));
        }
    }
    history.check_index().await.unwrap();

    // One TailView snapshot keeps identity and every page on the same
    // version, even when another writer commits between reads of that view.
    let conversation_id = history
        .reader()
        .conversation_for_session(
            "proj-app",
            "sess-resumed",
            Some("claude"),
            Some("22222222-2222-4222-8222-222222222222"),
        )
        .await
        .unwrap()
        .expect("the resumed conversation");
    let existing = history
        .reader()
        .tail(&conversation_id, 1000, None)
        .await
        .unwrap()
        .messages;
    let oldest = existing.first().expect("an oldest message").clone();
    let before;
    {
        let mut view = history.reader().tail_view().await.unwrap();
        let first = view
            .tail_for_session(
                "proj-app",
                "sess-resumed",
                Some("claude"),
                Some("22222222-2222-4222-8222-222222222222"),
                1,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            first
                .conversation
                .as_ref()
                .map(|conversation| conversation.id.as_str()),
            Some(conversation_id.as_str())
        );
        before = first.messages[0].seq;
        let replacements: Vec<NewMessage> = existing
            .iter()
            .map(|message| NewMessage {
                id: message.id.clone(),
                provider_message_id: message.provider_message_id.clone(),
                parent_provider_message_id: message.parent_provider_message_id.clone(),
                turn_id: message.turn_id.clone(),
                seq: message.seq,
                role: message.role.clone(),
                kind: message.kind.clone(),
                text: if message.id == oldest.id {
                    "rewritten by another writer".to_owned()
                } else {
                    message.text.clone()
                },
                tool_name: message.tool_name.clone(),
                tool_status: message.tool_status.clone(),
                tool_input_summary: message.tool_input_summary.clone(),
                tool_output_summary: message.tool_output_summary.clone(),
                redaction_count: message.redaction_count,
                token_count: message.token_count,
                provider_created_at: message.provider_created_at.clone(),
                metadata: message.metadata.0.to_string(),
                created_at: message.created_at.clone(),
            })
            .collect();
        history
            .writer()
            .replace_messages(&conversation_id, &replacements)
            .await
            .unwrap();
        let second = view.tail(&conversation_id, 10, Some(before)).await.unwrap();
        let kept = second
            .messages
            .iter()
            .find(|message| message.id == oldest.id)
            .expect("the oldest message in the same view");
        assert_eq!(kept.text, oldest.text, "the view keeps its first version");
    }
    let after = history
        .reader()
        .tail(&conversation_id, 10, Some(before))
        .await
        .unwrap();
    let rewritten = after
        .messages
        .iter()
        .find(|message| message.id == oldest.id)
        .expect("the oldest message in a new view");
    assert_eq!(rewritten.text, "rewritten by another writer");

    history.close().await;
    let _ = fs::remove_dir_all(&work);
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
