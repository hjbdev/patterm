//! Embeds the synthetic history `tests/semantic/capture.ts` embedded with the
//! TypeScript services and checks the passages match and the passage and
//! query vectors agree. The vectors depend on the compiler, so they compare
//! by cosine. Passage hits and hybrid results must then match exactly when
//! searched with the TypeScript vectors. Needs the installed model: in the
//! server's data directory or at `PATTERM_EMBEDDING_MODEL`. Without it the
//! test says so and passes.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use patterm_history::semantic::{
    Embedder, IndexStep, MIN_SIMILARITY, MODEL_KEY, PassageIndex, PassageScope, SemanticQuery,
    model_path,
};
use patterm_history::{
    ConversationSearch, History, MessageSearch, NewConversation, NewMessage, Options, Provider,
    SessionState,
};
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn model() -> Option<PathBuf> {
    let path = std::env::var_os("PATTERM_EMBEDDING_MODEL")
        .map(PathBuf::from)
        .or_else(|| {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            Some(model_path(&home.join(".local/share/patterm-server")))
        })?;
    path.exists().then_some(path)
}

/// Agreement between this build's vectors and the TypeScript ones; live
/// history measured 0.99988 at worst.
const MIN_COSINE: f64 = 0.9995;

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_ne_bytes(*chunk))
        .collect()
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot = |x: &[f32], y: &[f32]| -> f64 {
        x.iter()
            .zip(y)
            .map(|(p, q)| f64::from(*p) * f64::from(*q))
            .sum()
    };
    dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
}

/// JSON equality, with numbers equal to within serde_json's parsing, which
/// can be a unit in the last place off.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            (x - y).abs() <= 1e-12 * x.abs().max(y.abs())
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

async fn rows(connection: &mut SqliteConnection, sql: &str) -> Value {
    let rows: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_all(connection)
        .await
        .unwrap();
    Value::Array(
        rows.into_iter()
            .map(|(row,)| serde_json::from_str(&row).unwrap())
            .collect(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn semantic_search_matches_the_typescript_services() {
    let Some(model) = model() else {
        eprintln!("skipped: the embedding model is not installed");
        return;
    };
    let goldens: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/semantic/semantic.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(goldens["modelKey"], MODEL_KEY);

    let scratch = Scratch(
        std::env::temp_dir().join(format!("patterm-history-semantic-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&scratch.0);
    std::fs::create_dir_all(&scratch.0).unwrap();
    let target = scratch.0.join("history.db");
    let history = History::open(
        &target,
        Options {
            readers: 2,
            ..Options::default()
        },
    )
    .await
    .unwrap();
    let writer = history.writer();
    for set in goldens["corpus"].as_array().unwrap() {
        let conversation: NewConversation =
            serde_json::from_value(set["conversation"].clone()).unwrap();
        let messages: Vec<NewMessage> = serde_json::from_value(set["messages"].clone()).unwrap();
        writer.upsert_conversation(&conversation).await.unwrap();
        writer
            .replace_messages(&conversation.id, &messages)
            .await
            .unwrap();
    }
    // Settled, as the capture had it, so the indexer reads it at once.
    let mut raw = SqliteConnection::connect(&format!("sqlite://{}", target.display()))
        .await
        .unwrap();
    sqlx::query("update history_embedding_queue set marked_at = '1970-01-01T00:00:00.000Z'")
        .execute(&mut raw)
        .await
        .unwrap();

    let embedder = Embedder::load(&model, 4).unwrap();
    loop {
        match history.embed_next(&embedder, || true).await.unwrap() {
            IndexStep::Idle => break,
            IndexStep::Indexed => {}
            other => panic!("indexing stopped: {other:?}"),
        }
    }
    let published = rows(
        &mut raw,
        "select json_object('conversation_id', conversation_id, 'message_id', message_id, 'seq', seq,
          'chunk', chunk, 'content_hash', content_hash)
        from history_embedding_passages order by conversation_id, message_id, chunk",
    )
    .await;
    assert!(same(&published, &goldens["published"]));
    let state = rows(
        &mut raw,
        "select json_object('conversation_id', conversation_id, 'passage_count', passage_count)
        from history_embedding_state order by conversation_id",
    )
    .await;
    assert!(same(&state, &goldens["state"]));
    let vectors: Vec<(String, Vec<u8>)> =
        sqlx::query_as("select content_hash, vector from history_embedding_vectors")
            .fetch_all(&mut raw)
            .await
            .unwrap();
    let expected = goldens["vectors"].as_object().unwrap();
    assert_eq!(vectors.len(), expected.len());
    for (hash, vector) in vectors {
        let theirs = STANDARD.decode(expected[&hash].as_str().unwrap()).unwrap();
        let agreement = cosine(&floats(&vector), &floats(&theirs));
        assert!(
            agreement >= MIN_COSINE,
            "passage {hash}: cosine {agreement}"
        );
        sqlx::query("update history_embedding_vectors set vector = ? where content_hash = ?")
            .bind(theirs)
            .bind(&hash)
            .execute(&mut raw)
            .await
            .unwrap();
    }
    raw.close().await.unwrap();

    let mut query_vectors = HashMap::new();
    for query in goldens["queries"].as_array().unwrap() {
        let text = query["text"].as_str().unwrap();
        let theirs = floats(&STANDARD.decode(query["vector"].as_str().unwrap()).unwrap());
        let ours = embedder.embed_query(text).await.unwrap().unwrap();
        let agreement = cosine(&ours, &theirs);
        assert!(
            agreement >= MIN_COSINE,
            "query {text:?}: cosine {agreement}"
        );
        query_vectors.insert(text.to_owned(), theirs);
    }

    let index = PassageIndex::default();
    let reader = history.reader();
    let mut failures = Vec::new();
    let cases = goldens["cases"].as_array().unwrap();
    for case in cases {
        let input = &case["input"];
        let semantic = SemanticQuery {
            index: &index,
            vector: &query_vectors[input["query"].as_str().unwrap()],
            deadline: tokio::time::Instant::now() + Duration::from_secs(60),
        };
        let actual = match case["method"].as_str().unwrap() {
            "passages" => {
                let scope = PassageScope {
                    project_id: input["project_id"].as_str().unwrap().to_owned(),
                    provider: serde_json::from_value::<Option<Provider>>(
                        input.get("provider").cloned().unwrap_or(Value::Null),
                    )
                    .unwrap(),
                    hidden_sessions: Vec::new(),
                };
                let hits = index
                    .nearest(reader, semantic.vector, &scope, 400, MIN_SIMILARITY)
                    .await
                    .unwrap();
                serde_json::to_value(hits).unwrap()
            }
            "messages" => {
                let input: MessageSearch = serde_json::from_value(input.clone()).unwrap();
                let found = reader
                    .hybrid_search_messages(&input, Some(semantic))
                    .await
                    .unwrap();
                serde_json::to_value(found).unwrap()
            }
            "conversations" => {
                let input: ConversationSearch = serde_json::from_value(input.clone()).unwrap();
                let sessions: Vec<SessionState> =
                    serde_json::from_value(case.get("sessions").cloned().unwrap_or(json!([])))
                        .unwrap();
                let found = reader
                    .hybrid_search_conversations(&input, &sessions, Some(semantic))
                    .await
                    .unwrap();
                serde_json::to_value(found).unwrap()
            }
            other => panic!("unknown method {other}"),
        };
        if !same(&actual, &case["expected"]) {
            failures.push(format!(
                "{}\n  expected {}\n  actual   {}",
                case["name"], case["expected"], actual
            ));
        }
    }
    history.close().await;
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
