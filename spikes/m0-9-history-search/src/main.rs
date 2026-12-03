mod search;
mod storage;
mod tantivy_index;

use anyhow::{Result, ensure};
use search::{
    Case, Hits, Mode,
    OutputPolicy::{Cap, Full, NoRaw},
    ms, pct,
};
use sqlx::{AssertSqlSafe, Connection, Row, SqliteConnection};
use std::{fs, path::Path, time::Instant};
use storage::{MSG, Shape};
use tantivy_index::Sidecar;

type Results = Vec<std::result::Result<Hits, String>>;

const REPEATS: usize = 5;
const IMPORT_BATCHES: usize = 10;
const IMPORT_ROWS: usize = 500;

async fn verify(raw: &Path, zipped: &Path) -> Result<()> {
    let mut db = storage::stage(zipped).await?;
    storage::decoder(&mut db).await?;
    sqlx::query("ATTACH DATABASE ? AS plain")
        .bind(format!("file:{}?mode=ro", raw.display()))
        .execute(&mut db)
        .await?;
    let fields = storage::PAYLOAD
        .iter()
        .map(|field| {
            format!(
                "CAST(a.{field} AS BLOB) IS NOT CAST(history_unzip(b.{field},b.dict_id) AS BLOB)"
            )
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    let differences:i64=sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM plain.{MSG} a LEFT JOIN main.{MSG} b ON a.rowid=b.rowid WHERE b.id IS NULL OR {fields}"))).fetch_one(&mut db).await?;
    let extra:i64=sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM main.{MSG} b LEFT JOIN plain.{MSG} a ON a.rowid=b.rowid WHERE a.id IS NULL"))).fetch_one(&mut db).await?;
    ensure!(
        differences == 0 && extra == 0,
        "compression altered {differences} rows, {extra} extras"
    );
    println!(
        "lossless_check matched all four payload columns, NULL versus empty and stable rowids"
    );
    Ok(())
}

async fn read_pages(db: &mut SqliteConnection, name: &str, zipped: bool) -> Result<()> {
    let ids:Vec<String>=sqlx::query_scalar("SELECT conversation_id FROM conversation_messages GROUP BY conversation_id HAVING count(*)>=50 ORDER BY min(rowid) LIMIT 25").fetch_all(&mut *db).await?;
    let fields = storage::PAYLOAD
        .iter()
        .map(|f| storage::unzip(f, zipped))
        .collect::<Vec<_>>()
        .join(",");
    let query=format!("SELECT id,conversation_id,provider_message_id,parent_provider_message_id,turn_id,seq,role,kind,tool_name,tool_status,redaction_count,token_count,provider_created_at,created_at,{fields}
        FROM {MSG} WHERE conversation_id=? ORDER BY seq LIMIT 50");
    let mut warm = Vec::new();
    let mut first = Vec::new();
    let mut read_bytes = 0;
    for run in 0..=REPEATS {
        for id in &ids {
            let time = Instant::now();
            let rows = sqlx::query(AssertSqlSafe(query.as_str()))
                .bind(id)
                .fetch_all(&mut *db)
                .await?;
            ensure!(rows.len() == 50, "not a 50-row page");
            let mut size = 0;
            for row in rows {
                for col in 14..18 {
                    size += row.get::<Option<&str>, _>(col).map_or(0, str::len);
                }
            }
            if run == 0 {
                first.push(ms(time));
                read_bytes += size;
            } else {
                warm.push(ms(time));
            }
        }
    }
    let (a, b) = pct(&warm);
    let (c, d) = pct(&first);
    println!(
        "pages {name} warmed_p50_ms {a:.3} warmed_p95_ms {b:.3} first_p50_ms {c:.3} first_p95_ms {d:.3} pages {} mean_payload_B {}",
        warm.len(),
        read_bytes / ids.len()
    );
    Ok(())
}

async fn search_bench(
    db: &mut SqliteConnection,
    name: &str,
    cases: &[Case],
    zipped: bool,
    sidecar: Option<&Sidecar>,
) -> Result<Results> {
    let mut warm = Vec::new();
    let mut first = Vec::new();
    let mut conv = Vec::new();
    let mut artifact = Vec::new();
    let mut result = Vec::new();
    for run in 0..=REPEATS {
        for (case_index, case) in cases.iter().enumerate() {
            let start = Instant::now();
            let now = if let Some(index) = sidecar {
                index.search(db, case).await
            } else {
                search::fts_search(db, case, zipped).await
            };
            let elapsed = ms(start);
            if now.is_ok() {
                if run == 0 {
                    first.push(elapsed);
                } else {
                    warm.push(elapsed);
                    if case.mode == Mode::Conversation {
                        conv.push(elapsed);
                    } else {
                        artifact.push(elapsed);
                    }
                }
            }
            if run == 0 {
                result.push(now.map_err(|error| {
                    let display = error.to_string();
                    if display.contains("queries are not supported (detail!=full)") {
                        "phrase unsupported by detail=column".into()
                    } else {
                        display
                    }
                }));
            } else if let (Ok(old), Ok(new)) = (&result[case_index], &now) {
                ensure!(
                    old == new,
                    "search was non-deterministic in {name}, {}",
                    case.label
                );
            }
        }
    }
    let (a, b) = pct(&warm);
    let (c, d) = pct(&first);
    let (e, f) = pct(&conv);
    let (g, h) = pct(&artifact);
    println!(
        "search {name} warmed_p50_ms {a:.3} warmed_p95_ms {b:.3} first_p50_ms {c:.3} first_p95_ms {d:.3} conversation_p50_ms {e:.3} conversation_p95_ms {f:.3} artifacts_p50_ms {g:.3} artifacts_p95_ms {h:.3} samples {}",
        warm.len()
    );
    Ok(result)
}

fn crash_at(phase: &str) -> Result<()> {
    if std::env::var("M09_STOP_AT").as_deref() == Ok(phase) {
        println!("probe stop {phase}");
        let pid = std::process::id().to_string();
        std::process::Command::new("kill")
            .args(["-KILL", &pid])
            .status()?;
        anyhow::bail!("probe did not terminate");
    }
    Ok(())
}

async fn recover(phase: &str) -> Result<()> {
    storage::guard()?;
    let path = Path::new("scratch/layout.db");
    ensure!(path.exists(), "no interrupted layout");
    let mut db = storage::stage(path).await?;
    storage::decoder(&mut db).await?;
    let mut index = Sidecar::reopen(Path::new("scratch/index"))?;
    let total: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM conversations)+(SELECT count(*) FROM conversation_messages)",
    )
    .fetch_one(&mut db)
    .await?;
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM history_search_outbox")
        .fetch_one(&mut db)
        .await?;
    ensure!(pending == IMPORT_ROWS as i64);
    let overshoot = match phase {
        "sqlite" => pending,
        "tantivy" => 0,
        _ => anyhow::bail!("unrecognised crash phase"),
    };
    ensure!(index.reader.searcher().num_docs() == (total - overshoot) as u64);
    let (_, _, applied) = index.replay(&mut db, true).await?;
    let residual: i64 = sqlx::query_scalar("SELECT count(*) FROM history_search_outbox")
        .fetch_one(&mut db)
        .await?;
    ensure!(
        applied == overshoot as usize
            && residual == 0
            && index.reader.searcher().num_docs() == total as u64
    );
    index.finish()?;
    println!(
        "probe recovered {phase} pending {pending} replayed {applied} final_count {total} remaining_outbox {residual}"
    );
    Ok(())
}

async fn increment(
    db: &mut SqliteConnection,
    raw: &mut SqliteConnection,
    path: &Path,
    name: &str,
    zipped: bool,
    dict: &[u8],
    mut sidecar: Option<&mut Sidecar>,
) -> Result<()> {
    let shape = Shape::read(raw, MSG).await?;
    let sql = shape.insert_sql(zipped);
    let periods = if sidecar.is_some() {
        storage::exec(db,"CREATE TABLE history_search_outbox(seq INTEGER PRIMARY KEY AUTOINCREMENT,doc INTEGER NOT NULL)").await?;
        true
    } else {
        false
    };
    let mut zip = zstd::bulk::Compressor::with_dictionary(3, dict)?;
    let mut last: i64 = sqlx::query_scalar("SELECT max(rowid) FROM conversation_messages")
        .fetch_one(&mut *db)
        .await?;
    let pool: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_messages")
        .fetch_one(&mut *raw)
        .await?;
    let stride = (pool / (IMPORT_ROWS * (IMPORT_BATCHES + 1) * 3 / 2) as i64).clamp(1, 31);
    let mut cursor = 0;
    let mut totals = Vec::new();
    let mut deletes = Vec::new();
    let mut adds = Vec::new();
    let mut commits = Vec::new();
    let mut side_deletes = Vec::new();
    let mut delete_commits = Vec::new();
    let mut peak = 0;
    let before = if let Some(index) = sidecar.as_deref() {
        index.reader.searcher().num_docs()
    } else {
        0
    };
    for run in 0..=IMPORT_BATCHES {
        let start = last;
        let rows=sqlx::query("SELECT rowid,* FROM conversation_messages WHERE rowid>? AND (rowid % ?)=0 ORDER BY rowid LIMIT ?")
            .bind(cursor).bind(stride).bind(IMPORT_ROWS as i64).fetch_all(&mut *raw).await?;
        ensure!(
            rows.len() == IMPORT_ROWS,
            "ran out of sampled messages for a benchmark batch"
        );
        cursor = rows.last().unwrap().get("rowid");
        let t = Instant::now();
        let mut tx = db.begin().await?;
        for row in rows {
            last += 1;
            shape
                .insert(
                    &mut tx,
                    &sql,
                    &row,
                    if zipped { Some(&mut zip) } else { None },
                    Some(last),
                )
                .await?;
        }
        if periods {
            sqlx::query("INSERT INTO history_search_outbox(doc) SELECT rowid FROM conversation_messages WHERE rowid>?")
                .bind(start).execute(&mut *tx).await?;
        } else {
            sqlx::query(AssertSqlSafe(format!(
                "INSERT INTO {f}(rowid,{cols}) SELECT rowid,{cols} FROM {a} WHERE rowid>?",
                f = search::FTS,
                cols = search::COLS,
                a = search::ARTIFACTS
            )))
            .bind(start)
            .execute(&mut *tx)
            .await?;
            search::mapping(&mut tx, start, last).await?;
        }
        tx.commit().await?;
        if let Some(index) = sidecar.as_deref_mut() {
            if run == 0 {
                index.verify_reopened(before)?;
                crash_at("sqlite")?;
            }
            let (add, commit, count) = index.replay(db, run != 0).await?;
            ensure!(count == IMPORT_ROWS);
            if run > 0 {
                adds.push(add);
                commits.push(commit);
            }
            ensure!(index.reader.searcher().num_docs() == before + IMPORT_ROWS as u64);
            if run == 0 {
                index.verify_reopened(before + IMPORT_ROWS as u64)?;
                crash_at("tantivy")?;
                let (_, _, count) = index.replay(db, true).await?;
                ensure!(
                    count == 0 && index.reader.searcher().num_docs() == before + IMPORT_ROWS as u64
                );
            }
        }
        if run > 0 {
            totals.push(ms(t));
        }
        peak = peak.max(storage::wal(path));
        let t = Instant::now();
        let mut tx = db.begin().await?;
        if periods {
            sqlx::query("INSERT INTO history_search_outbox(doc) SELECT rowid FROM conversation_messages WHERE rowid>?")
                .bind(start).execute(&mut *tx).await?;
        } else {
            let stmt = if zipped {
                format!(
                    "INSERT INTO {f}({f},rowid,{cols}) SELECT 'delete',rowid,{cols} FROM {a} WHERE rowid>?",
                    f = search::FTS,
                    cols = search::COLS,
                    a = search::ARTIFACTS
                )
            } else {
                format!("DELETE FROM {} WHERE rowid>?", search::FTS)
            };
            sqlx::query(AssertSqlSafe(stmt))
                .bind(start)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM conversation_history_rows WHERE fts_rowid>?")
                .bind(start)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("DELETE FROM conversation_messages WHERE rowid>?")
            .bind(start)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        if let Some(index) = sidecar.as_deref_mut() {
            let (delete, commit, count) = index.replay(db, true).await?;
            ensure!(count == IMPORT_ROWS && index.reader.searcher().num_docs() == before);
            if run > 0 {
                side_deletes.push(delete);
                delete_commits.push(commit);
            }
        }
        if run > 0 {
            deletes.push(ms(t));
        }
        peak = peak.max(storage::wal(path));
    }
    let (a, b) = pct(&totals);
    let (c, d) = pct(&deletes);
    println!(
        "increment {name} batches {IMPORT_BATCHES} rows_per_batch {IMPORT_ROWS} add_total_p50_ms {a:.3} add_total_p95_ms {b:.3} add_p50_us_per_msg {:.3} delete_total_p50_ms {c:.3} delete_total_p95_ms {d:.3} peak_wal_B {peak}",
        a * 1000. / IMPORT_ROWS as f64
    );
    if periods {
        let (a, b) = pct(&adds);
        let (c, d) = pct(&commits);
        let (e, f) = pct(&side_deletes);
        let (g, h) = pct(&delete_commits);
        println!(
            "sidecar_increment {name} add_replay_p50_ms {a:.3} add_replay_p95_ms {b:.3} add_commit_p50_ms {c:.3} add_commit_p95_ms {d:.3} delete_replay_p50_ms {e:.3} delete_replay_p95_ms {f:.3} delete_commit_p50_ms {g:.3} delete_commit_p95_ms {h:.3}"
        );
    }
    storage::checkpoint(db).await?;
    Ok(())
}

async fn pruning(
    name: &str,
    case: &Case,
    before: &std::result::Result<Hits, String>,
    after: &std::result::Result<Hits, String>,
    db: &mut SqliteConnection,
    sidecar: Option<&Sidecar>,
) -> Result<()> {
    let (Ok(before), Ok(after)) = (before, after) else {
        return Ok(());
    };
    let mut lost = 0;
    let mut still_match = 0;
    for (key, _, rowid) in before {
        if after.iter().any(|entry| &entry.0 == key) {
            continue;
        }
        lost += 1;
        let matches = if let Some(index) = sidecar {
            index.doc_matches(case, *rowid)?
        } else {
            search::doc_matches(db, case, *rowid).await?
        };
        still_match += usize::from(matches);
    }
    if lost != 0 {
        println!(
            "pruning\t{name}\t{}\t{}\t{lost}\t{still_match}",
            case.label, case.query
        );
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    fs::create_dir_all("scratch")?;
    if let [command, phase] = args.as_slice()
        && command == "recover"
    {
        return recover(phase).await;
    }
    let raw = Path::new("scratch/raw.db");
    if let [command, src, bucket] = args.as_slice()
        && command == "sample"
    {
        ensure!(
            !raw.exists(),
            "sample command requires an empty scratch directory"
        );
        return storage::sample(Path::new(src), raw, bucket.parse()?).await;
    }
    ensure!(raw.exists(), "run sample first: sample SOURCE BUCKET");
    let zipped = Path::new("scratch/zip.db");
    let mut raw_db = storage::open(raw, true).await?;
    let version: String = sqlx::query_scalar("SELECT sqlite_version()")
        .fetch_one(&mut raw_db)
        .await?;
    println!(
        "engine sqlite {version} sqlx 0.9.1 tantivy 0.27.0 zstd_sys {}",
        zstd::zstd_safe::version_string()
    );
    let dict = if zipped.exists() {
        let mut db = storage::open(zipped, true).await?;
        sqlx::query_scalar("SELECT dict FROM dictionaries WHERE id=1")
            .fetch_one(&mut db)
            .await?
    } else {
        let dict = storage::train(&mut raw_db).await?;
        storage::zip(&mut raw_db, zipped, &dict).await?;
        verify(raw, zipped).await?;
        dict
    };
    let (messages,tool_results,text,metadata,input,output): (i64,i64,i64,i64,i64,i64) = sqlx::query_as(
        "SELECT count(*),sum(kind='tool_result'),sum(length(CAST(text AS BLOB))),sum(length(CAST(metadata AS BLOB))),
         sum(length(CAST(tool_input_summary AS BLOB))),sum(length(CAST(tool_output_summary AS BLOB))) FROM conversation_messages")
        .fetch_one(&mut raw_db).await?;
    println!(
        "payload messages {messages} tool_results {tool_results} text_B {text} metadata_B {metadata} tool_input_B {input} tool_output_B {output}"
    );
    let cases = search::cases(&mut raw_db).await?;
    let layouts = [
        ("baseline", false, Full, false, None),
        ("sqlite_full", true, Full, false, None),
        ("sqlite_cap", true, Cap, false, None),
        ("sqlite_column", true, Full, true, None),
        ("tantivy_full", true, Full, false, Some(false)),
        ("tantivy_stored", true, Full, false, Some(true)),
        ("tantivy_cap", true, Cap, false, Some(false)),
        ("tantivy_no_raw", true, NoRaw, false, Some(false)),
    ];
    let audit = args == ["audit"];
    let mut match_sets: Vec<std::collections::HashSet<i64>> = Vec::new();
    let mut base = None;
    let mut full_tantivy = None;
    let mut full_sqlite = None;
    for (name, zip, policy, column, stored) in layouts {
        if audit {
            if !matches!(name, "baseline" | "sqlite_full" | "tantivy_full") {
                continue;
            }
        } else if !args.is_empty() && !args.iter().any(|label| label == name) {
            continue;
        }
        storage::guard()?;
        let path = Path::new("scratch/layout.db");
        let dir = Path::new("scratch/index");
        if path.exists() || dir.exists() {
            anyhow::bail!("remove interrupted layout scratch before continuing");
        }
        fs::copy(if zip { zipped } else { raw }, path)?;
        let mut db = storage::stage(path).await?;
        if zip {
            storage::decoder(&mut db).await?;
        }
        search::view(&mut db, zip, policy).await?;
        let mut sidecar = if let Some(stored) = stored {
            let index = Sidecar::build(&mut db, dir, name, stored).await?;
            storage::checkpoint(&mut db).await?;
            search::sized(&mut db, name, path).await?;
            Some(index)
        } else {
            search::fts_build(&mut db, path, name, zip, column).await?;
            None
        };
        let mut reader = storage::open(path, true).await?;
        if zip {
            storage::decoder(&mut reader).await?;
        }
        storage::exec(&mut reader, "PRAGMA trusted_schema=OFF").await?;
        if audit {
            for (i, case) in cases.iter().enumerate() {
                let set = if let Some(index) = &sidecar {
                    index.matching_docs(case)?
                } else {
                    search::matching_docs(&mut reader, case).await?
                };
                if name == "baseline" {
                    match_sets.push(set);
                } else {
                    let before = &match_sets[i];
                    let lost = before.difference(&set).count();
                    let new = set.difference(before).count();
                    println!(
                        "match_set\t{name}\t{}\t{}\t{}\t{}\t{lost}\t{new}",
                        case.label,
                        case.query,
                        before.len(),
                        set.len()
                    );
                }
            }
            if let Some(index) = sidecar {
                index.finish()?;
                fs::remove_dir_all(dir)?;
            }
            reader.close().await?;
            db.close().await?;
            fs::remove_file(path)?;
            continue;
        }
        read_pages(&mut reader, name, zip).await?;
        let results = search_bench(&mut reader, name, &cases, zip, sidecar.as_ref()).await?;
        let comparison = base.as_ref().unwrap_or(&results);
        for ((case, baseline), candidate) in cases.iter().zip(comparison).zip(&results) {
            search::parity(name, case, baseline, candidate);
            if name == "tantivy_full" && base.is_some() {
                pruning(
                    name,
                    case,
                    baseline,
                    candidate,
                    &mut reader,
                    sidecar.as_ref(),
                )
                .await?;
            }
        }
        let extra = if name == "sqlite_cap" {
            full_sqlite.as_ref()
        } else if matches!(name, "tantivy_cap" | "tantivy_no_raw") {
            full_tantivy.as_ref()
        } else {
            None
        };
        if let Some(full) = extra {
            for ((case, reference), candidate) in cases.iter().zip(full).zip(&results) {
                search::parity(&format!("{name}_vs_full"), case, reference, candidate);
                pruning(
                    name,
                    case,
                    reference,
                    candidate,
                    &mut reader,
                    sidecar.as_ref(),
                )
                .await?;
            }
        }
        match name {
            "baseline" => base = Some(results),
            "sqlite_full" => full_sqlite = Some(results),
            "tantivy_full" => full_tantivy = Some(results),
            _ => {}
        }
        reader.close().await?;
        increment(
            &mut db,
            &mut raw_db,
            path,
            name,
            zip,
            &dict,
            sidecar.as_mut(),
        )
        .await?;
        if let Some(sidecar) = sidecar {
            sidecar.finish()?;
            println!(
                "tantivy_after_increment {name} index_B {}",
                storage::bytes(dir)
            );
            fs::remove_dir_all(dir)?;
        }
        db.close().await?;
        fs::remove_file(path)?;
    }
    Ok(())
}
