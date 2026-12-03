//! Imports one sampled bucket of a real `history.db` and times searches and
//! page reads against the result, the M0.9 query set included.
//!
//!     cargo run --release -p patterm-history --example sample -- SOURCE TARGET [BUCKET]
//!
//! SOURCE is opened read-only. TARGET must not exist; delete it afterwards.

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use patterm_history::{
    ArtifactSearch, ConversationSearch, GetQuery, History, ListQuery, MessageSearch, Options,
    Selection,
};
use sqlx::Connection;

const QUERIES: &[&str] = &[
    "function",
    "file",
    "test",
    "error",
    "project",
    "user",
    "import",
    "server",
    "tool",
    "conversation",
    "tokio",
    "alacritty_terminal",
    "sqlite3",
    "node:sqlite",
    "zstd",
    "use_railway",
    "mbx",
    "patterm_mcp",
    "package.json",
    "src/main.rs",
    "Cargo.toml",
    "app/Services",
    "history.db",
    "PLAN.md",
    "AGENTS.md",
    "pnpm-lock.yaml",
    "permission denied",
    "No such file or directory",
    "failed to compile",
    "connection refused",
    "exit code",
    "syntax error",
    "undefined reference",
    "database is locked",
    "\"cargo check\"",
    "\"pull request\"",
    "\"read only\"",
    "\"working directory\"",
    "rust rewrite",
    "test failures",
    "github actions",
    "configur",
    "authen",
    "checkp",
    "migrat",
    "decomp",
    "websock",
    "fs",
    "npm",
    "SQLite WAL",
    "PostgreSQL",
    "Überprüfung",
    "sélection",
    "command not found",
];
const RUNS: usize = 5;

fn percentiles(label: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at =
        |p: f64| samples[((samples.len() - 1) as f64 * p).round() as usize].as_secs_f64() * 1000.0;
    println!(
        "{label}: n={} p50={:.2}ms p95={:.2}ms max={:.2}ms",
        samples.len(),
        at(0.5),
        at(0.95),
        at(1.0)
    );
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let source = PathBuf::from(args.next().expect("SOURCE"));
    let target = PathBuf::from(args.next().expect("TARGET"));
    let bucket = args.next().map_or(0, |b| b.parse().unwrap());

    let report = patterm_history::import(&source, &target, Selection::Bucket(bucket), 15 << 30)
        .await
        .unwrap();
    println!("{report}");
    for suffix in ["", "-wal"] {
        let path = format!("{}{suffix}", target.display());
        println!(
            "{path}: {} bytes",
            std::fs::metadata(&path).map_or(0, |m| m.len())
        );
    }

    let mut plain =
        sqlx::SqliteConnection::connect(&format!("sqlite://{}?mode=ro", target.display()))
            .await
            .unwrap();
    let projects: Vec<String> = sqlx::query_scalar(
        "select project_id from conversations where project_id is not null group by project_id
        order by count(*) desc limit 3",
    )
    .fetch_all(&mut plain)
    .await
    .unwrap();
    let conversations: Vec<String> =
        sqlx::query_scalar("select id from conversations order by doc_id limit 20")
            .fetch_all(&mut plain)
            .await
            .unwrap();
    plain.close().await.unwrap();

    let history = History::open(&target, Options::default()).await.unwrap();
    let reader = history.reader();
    let (mut artifacts, mut messages, mut grouped) = (Vec::new(), Vec::new(), Vec::new());
    for (i, query) in QUERIES.iter().enumerate() {
        let project = projects[i / 6 % projects.len()].clone();
        for _ in 0..RUNS {
            let started = Instant::now();
            reader
                .search_artifacts(&ArtifactSearch {
                    query: (*query).to_owned(),
                    project_id: (i % 6 == 0).then(|| project.clone()),
                    kinds: (i % 13 == 0).then(|| vec!["conversation_message".to_owned()]),
                    limit: 25,
                })
                .await
                .unwrap();
            artifacts.push(started.elapsed());

            let started = Instant::now();
            reader
                .search_messages(&MessageSearch {
                    query: (*query).to_owned(),
                    project_id: project.clone(),
                    provider: None,
                    limit: 20,
                })
                .await
                .unwrap();
            messages.push(started.elapsed());

            let started = Instant::now();
            let search: ConversationSearch = serde_json::from_value(serde_json::json!({
                "query": query, "project_id": project, "limit": 30
            }))
            .unwrap();
            reader.search_conversations(&search, &[]).await.unwrap();
            grouped.push(started.elapsed());
        }
    }
    percentiles("search_artifacts", artifacts);
    percentiles("search_messages", messages);
    percentiles("search_conversations", grouped);

    let (mut lists, mut gets) = (Vec::new(), Vec::new());
    for project in &projects {
        for _ in 0..RUNS {
            let started = Instant::now();
            reader
                .list(
                    &ListQuery {
                        project_id: Some(project.clone()),
                        limit: 30,
                        ..Default::default()
                    },
                    &[],
                )
                .await
                .unwrap();
            lists.push(started.elapsed());
        }
    }
    for id in &conversations {
        for _ in 0..RUNS {
            let started = Instant::now();
            reader
                .get(&GetQuery {
                    conversation_id: id.clone(),
                    ..Default::default()
                })
                .await
                .unwrap();
            gets.push(started.elapsed());
        }
    }
    percentiles("list (30)", lists);
    percentiles("get (80 messages)", gets);
    history.close().await;
}
