use rusqlite::{
    Connection, OpenFlags, Statement, ToSql, params, params_from_iter, types::ToSqlOutput,
    types::ValueRef,
};
use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const GIB: u64 = 1 << 30;
const SOURCE_BUDGET: Duration = Duration::from_millis(1500);
const PAGE_BYTES: u64 = 8 << 20;
const PAGE_ROWS: usize = 512;

#[derive(Default)]
struct Count {
    rows: u64,
    bytes: u64,
}

fn size(value: ValueRef<'_>) -> u64 {
    match value {
        ValueRef::Null => 0,
        ValueRef::Integer(_) | ValueRef::Real(_) => 8,
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => bytes.len() as u64,
    }
}

fn check_space() -> Result<()> {
    let output = Command::new("df").args(["-PB1", "/"]).output()?;
    let free: u64 = std::str::from_utf8(&output.stdout)?
        .lines()
        .nth(1)
        .and_then(|line| line.split_whitespace().nth(3))
        .ok_or("could not read df output")?
        .parse()?;
    if free < 8 * GIB {
        return Err("BLOCKED: less than 8 GiB free on /".into());
    }
    Ok(())
}

#[derive(Default)]
struct Disk {
    main: u64,
    wal: u64,
    peak: u64,
    peak_wal: u64,
    longest_read_ms: u128,
}

fn file_bytes(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |metadata| metadata.len())
}

impl Disk {
    fn observe(&mut self, path: &Path) -> Result<()> {
        self.main = file_bytes(path);
        self.wal = file_bytes(&path.with_extension("db-wal"));
        let shm = file_bytes(&path.with_extension("db-shm"));
        self.peak = self.peak.max(self.main + self.wal + shm);
        self.peak_wal = self.peak_wal.max(self.wal);
        if self.peak > 2_500_000_000 {
            return Err("sample exceeded the 2.5 GB operating cap".into());
        }
        Ok(())
    }
}

struct Sample<'a> {
    source: &'a Connection,
    output: &'a mut Connection,
    path: &'a Path,
    disk: Disk,
    stats: BTreeMap<&'static str, Count>,
}

struct BorrowedValue<'a>(ValueRef<'a>);

impl ToSql for BorrowedValue<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(self.0))
    }
}

fn copy_row(row: &rusqlite::Row<'_>, offset: usize, insert: &mut Statement<'_>) -> Result<u64> {
    let values = (offset..row.as_ref().column_count())
        .map(|column| row.get_ref(column))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let bytes = values.iter().copied().map(size).sum();
    insert.execute(params_from_iter(values.into_iter().map(BorrowedValue)))?;
    Ok(bytes)
}

fn source_deadline(source: &Connection, start: Instant) -> rusqlite::Result<()> {
    source.progress_handler(2000, Some(move || start.elapsed() > SOURCE_BUDGET))
}

fn clear_deadline(source: &Connection) -> rusqlite::Result<()> {
    source.progress_handler(0, None::<fn() -> bool>)
}

fn selected(id: &str, bucket: u64) -> bool {
    let hash = id
        .as_bytes()
        .iter()
        .fold(0x305b_c384_2223_25a1u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
        });
    hash % 20 == bucket
}

const ROOT: &str = "conversations";
const VECTORS: &str = "history_embedding_vectors";
const CHILDREN: &[(&str, &str, &str)] = &[
    (
        "conversation_messages",
        "seq",
        "idx_conversation_messages_conversation_seq",
    ),
    (
        "conversation_media",
        "rowid",
        "idx_conversation_media_conversation",
    ),
    (
        "conversation_usage",
        "rowid",
        "idx_conversation_usage_conversation",
    ),
    (
        "conversation_skill_uses",
        "rowid",
        "idx_conversation_skill_uses_conversation",
    ),
    (
        "summary_prose_sources",
        "rowid",
        "sqlite_autoindex_summary_prose_sources_1",
    ),
    (
        "summary_prose",
        "position",
        "sqlite_autoindex_summary_prose_1",
    ),
    (
        "history_embedding_queue",
        "rowid",
        "sqlite_autoindex_history_embedding_queue_1",
    ),
    (
        "history_embedding_passages",
        "rowid",
        "idx_history_embedding_passages_conversation",
    ),
    (
        "history_embedding_state",
        "rowid",
        "sqlite_autoindex_history_embedding_state_1",
    ),
];

fn insert_sql(source: &Connection, table: &str) -> Result<String> {
    let columns = source
        .prepare(&format!("SELECT * FROM {table} LIMIT 0"))?
        .column_count();
    Ok(format!(
        "INSERT INTO {table} VALUES ({})",
        vec!["?"; columns].join(", ")
    ))
}

impl Sample<'_> {
    fn copy_roots(&mut self, bucket: u64) -> Result<Vec<String>> {
        let ceiling: i64 = self.source.query_row(
            "SELECT coalesce(max(rowid), -1) FROM conversations",
            [],
            |row| row.get(0),
        )?;
        let mut last = i64::MIN;
        let mut ids = Vec::new();
        let mut scanned = 0u64;
        let mut max_payload = 0u64;
        let mut read = self.source.prepare(
            "SELECT rowid, * FROM conversations WHERE rowid > ? AND rowid <= ? ORDER BY rowid LIMIT 512"
        )?;
        let sql = insert_sql(self.source, ROOT)?;
        let stats = self.stats.entry(ROOT).or_default();
        while last < ceiling {
            let tx = self.output.transaction()?;
            let mut insert = tx.prepare(&sql)?;
            let start = Instant::now();
            let previous = last;
            let mut page_bytes = 0;
            source_deadline(self.source, start)?;
            {
                let mut rows = read.query(params![last, ceiling])?;
                while let Some(row) = rows.next()? {
                    last = row.get(0)?;
                    let id: String = row.get(1)?;
                    scanned += 1;
                    if selected(&id, bucket) {
                        let bytes = copy_row(row, 1, &mut insert)?;
                        page_bytes += bytes;
                        max_payload = max_payload.max(bytes);
                        stats.rows += 1;
                        stats.bytes += bytes;
                        ids.push(id);
                    }
                    if page_bytes >= PAGE_BYTES || start.elapsed() > SOURCE_BUDGET / 2 {
                        break;
                    }
                }
            }
            clear_deadline(self.source)?;
            self.disk.longest_read_ms = self.disk.longest_read_ms.max(start.elapsed().as_millis());
            drop(insert);
            tx.commit()?;
            self.disk.observe(self.path)?;
            if last == previous {
                break;
            }
        }
        println!(
            "roots_scanned {scanned} sample_count {} max_root_payload_B {max_payload}",
            ids.len()
        );
        Ok(ids)
    }

    fn copy_children(
        &mut self,
        ids: &[String],
        table: &'static str,
        key: &str,
        index: &str,
    ) -> Result<()> {
        check_space()?;
        let mut read = self.source.prepare(&format!(
            "SELECT {key}, * FROM {table} INDEXED BY {index}
             WHERE conversation_id = ? AND {key} > ? ORDER BY {key} LIMIT {PAGE_ROWS}"
        ))?;
        let sql = insert_sql(self.source, table)?;
        let stats = self.stats.entry(table).or_default();
        let mut root = 0;
        let mut cursor = i64::MIN;
        let mut batches = 0;

        while root < ids.len() {
            if batches % 32 == 0 {
                check_space()?;
            }
            batches += 1;
            let tx = self.output.transaction()?;
            let mut insert = tx.prepare(&sql)?;
            let mut written = 0;
            let mut payload = 0;
            let batch_start = Instant::now();
            while root < ids.len()
                && written < PAGE_ROWS
                && payload < PAGE_BYTES
                && batch_start.elapsed() < SOURCE_BUDGET
            {
                let start = Instant::now();
                source_deadline(self.source, start)?;
                let mut completed = true;
                {
                    let mut rows = read.query(params![ids[root], cursor])?;
                    let mut count = 0;
                    while let Some(row) = rows.next()? {
                        cursor = row.get(0)?;
                        payload += copy_row(row, 1, &mut insert)?;
                        written += 1;
                        count += 1;
                        if count == PAGE_ROWS
                            || written >= PAGE_ROWS
                            || payload >= PAGE_BYTES
                            || start.elapsed() > SOURCE_BUDGET / 2
                        {
                            completed = false;
                            break;
                        }
                    }
                }
                clear_deadline(self.source)?;
                self.disk.longest_read_ms =
                    self.disk.longest_read_ms.max(start.elapsed().as_millis());
                if completed {
                    root += 1;
                    cursor = i64::MIN;
                }
            }
            stats.rows += written as u64;
            stats.bytes += payload;
            drop(insert);
            tx.commit()?;
            self.disk.observe(self.path)?;
        }
        Ok(())
    }

    fn copy_vectors(&mut self) -> Result<()> {
        check_space()?;
        // Read distinct keys from the bounded staging sample and fetch the
        // deduplicated vector cache by its composite source primary key.
        let mut statement = self.output.prepare(
            "SELECT DISTINCT model_key, content_hash FROM history_embedding_passages
             ORDER BY model_key, content_hash",
        )?;
        let keys = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        let mut read = self.source.prepare(
            "SELECT * FROM history_embedding_vectors WHERE model_key = ? AND content_hash = ?",
        )?;
        let sql = insert_sql(self.source, VECTORS)?;
        let stats = self.stats.entry(VECTORS).or_default();
        let mut missing = 0;
        for (batch, keys) in keys.chunks(PAGE_ROWS).enumerate() {
            if batch % 32 == 0 {
                check_space()?;
            }
            let tx = self.output.transaction()?;
            let mut insert = tx.prepare(&sql)?;
            for (model, hash) in keys {
                let start = Instant::now();
                source_deadline(self.source, start)?;
                {
                    let mut rows = read.query(params![model, hash])?;
                    if let Some(row) = rows.next()? {
                        stats.bytes += copy_row(row, 0, &mut insert)?;
                        stats.rows += 1;
                    } else {
                        missing += 1;
                    }
                }
                clear_deadline(self.source)?;
                self.disk.longest_read_ms =
                    self.disk.longest_read_ms.max(start.elapsed().as_millis());
            }
            drop(insert);
            tx.commit()?;
            self.disk.observe(self.path)?;
        }
        println!("sample_missing_vector_keys {missing}");
        Ok(())
    }

    fn checkpoint(&self) -> Result<()> {
        let (busy, _, _): (i64, i64, i64) =
            self.output
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
        if busy != 0 {
            return Err("staging checkpoint incomplete".into());
        }
        Ok(())
    }

    fn fts(&mut self, table: &str, projection: &str) -> Result<u64> {
        check_space()?;
        let mut last = i64::MIN;
        let mut built = 0;
        let mut batches = 0;
        loop {
            if batches % 32 == 0 {
                check_space()?;
            }
            batches += 1;
            let ceiling: Option<i64> = self.output.query_row(
                &format!(
                    "SELECT max(rowid) FROM (SELECT rowid FROM {table}
                          WHERE rowid > ? ORDER BY rowid LIMIT {PAGE_ROWS})"
                ),
                [last],
                |row| row.get(0),
            )?;
            let Some(ceiling) = ceiling else { break };
            let tx = self.output.transaction()?;
            let previous_fts_row: i64 = tx.query_row(
                "SELECT coalesce(max(fts_rowid), 0) FROM history_search_rows",
                [],
                |row| row.get(0),
            )?;
            built += tx.execute(
                &format!("INSERT INTO history_search(kind, owner_id, conversation_id, project_id, title, body)
                          {projection} AND c.rowid > ? AND c.rowid <= ? ORDER BY c.rowid"),
                params![last, ceiling],
            )? as u64;
            tx.execute(
                "INSERT INTO history_search_rows(fts_rowid, conversation_id)
                 SELECT rowid, conversation_id FROM history_search WHERE rowid > ?",
                [previous_fts_row],
            )?;
            tx.commit()?;
            self.disk.observe(self.path)?;
            last = ceiling;
        }
        Ok(built)
    }
}

fn import(source_path: &Path, path: &Path, bucket: u64) -> Result<()> {
    check_space()?;
    // The operator supplies a local absolute path without URI metacharacters.
    let source_path = source_path.to_str().ok_or("source path must be UTF-8")?;
    if !source_path.starts_with('/') || source_path.contains(['?', '#', '%']) {
        return Err("source must be an absolute path without URI metacharacters".into());
    }
    let source = Connection::open_with_flags(
        format!("file:{source_path}?mode=ro"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    source.execute_batch(
        "PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-32768;",
    )?;
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    let mut output = Connection::open(path)?;
    output.execute_batch(
        "PRAGMA page_size=4096;
         PRAGMA journal_mode=WAL;
         PRAGMA synchronous=FULL;
         PRAGMA wal_autocheckpoint=2048;
         PRAGMA journal_size_limit=8388608;
         PRAGMA max_page_count=500000;
         PRAGMA foreign_keys=ON;",
    )?;
    let mut tables = HashSet::from([ROOT, VECTORS]);
    tables.extend(CHILDREN.iter().map(|(table, _, _)| *table));
    let mut schema = source.prepare(
        "SELECT tbl_name, sql FROM sqlite_schema WHERE type IN ('table', 'index')
         AND sql IS NOT NULL ORDER BY type DESC, rowid",
    )?;
    let mut rows = schema.query([])?;
    while let Some(row) = rows.next()? {
        let table: String = row.get(0)?;
        let ddl: String = row.get(1)?;
        if tables.contains(table.as_str())
            && !ddl.starts_with("CREATE INDEX idx_conversation_messages_conversation_seq ")
        {
            output.execute_batch(&ddl)?;
        }
    }
    drop(rows);
    drop(schema);
    println!(
        "sqlite {} rows_per_batch {PAGE_ROWS} payload_budget_B {PAGE_BYTES}",
        rusqlite::version()
    );
    let mut sample = Sample {
        source: &source,
        output: &mut output,
        path,
        disk: Disk::default(),
        stats: BTreeMap::new(),
    };
    let data_start = Instant::now();
    let ids = sample.copy_roots(bucket)?;
    for (table, key, index) in CHILDREN {
        let start = Instant::now();
        sample.copy_children(&ids, table, key, index)?;
        println!("table_s {table} {:.3}", start.elapsed().as_secs_f64());
    }
    let vector_start = Instant::now();
    sample.copy_vectors()?;
    println!(
        "table_s {VECTORS} {:.3}",
        vector_start.elapsed().as_secs_f64()
    );
    let data_seconds = data_start.elapsed().as_secs_f64();
    let payload: u64 = sample.stats.values().map(|stats| stats.bytes).sum();
    for (table, stats) in &sample.stats {
        println!("copy {table} {} {}", stats.rows, stats.bytes);
    }
    sample.checkpoint()?;
    sample.disk.observe(path)?;
    println!(
        "data_s {data_seconds:.3} payload_B {payload} staging_base_B {} peak_bytes {} peak_wal_B {} longest_source_page_ms {}",
        sample.disk.main, sample.disk.peak, sample.disk.peak_wal, sample.disk.longest_read_ms
    );

    // Time a paged rebuild of the same searchable fields and tokenizer. The
    // header indexes the JSON spelling; exact TS nested metadata flattening
    // belongs in the production compatibility implementation.
    let fts_start = Instant::now();
    sample.output.execute_batch(
        "CREATE VIRTUAL TABLE history_search USING fts5(
            kind, owner_id, conversation_id UNINDEXED, project_id UNINDEXED, title, body,
            tokenize='porter unicode61'
         );
         CREATE TABLE history_search_rows(fts_rowid INTEGER PRIMARY KEY, conversation_id TEXT NOT NULL);
         CREATE INDEX history_search_rows_conversation ON history_search_rows(conversation_id);"
    )?;
    let headers = sample.fts("conversations", r#"
        SELECT 'conversation', c.id, c.id, c.project_id,
               COALESCE(NULLIF(trim(COALESCE(c.session_title,'') || char(10) || COALESCE(c.title,''),char(10)),''), c.provider || ' conversation'),
               concat_ws(char(10), c.provider, c.provider_conversation_id, c.cwd, c.provider_version, c.status, c.link_reason, c.metadata)
        FROM conversations c WHERE 1
    "#)?;
    let messages = sample.fts("conversation_messages", r#"
        SELECT 'conversation_message', c.id, c.conversation_id, p.project_id,
               p.provider || ' ' || c.role || COALESCE(': ' || NULLIF(COALESCE(p.session_title,p.title),''),''),
               concat_ws(char(10), c.role, c.kind, c.text, c.tool_name, c.tool_status, c.tool_input_summary, c.tool_output_summary)
        FROM conversation_messages c JOIN conversations p ON p.id = c.conversation_id WHERE 1
    "#)?;
    sample.checkpoint()?;
    sample.disk.observe(path)?;
    println!(
        "fts_s {:.3} header_docs {headers} message_docs {messages} staging_final_B {} peak_bytes {} peak_wal_B {}",
        fts_start.elapsed().as_secs_f64(),
        sample.disk.main,
        sample.disk.peak,
        sample.disk.peak_wal
    );
    let verify_start = Instant::now();
    let violation = sample
        .output
        .prepare("PRAGMA foreign_key_check")?
        .exists([])?;
    let searchable: i64 = sample.output.query_row(
        "SELECT count(*) FROM history_search WHERE history_search MATCH 'conversation_message'",
        [],
        |row| row.get(0),
    )?;
    if violation || searchable as u64 != messages {
        return Err("sample FK or FTS count validation failed".into());
    }
    sample.output.execute(
        "INSERT INTO history_search(history_search) VALUES ('integrity-check')",
        [],
    )?;
    println!(
        "foreign_key_check ok fts_integrity_check ok fts_message_match_count {searchable} validation_s {:.3}",
        verify_start.elapsed().as_secs_f64()
    );
    let mut providers = sample
        .output
        .prepare("SELECT provider, count(*) FROM conversations GROUP BY provider")?;
    for provider in providers.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })? {
        let (provider, count) = provider?;
        if matches!(provider.as_str(), "agy" | "claude" | "codex" | "opencode") {
            println!("provider_count {provider} {count}");
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    if !(3..=4).contains(&args.len())
        || !Path::new(&args[2])
            .extension()
            .is_some_and(|ext| ext == "db")
    {
        return Err(
            "usage: m0-5-importer /absolute/path/to/history.db ./new-output.db [bucket 0–19]"
                .into(),
        );
    }
    let bucket = match args.get(3) {
        Some(arg) => arg
            .to_str()
            .ok_or("bucket must be a number")?
            .parse::<u64>()?,
        None => 0,
    };
    if bucket >= 20 {
        return Err("bucket must be in 0–19".into());
    }
    import(Path::new(&args[1]), Path::new(&args[2]), bucket)
}
