//! Search goldens use the TypeScript fixture's published passages and
//! vectors. The separate native parity test checks indexing and inference
//! when the embedding model is installed or set by PATTERM_EMBEDDING_MODEL.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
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
    Reader, SessionState,
};
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection};

struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "patterm-history-semantic-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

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

fn goldens() -> Value {
    let goldens: Value = serde_json::from_str(include_str!("semantic/semantic.json")).unwrap();
    assert_eq!(goldens["modelKey"], MODEL_KEY);
    goldens
}

async fn fixture_history(scratch: &Scratch, goldens: &Value) -> (History, SqliteConnection) {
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
    let raw = SqliteConnection::connect(&format!("sqlite://{}", target.display()))
        .await
        .unwrap();
    (history, raw)
}

#[tokio::test(flavor = "multi_thread")]
async fn native_embeddings_match_the_typescript_fixture() {
    let Some(path) = model() else {
        eprintln!("skipped native inference: the embedding model is not installed");
        return;
    };
    {
        use patterm_llama::{Context, Error, Model};

        let model = Model::load(&path).unwrap();
        for length in 0..=4 {
            assert!(matches!(
                Context::new(&model, length, 2),
                Err(Error::ContextTooShort)
            ));
        }
        let mut shortest = Context::new(&model, 5, 2).unwrap();
        let vector = shortest.embed("one two three").unwrap().unwrap();
        assert_eq!(vector.len(), model.embedding_size());
    }

    let goldens = goldens();
    let scratch = Scratch::new("native");
    let (history, mut raw) = fixture_history(&scratch, &goldens).await;
    // Settled, as the capture had it, so the indexer reads it at once.
    sqlx::query("update history_embedding_queue set marked_at = '1970-01-01T00:00:00.000Z'")
        .execute(&mut raw)
        .await
        .unwrap();

    let embedder = Embedder::load(&path, 2).unwrap();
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
    }
    raw.close().await.unwrap();

    for query in goldens["queries"].as_array().unwrap() {
        let text = query["text"].as_str().unwrap();
        let theirs = floats(&STANDARD.decode(query["vector"].as_str().unwrap()).unwrap());
        let ours = embedder.embed_query(text).await.unwrap().unwrap();
        let agreement = cosine(&ours, &theirs);
        assert!(
            agreement >= MIN_COSINE,
            "query {text:?}: cosine {agreement}"
        );
    }
    history.close().await;
}

#[tokio::test]
async fn semantic_search_matches_the_typescript_services() {
    let goldens = goldens();
    let scratch = Scratch::new("search");
    let (history, mut raw) = fixture_history(&scratch, &goldens).await;
    for (hash, vector) in goldens["vectors"].as_object().unwrap() {
        sqlx::query(
            "insert into history_embedding_vectors (model_key, content_hash, vector)
             values (?, ?, ?)",
        )
        .bind(MODEL_KEY)
        .bind(hash)
        .bind(STANDARD.decode(vector.as_str().unwrap()).unwrap())
        .execute(&mut raw)
        .await
        .unwrap();
    }
    // Tied scores keep publication order. The indexer publishes newer
    // conversations first, then each conversation's passages in order.
    sqlx::query(
        "insert into history_embedding_passages
           (conversation_id, message_id, seq, chunk, model_key, content_hash)
         select c.id, p.value ->> '$.message_id', p.value ->> '$.seq',
           p.value ->> '$.chunk', ?, p.value ->> '$.content_hash'
         from json_each(?) p join conversations c on c.id = p.value ->> '$.conversation_id'
         order by c.updated_at desc, p.value ->> '$.seq', p.value ->> '$.chunk'",
    )
    .bind(MODEL_KEY)
    .bind(goldens["published"].to_string())
    .execute(&mut raw)
    .await
    .unwrap();
    raw.close().await.unwrap();

    let mut query_vectors = HashMap::new();
    for query in goldens["queries"].as_array().unwrap() {
        let text = query["text"].as_str().unwrap();
        let vector = floats(&STANDARD.decode(query["vector"].as_str().unwrap()).unwrap());
        query_vectors.insert(text, vector);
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
            "messages" | "conversations" => hybrid(reader, case, Some(semantic)).await,
            other => panic!("unknown method {other}"),
        };
        if !same(&actual, &case["expected"]) {
            failures.push(format!(
                "{}\n  expected {}\n  actual   {}",
                case["name"], case["expected"], actual
            ));
        }
    }
    for (method, result_key) in [("messages", "results"), ("conversations", "conversations")] {
        let case = cases
            .iter()
            .find(|case| case["method"] == method && case["input"]["query"] == "terminal")
            .unwrap();
        let keyword = hybrid(reader, case, None).await;
        assert_eq!(keyword["semantic"], false);
        assert!(!keyword[result_key].as_array().unwrap().is_empty());
        // A cold matrix build needs another task on this runtime, so the
        // expired deadline wins regardless of how quickly SQLite replies.
        let cold = PassageIndex::default();
        let expired = SemanticQuery {
            index: &cold,
            vector: &query_vectors["terminal"],
            deadline: tokio::time::Instant::now() - Duration::from_secs(1),
        };
        assert_eq!(
            hybrid(reader, case, Some(expired)).await,
            keyword,
            "{method}"
        );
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

async fn hybrid(reader: &Reader, case: &Value, semantic: Option<SemanticQuery<'_>>) -> Value {
    let input = case["input"].clone();
    match case["method"].as_str().unwrap() {
        "messages" => {
            let input: MessageSearch = serde_json::from_value(input).unwrap();
            let found = reader
                .hybrid_search_messages(&input, semantic)
                .await
                .unwrap();
            serde_json::to_value(found).unwrap()
        }
        "conversations" => {
            let input: ConversationSearch = serde_json::from_value(input).unwrap();
            let sessions: Vec<SessionState> =
                serde_json::from_value(case.get("sessions").cloned().unwrap_or(json!([]))).unwrap();
            let found = reader
                .hybrid_search_conversations(&input, &sessions, semantic)
                .await
                .unwrap();
            serde_json::to_value(found).unwrap()
        }
        other => panic!("unknown hybrid method {other}"),
    }
}
