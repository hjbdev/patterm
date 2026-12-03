use laravel::db;
use laravel::db::sqlx::{self, Connection as _, Row, Sqlite, sqlite::SqliteConnectOptions, sqlite::SqliteConnection};
use std::path::Path;
use std::time::{Duration, Instant};

/// ApplicationLock.ts: open runtime.lock.db, `pragma busy_timeout = 0; begin exclusive`, hold
/// the connection for the process lifetime. Plain SQLx connection (Laravel re-exports sqlx).
pub async fn acquire_lock(dir: &Path) -> anyhow::Result<SqliteConnection> {
    std::fs::create_dir_all(dir)?;
    let options = SqliteConnectOptions::new()
        .filename(dir.join("runtime.lock.db"))
        .create_if_missing(true)
        .busy_timeout(Duration::ZERO)
        // Don't let SQLx touch journal mode etc. on the lock file beyond defaults.
        .foreign_keys(false);
    let mut conn = SqliteConnection::connect_with(&options).await?;
    sqlx::raw_sql("pragma busy_timeout = 0; begin exclusive").execute(&mut conn).await?;
    Ok(conn)
}

pub async fn lockcheck() -> u8 {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch/lockcheck");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lock_path = dir.join("runtime.lock.db");
    let node_hold = format!(
        "const {{DatabaseSync}}=require('node:sqlite');const d=new DatabaseSync({:?});d.exec('pragma busy_timeout = 0; begin exclusive');console.log('held');setTimeout(()=>d.close(),3000)",
        lock_path.display().to_string()
    );
    let node_try = format!(
        "const {{DatabaseSync}}=require('node:sqlite');const d=new DatabaseSync({:?});try{{d.exec('pragma busy_timeout = 0; begin exclusive');console.log('ACQUIRED')}}catch(e){{console.log('BUSY',e.message)}}",
        lock_path.display().to_string()
    );
    let mut ok = true;

    // Rust holds, Node must fail; second Rust attempt must fail too.
    let held = acquire_lock(&dir).await.expect("first acquire");
    let out = std::process::Command::new("node").args(["-e", &node_try]).output().unwrap();
    let node_said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    println!("rust holds -> node: {node_said}");
    ok &= node_said.starts_with("BUSY");
    let again = acquire_lock(&dir).await;
    println!("rust holds -> second rust acquire: {}", if again.is_err() { "busy (ok)" } else { "ACQUIRED (bad)" });
    ok &= again.is_err();
    // Holding survives an idle period (no pool reaper involved).
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(held);
    let after = acquire_lock(&dir).await;
    println!("after drop -> rust acquire: {}", if after.is_ok() { "ok" } else { "busy (bad)" });
    ok &= after.is_ok();
    drop(after);

    // Node holds, Rust must fail.
    let mut child = std::process::Command::new("node").args(["-e", &node_hold]).stdout(std::process::Stdio::piped()).spawn().unwrap();
    {
        use std::io::BufRead;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    }
    let r = acquire_lock(&dir).await;
    println!("node holds -> rust: {}", match &r { Ok(_) => "ACQUIRED (bad)".to_string(), Err(e) => format!("busy (ok): {e}") });
    ok &= r.is_err();
    let _ = child.wait();
    let r = acquire_lock(&dir).await;
    println!("node exited -> rust: {}", if r.is_ok() { "ok" } else { "busy (bad)" });
    ok &= r.is_ok();
    println!("LOCKCHECK {}", if ok { "PASS" } else { "FAIL" });
    if ok { 0 } else { 1 }
}

async fn pragmas(conn: &db::Connection<Sqlite>) -> laravel::Result<String> {
    let mut out = Vec::new();
    for p in ["journal_mode", "synchronous", "foreign_keys", "busy_timeout", "cache_size", "mmap_size", "temp_store", "query_only"] {
        let row = conn.query(sqlx::AssertSqlSafe(format!("pragma {p}"))).select_one().await?.unwrap();
        let v: String = match row.try_get::<i64, _>(0) { Ok(i) => i.to_string(), Err(_) => row.try_get::<String, _>(0)? };
        out.push(format!("{p}={v}"));
    }
    Ok(out.join(" "))
}

pub async fn dbcheck() -> u8 {
    let dir = app::data_dir();
    for f in ["app.db", "app.db-wal", "app.db-shm", "history.db", "history.db-wal", "history.db-shm", "backup.db"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let application = app::configure().create();
    application.boot().await.unwrap();
    let r = application.scope(async || run_dbcheck().await).await;
    match r {
        Ok(true) => { println!("DBCHECK PASS"); 0 }
        Ok(false) => { println!("DBCHECK FAIL"); 1 }
        Err(e) => { println!("DBCHECK ERROR {e:#}"); 1 }
    }
}

async fn run_dbcheck() -> laravel::Result<bool> {
    let mut ok = true;
    let app_w = db::connection_for::<Sqlite>("app")?;
    let app_r = db::connection_for::<Sqlite>("app_read")?;
    let hist_w = db::connection_for::<Sqlite>("history")?;
    let hist_r = db::connection_for::<Sqlite>("history_read")?;

    let version: String = app_w.query("select sqlite_version()").scalar().await?.unwrap();
    println!("sqlite_version={version}");

    // Schema on history: FTS5 (porter unicode61, as Patterm) + rowid side table + trigger.
    hist_w.query(
        "create table conversations (id text primary key, project_id text, title text, updated_at text);
         create table conversation_messages (id text primary key, conversation_id text not null references conversations(id) on delete cascade, seq integer not null, text text not null default '');
         create table history_embedding_queue (conversation_id text primary key, generation integer not null default 0, marked_at text);
         create virtual table conversation_history_fts using fts5(kind, owner_id, conversation_id unindexed, project_id unindexed, title, body, tokenize = 'porter unicode61');
         create trigger history_embedding_message_insert after insert on conversation_messages begin
           insert into history_embedding_queue (conversation_id) values (new.conversation_id)
           on conflict(conversation_id) do update set generation = generation + 1, marked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now');
         end;",
    ).unprepared().await?;
    app_w.query("create table projects (id text primary key, name text not null); insert into projects values ('p1','Patterm');").unprepared().await?;

    // Writes in a Laravel transaction on the single-writer pool.
    let t = Instant::now();
    hist_w.transaction(async |tx| {
        tx.query("insert into conversations values ('c1','p1','Rust rewrite','2026-12-03')").statement().await?;
        for i in 0..2000i64 {
            let body = format!("message {i} about websockets and sqlite pragmas {}", if i % 7 == 0 { "slow consumer" } else { "" });
            tx.query("insert into conversation_messages (id, conversation_id, seq, text) values (?, 'c1', ?, ?)")
                .bind(format!("m{i}")).bind(i).bind(body.clone()).statement().await?;
            tx.query("insert into conversation_history_fts (rowid, kind, owner_id, conversation_id, project_id, title, body) values (?, 'message', ?, 'c1', 'p1', 'Rust rewrite', ?)")
                .bind(i + 1).bind(format!("m{i}")).bind(body).statement().await?;
        }
        Ok::<_, laravel::Error>(())
    }).await?;
    println!("insert 2000 msgs + fts rows in one transaction: {:?}", t.elapsed());

    let generation: i64 = hist_r.query("select generation from history_embedding_queue where conversation_id='c1'").scalar().await?.unwrap();
    println!("trigger fired: generation={generation} (expect 1999)");
    ok &= generation == 1999;

    let rows = hist_r.query("select rowid, bm25(conversation_history_fts) as score, snippet(conversation_history_fts, 5, '[', ']', '...', 8) as s from conversation_history_fts where conversation_history_fts match ? order by score limit 3")
        .bind("\"slow consumer\"").select().await?;
    println!("fts5 match on read pool: {} rows, first snippet: {:?}", rows.len(), rows.first().map(|r| r.get::<String, _>("s")));
    ok &= rows.len() == 3;
    let porter: i64 = hist_r.query("select count(*) from conversation_history_fts where conversation_history_fts match 'pragma'").scalar().await?.unwrap();
    println!("porter stemming 'pragma' matches 'pragmas': {porter}");
    ok &= porter == 2000;

    println!("pragmas app writer : {}", pragmas(&app_w).await?);
    println!("pragmas app reader : {}", pragmas(&app_r).await?);
    println!("pragmas hist reader: {}", pragmas(&hist_r).await?);

    // Read pool must refuse writes.
    let w = app_r.query("insert into projects values ('p2','x')").statement().await;
    println!("write on read pool: {}", match &w { Ok(_) => "ACCEPTED (bad)".into(), Err(e) => format!("refused (ok): {e}") });
    ok &= w.is_err();

    // WAL: readers proceed while the single writer holds an open write transaction.
    let mut tx = app_w.begin().await?;
    tx.query("insert into projects values ('p3','pending')").statement().await?;
    let t = Instant::now();
    let readers = futures_util::future::join_all((0..4).map(|_| { let r = app_r.clone(); async move { r.query("select count(*) from projects").scalar::<i64>().await } })).await;
    println!("4 concurrent reads during open write txn: {:?} in {:?}", readers.iter().map(|r| r.as_ref().ok().copied().flatten()).collect::<Vec<_>>(), t.elapsed());
    ok &= readers.iter().all(|r| matches!(r, Ok(Some(1))));
    // A second writer queues on the 1-connection pool rather than hitting SQLITE_BUSY.
    let w2 = app_w.clone();
    let queued = tokio::spawn(async move { let t = Instant::now(); let r = w2.query("insert into projects values ('p4','queued')").statement().await; (r.is_ok(), t.elapsed()) });
    tokio::time::sleep(Duration::from_millis(300)).await;
    tx.commit().await?;
    let (qok, waited) = queued.await?;
    println!("second write waited for the pool: ok={qok} after {waited:?}");
    ok &= qok && waited >= Duration::from_millis(250);

    // VACUUM INTO (DatabaseBackupService) on the writer, bound parameter like Node.
    let backup = crate_dir().join("scratch/data/backup.db");
    let _ = std::fs::remove_file(&backup);
    app_w.query("vacuum into ?").bind(backup.display().to_string()).statement().await?;
    let mut b = SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&backup).read_only(true)).await?;
    let integrity: String = sqlx::query_scalar("pragma integrity_check").fetch_one(&mut b).await?;
    let n: i64 = sqlx::query_scalar("select count(*) from projects").fetch_one(&mut b).await?;
    println!("vacuum into: integrity={integrity} projects={n}");
    ok &= integrity == "ok" && n == 3;
    Ok(ok)
}

fn crate_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}
