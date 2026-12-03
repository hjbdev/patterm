use anyhow::{Context, Result, bail, ensure};
use libsqlite3_sys as ffi;
use sqlx::{
    Connection, Row, SqliteConnection,
    sqlite::{SqliteConnectOptions, SqliteRow},
};
use std::{
    ffi::{c_int, c_void},
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

pub const PAYLOAD: &[&str] = &[
    "text",
    "metadata",
    "tool_input_summary",
    "tool_output_summary",
];
pub const BATCH: i64 = 128;
pub const MSG: &str = "conversation_messages";
pub const ROOT: &str = "conversations";
const BUDGET: Duration = Duration::from_secs(2);

pub fn bytes(path: &Path) -> u64 {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => fs::read_dir(path)
            .unwrap()
            .map(|e| bytes(&e.unwrap().path()))
            .sum(),
        Ok(meta) => meta.len(),
        Err(_) => 0,
    }
}

pub fn wal(path: &Path) -> u64 {
    bytes(Path::new(&format!("{}-wal", path.display())))
}

pub fn guard() -> Result<()> {
    let output = Command::new("df").args(["-Pk", "/"]).output()?;
    let df = String::from_utf8(output.stdout)?;
    let free: u64 = df
        .lines()
        .nth(1)
        .context("df row")?
        .split_whitespace()
        .nth(3)
        .context("df free")?
        .parse()?;
    println!(
        "guard free_KiB {free} scratch_B {}",
        bytes(Path::new("scratch"))
    );
    ensure!(free >= 8 * 1024 * 1024, "under 8 GiB free");
    ensure!(
        bytes(Path::new("scratch")) < 5_500_000_000,
        "approaching scratch limit"
    );
    Ok(())
}

pub async fn open(path: &Path, read: bool) -> Result<SqliteConnection> {
    let options = if read {
        format!("file:{}?mode=ro", path.display()).parse::<SqliteConnectOptions>()?
    } else {
        SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
    };
    SqliteConnection::connect_with(&options.busy_timeout(Duration::from_secs(2)))
        .await
        .map_err(Into::into)
}

pub async fn exec(db: &mut SqliteConnection, sql: &str) -> Result<()> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(db)
        .await?;
    Ok(())
}

pub async fn stage(path: &Path) -> Result<SqliteConnection> {
    let mut db = open(path, false).await?;
    exec(
        &mut db,
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=1000;",
    )
    .await?;
    Ok(db)
}

pub async fn checkpoint(db: &mut SqliteConnection) -> Result<()> {
    exec(db, "PRAGMA wal_checkpoint(TRUNCATE)").await
}

pub struct Shape {
    pub ddl: Vec<String>,
    columns: Vec<(String, String)>,
    pub table: &'static str,
}

impl Shape {
    pub async fn read(db: &mut SqliteConnection, table: &'static str) -> Result<Self> {
        let ddl = sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE tbl_name=? AND sql IS NOT NULL AND type IN ('table','index') ORDER BY type DESC")
            .bind(table).fetch_all(&mut *db).await?;
        let columns = sqlx::query_as("SELECT name, type FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(db)
            .await?;
        Ok(Self {
            ddl,
            columns,
            table,
        })
    }

    pub async fn create(&self, db: &mut SqliteConnection, zipped: bool) -> Result<()> {
        for ddl in &self.ddl {
            let mut statement = ddl.clone();
            if zipped && self.table == MSG && ddl.starts_with("CREATE TABLE") {
                for col in PAYLOAD {
                    statement = statement.replace(
                        &format!("\n        {col} text"),
                        &format!("\n        {col} blob"),
                    );
                }
            }
            exec(db, &statement).await?;
        }
        if zipped && self.table == MSG {
            exec(db, "ALTER TABLE conversation_messages ADD COLUMN dict_id INTEGER NOT NULL REFERENCES dictionaries(id) DEFAULT 1").await?;
        }
        Ok(())
    }

    pub fn insert_sql(&self, zipped: bool) -> String {
        let columns = self
            .columns
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let values = vec!["?"; self.columns.len() + 1].join(",");
        let dict = if zipped { ",dict_id" } else { "" };
        let id = if zipped { ",1" } else { "" };
        format!(
            "INSERT INTO {} (rowid,{columns}{dict}) VALUES ({values}{id})",
            self.table
        )
    }

    pub async fn insert(
        &self,
        db: &mut SqliteConnection,
        sql: &str,
        row: &SqliteRow,
        mut zip: Option<&mut zstd::bulk::Compressor<'_>>,
        duplicate: Option<i64>,
    ) -> Result<()> {
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .bind(duplicate.or_else(|| Some(row.get::<i64, _>("rowid"))));
        for (index, (name, ty)) in self.columns.iter().enumerate() {
            let index = index + 1;
            query = match ty.to_ascii_lowercase().as_str() {
                "text" if duplicate.is_some() && name == "id" => {
                    query.bind(format!("bench-{}", duplicate.unwrap()))
                }
                "integer" if duplicate.is_some() && name == "seq" => query.bind(duplicate.unwrap()),
                "text" if duplicate.is_some() && name == "provider_message_id" => {
                    query.bind(None::<String>)
                }
                "text" | "blob" if zip.is_some() && PAYLOAD.contains(&name.as_str()) => {
                    let plain: Option<String> = row.try_get(index)?;
                    let blob = plain
                        .map(|value| zip.as_mut().unwrap().compress(value.as_bytes()))
                        .transpose()?;
                    query.bind(blob)
                }
                "text" => query.bind(row.try_get::<Option<String>, _>(index)?),
                "integer" => query.bind(row.try_get::<Option<i64>, _>(index)?),
                "real" => query.bind(row.try_get::<Option<f64>, _>(index)?),
                "blob" => query.bind(row.try_get::<Option<Vec<u8>>, _>(index)?),
                ty => bail!("unhandled column affinity {ty}"),
            };
        }
        query.execute(db).await?;
        Ok(())
    }
}

fn selected(id: &str, bucket: u64) -> bool {
    id.bytes().fold(0x305b_c384_2223_25a1u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    }) % 20
        == bucket
}

unsafe extern "C" fn interrupt(data: *mut c_void) -> c_int {
    i32::from(unsafe { (*(data as *const Instant)).elapsed() >= BUDGET })
}

pub async fn sample(src: &Path, raw: &Path, bucket: u64) -> Result<()> {
    guard()?;
    let t = Instant::now();
    let mut source = open(src, true).await?;
    let pages = [
        Shape::read(&mut source, ROOT).await?,
        Shape::read(&mut source, MSG).await?,
    ];
    let mut output = stage(raw).await?;
    for shape in &pages {
        shape.create(&mut output, false).await?;
    }
    let mut ids = Vec::new();
    let mut last = i64::MIN;
    let ceiling: i64 = sqlx::query_scalar("SELECT max(rowid) FROM conversations")
        .fetch_one(&mut source)
        .await?;
    let mut longest = Duration::ZERO;
    let mut roots_seen = 0;
    let mut messages = 0;
    while last < ceiling {
        let now = Instant::now();
        let rows = sqlx::query("SELECT rowid, * FROM conversations WHERE rowid > ? AND rowid <= ? ORDER BY rowid LIMIT 256")
            .bind(last).bind(ceiling).fetch_all(&mut source).await?;
        longest = longest.max(now.elapsed());
        if rows.is_empty() {
            break;
        }
        let mut tx = output.begin().await?;
        for row in rows {
            roots_seen += 1;
            last = row.get("rowid");
            let id: String = row.get("id");
            if selected(&id, bucket) {
                pages[0]
                    .insert(&mut tx, &pages[0].insert_sql(false), &row, None, None)
                    .await?;
                ids.push(id);
            }
        }
        tx.commit().await?;
    }
    let sql = pages[1].insert_sql(false);
    for id in &ids {
        let mut seq = -1;
        let ceiling: Option<i64> = sqlx::query_scalar(
            "SELECT max(seq) FROM conversation_messages WHERE conversation_id=?",
        )
        .bind(id)
        .fetch_one(&mut source)
        .await?;
        while let Some(end) = ceiling.filter(|end| seq < *end) {
            let mut budget = Box::new(Instant::now());
            {
                let mut handle = source.lock_handle().await?;
                unsafe {
                    ffi::sqlite3_progress_handler(
                        handle.as_raw_handle().as_ptr(),
                        1000,
                        Some(interrupt),
                        (&mut *budget as *mut Instant).cast(),
                    )
                };
            }
            let rows = sqlx::query("SELECT rowid,* FROM conversation_messages WHERE conversation_id=? AND seq>? AND seq<=? ORDER BY seq LIMIT ?")
                .bind(id).bind(seq).bind(end).bind(BATCH).fetch_all(&mut source).await;
            {
                let mut handle = source.lock_handle().await?;
                unsafe {
                    ffi::sqlite3_progress_handler(
                        handle.as_raw_handle().as_ptr(),
                        0,
                        None,
                        std::ptr::null_mut(),
                    )
                };
            }
            longest = longest.max(budget.elapsed());
            let rows = rows?;
            if rows.is_empty() {
                break;
            }
            let mut tx = output.begin().await?;
            for row in rows {
                seq = row.get("seq");
                pages[1].insert(&mut tx, &sql, &row, None, None).await?;
                messages += 1;
            }
            tx.commit().await?;
        }
    }
    checkpoint(&mut output).await?;
    println!(
        "sample bucket {bucket} roots_seen {roots_seen} conversations {} messages {messages} seconds {:.3} longest_source_page_ms {:.3} raw_B {}",
        ids.len(),
        t.elapsed().as_secs_f64(),
        longest.as_secs_f64() * 1000.,
        bytes(raw)
    );
    Ok(())
}

pub async fn train(raw: &mut SqliteConnection) -> Result<Vec<u8>> {
    let t = Instant::now();
    let rows = sqlx::query("SELECT text,metadata,tool_input_summary,tool_output_summary FROM conversation_messages WHERE rowid % 17 = 3 LIMIT 18000")
        .fetch_all(raw).await?;
    let mut samples = Vec::new();
    for row in rows {
        for index in 0..4 {
            if let Some(text) = row
                .try_get::<Option<String>, _>(index)?
                .filter(|s| !s.is_empty())
            {
                samples.push(text.into_bytes());
            }
        }
    }
    let dict = zstd::dict::from_samples(&samples, 112 * 1024)?;
    println!(
        "dictionary samples {} bytes {} seconds {:.3}",
        samples.len(),
        dict.len(),
        t.elapsed().as_secs_f64()
    );
    Ok(dict)
}

pub async fn zip(raw: &mut SqliteConnection, path: &Path, dict: &[u8]) -> Result<()> {
    guard()?;
    let mut output = stage(path).await?;
    exec(
        &mut output,
        "CREATE TABLE dictionaries(id INTEGER PRIMARY KEY, dict BLOB NOT NULL)",
    )
    .await?;
    sqlx::query("INSERT INTO dictionaries VALUES(1,?)")
        .bind(dict)
        .execute(&mut output)
        .await?;
    let mut compressor = zstd::bulk::Compressor::with_dictionary(3, dict)?;
    let t = Instant::now();
    let mut peak = 0;
    for table in [ROOT, MSG] {
        let shape = Shape::read(raw, table).await?;
        shape.create(&mut output, true).await?;
        let zip = table == MSG;
        let sql = shape.insert_sql(zip);
        let select = format!("SELECT rowid,* FROM {table} WHERE rowid>? ORDER BY rowid LIMIT ?");
        let mut last = i64::MIN;
        loop {
            let rows = sqlx::query(sqlx::AssertSqlSafe(select.clone()))
                .bind(last)
                .bind(BATCH)
                .fetch_all(&mut *raw)
                .await?;
            if rows.is_empty() {
                break;
            }
            let mut tx = output.begin().await?;
            for row in rows {
                last = row.get("rowid");
                shape
                    .insert(
                        &mut tx,
                        &sql,
                        &row,
                        if zip { Some(&mut compressor) } else { None },
                        None,
                    )
                    .await?;
            }
            tx.commit().await?;
            peak = peak.max(wal(path));
        }
    }
    checkpoint(&mut output).await?;
    println!(
        "zip seconds {:.3} main_B {} peak_wal_B {peak}",
        t.elapsed().as_secs_f64(),
        bytes(path)
    );
    Ok(())
}

struct Dict(zstd::bulk::Decompressor<'static>);

unsafe extern "C" fn destroy_dict(data: *mut c_void) {
    drop(unsafe { Box::from_raw(data.cast::<Dict>()) });
}

unsafe extern "C" fn decode(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let result = std::panic::catch_unwind(|| unsafe {
        if argc != 2 {
            return Err("invalid zstd arguments");
        }
        let args = std::slice::from_raw_parts(argv, argc as usize);
        if ffi::sqlite3_value_type(args[0]) == ffi::SQLITE_NULL {
            ffi::sqlite3_result_null(ctx);
            return Ok(());
        }
        if ffi::sqlite3_value_int64(args[1]) != 1 {
            return Err("unknown dictionary id");
        }
        let len = ffi::sqlite3_value_bytes(args[0]);
        let data = ffi::sqlite3_value_blob(args[0]).cast::<u8>();
        if data.is_null() || len <= 0 {
            return Err("invalid zstd blob");
        }
        let compressed = std::slice::from_raw_parts(data, len as usize);
        let size = zstd::zstd_safe::get_frame_content_size(compressed)
            .map_err(|_| "invalid zstd frame")?
            .ok_or("missing zstd frame size")?;
        if size > 256 * 1024 * 1024 {
            return Err("oversized zstd frame");
        }
        let dict = &mut *ffi::sqlite3_user_data(ctx).cast::<Dict>();
        let text = dict
            .0
            .decompress(compressed, size as usize)
            .map_err(|_| "zstd decompression error")?;
        ffi::sqlite3_result_text64(
            ctx,
            text.as_ptr().cast(),
            text.len() as u64,
            ffi::SQLITE_TRANSIENT(),
            ffi::SQLITE_UTF8 as u8,
        );
        Ok(())
    });
    let error = match result {
        Ok(Ok(())) => return,
        Ok(Err(message)) => message,
        Err(_) => "zstd callback panic",
    };
    unsafe { ffi::sqlite3_result_error(ctx, error.as_ptr().cast(), error.len() as c_int) };
}

pub async fn decoder(db: &mut SqliteConnection) -> Result<()> {
    let dict: Vec<u8> = sqlx::query_scalar("SELECT dict FROM dictionaries WHERE id=1")
        .fetch_one(&mut *db)
        .await?;
    let dict = Box::new(Dict(zstd::bulk::Decompressor::with_dictionary(&dict)?));
    let mut handle = db.lock_handle().await?;
    let status = unsafe {
        ffi::sqlite3_create_function_v2(
            handle.as_raw_handle().as_ptr(),
            c"history_unzip".as_ptr(),
            2,
            ffi::SQLITE_UTF8 | ffi::SQLITE_DETERMINISTIC | ffi::SQLITE_INNOCUOUS,
            Box::into_raw(dict).cast(),
            Some(decode),
            None,
            None,
            Some(destroy_dict),
        )
    };
    ensure!(
        status == ffi::SQLITE_OK,
        "sqlite3_create_function_v2 failed {status}"
    );
    Ok(())
}

pub fn unzip(col: &str, zipped: bool) -> String {
    if zipped {
        format!("history_unzip({col}, dict_id)")
    } else {
        col.to_owned()
    }
}
