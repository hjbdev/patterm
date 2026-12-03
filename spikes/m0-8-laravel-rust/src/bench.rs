//! Representative history.db reads (AgentHistoryReadService / HistoryFtsMatches) on the live
//! database opened `file:...?mode=ro`, each query its own short read transaction.
use laravel::db;
use laravel::db::sqlx::{self, Column as _, Row as _, Sqlite};
use std::time::{Duration, Instant};

#[derive(Clone)]
enum P {
    T(String),
    I(i64),
}

struct Q {
    name: &'static str,
    sql: &'static str,
    params: Vec<P>,
    /// Run the statement this many times per sample (point lookups).
    repeat: Vec<Vec<P>>,
}

const FTS_RANK: &str = "select conversation_history_fts.rowid as rowid, bm25(conversation_history_fts) as score from conversation_history_fts where conversation_history_fts match ? order by score asc limit 30";
const FTS_ROW: &str = "select kind, owner_id, conversation_id, project_id, coalesce(title, '') as title from conversation_history_fts where rowid = cast(? as integer)";
const FTS_SNIPPET: &str = "select snippet(conversation_history_fts, 5, '[', ']', '...', 24) as preview from conversation_history_fts where conversation_history_fts match ? and rowid = cast(? as integer)";
const CONV_LIST: &str = "select conversations.*, (select count(*) from conversation_messages where conversation_id = conversations.id) as message_count from conversations where project_id = ? and exists (select 1 from conversation_messages where conversation_id = conversations.id) order by coalesce(updated_at, imported_at) desc limit 25 offset 0";
const MSG_PAGE: &str = "select * from conversation_messages where conversation_id = ? order by seq asc limit 80 offset ?";

pub async fn bench(path: String) -> u8 {
    unsafe { std::env::set_var("M08_HISTORY", &path) };
    let application = app::configure().create();
    application.boot().await.unwrap();
    match application.scope(async || run(path).await).await {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("bench error: {e:#}");
            1
        }
    }
}

async fn run(path: String) -> laravel::Result<()> {
    let lv = db::connection_for::<Sqlite>("history_read")?;
    let pool = lv.native_pool().await?;
    let rs = rusqlite::Connection::open_with_flags(
        format!("file:{path}?mode=ro"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    rs.busy_timeout(Duration::from_millis(5000))?;
    for (k, v) in app::dbsetup::READER_PRAGMAS {
        rs.pragma_update(None, k, v)?;
    }

    // Parameters (short reads).
    let project: String = lv.query("select project_id from conversations where project_id is not null group by project_id order by count(*) desc limit 1").scalar().await?.unwrap();
    let conv: String = lv
        .query("select id from conversations where project_id = ? order by updated_at desc limit 1")
        .bind(project.clone())
        .scalar()
        .await?
        .unwrap();
    let ranked = lv.query(FTS_RANK).bind("websocket").select().await?;
    let rowids: Vec<i64> = ranked.iter().map(|r| r.get::<i64, _>("rowid")).collect();
    eprintln!("params: project=<{} chars> conversation=<{} chars> websocket hits(top30)={}", project.len(), conv.len(), rowids.len());

    let queries = vec![
        Q { name: "fts rank 'websocket' top30", sql: FTS_RANK, params: vec![P::T("websocket".into())], repeat: vec![] },
        Q { name: "fts rank 'error' top30 (common)", sql: FTS_RANK, params: vec![P::T("error".into())], repeat: vec![] },
        Q { name: "fts row lookup x30", sql: FTS_ROW, params: vec![], repeat: rowids.iter().map(|r| vec![P::I(*r)]).collect() },
        Q { name: "fts snippet x10", sql: FTS_SNIPPET, params: vec![], repeat: rowids.iter().take(10).map(|r| vec![P::T("websocket".into()), P::I(*r)]).collect() },
        Q { name: "conversation list page (25)", sql: CONV_LIST, params: vec![P::T(project.clone())], repeat: vec![] },
        Q { name: "message page (80)", sql: MSG_PAGE, params: vec![P::T(conv.clone()), P::I(0)], repeat: vec![] },
    ];

    println!("| query | rows | laravel db (ms p50 / p95) | native sqlx (ms p50 / p95) | rusqlite (ms p50 / p95) |");
    println!("|---|---|---|---|---|");
    const N: usize = 15;
    for q in &queries {
        let sets: Vec<Vec<P>> = if q.repeat.is_empty() { vec![q.params.clone()] } else { q.repeat.clone() };
        let (mut a, mut b, mut c) = (Vec::new(), Vec::new(), Vec::new());
        let mut rows = 0usize;
        for i in 0..N + 2 {
            // Laravel wrapper
            let t = Instant::now();
            let mut n = 0;
            for ps in &sets {
                let mut qq = lv.query(q.sql);
                for p in ps {
                    qq = match p { P::T(s) => qq.bind(s.clone()), P::I(v) => qq.bind(*v) };
                }
                n += qq.select().await?.len();
            }
            let ta = t.elapsed();
            // Native SQLx
            let t = Instant::now();
            let mut m = 0;
            for ps in &sets {
                let mut qq = sqlx::query(q.sql);
                for p in ps {
                    qq = match p { P::T(s) => qq.bind(s.clone()), P::I(v) => qq.bind(*v) };
                }
                let r = qq.fetch_all(&pool).await?;
                // touch every column like the wrapper's callers would
                for row in &r {
                    for col in row.columns() {
                        let _ = row.try_get_raw(col.ordinal());
                    }
                }
                m += r.len();
            }
            let tb = t.elapsed();
            // rusqlite (sync, on this thread: what a dedicated reader thread would do)
            let t = Instant::now();
            let mut k = 0;
            for ps in &sets {
                let mut st = rs.prepare_cached(q.sql)?;
                let params: Vec<Box<dyn rusqlite::ToSql>> = ps.iter().map(|p| -> Box<dyn rusqlite::ToSql> { match p { P::T(s) => Box::new(s.clone()), P::I(v) => Box::new(*v) } }).collect();
                let cols = st.column_count();
                let mut it = st.query(rusqlite::params_from_iter(params.iter()))?;
                while let Some(row) = it.next()? {
                    let vals: Vec<rusqlite::types::Value> = (0..cols).map(|i| row.get::<_, rusqlite::types::Value>(i).unwrap()).collect();
                    std::hint::black_box(vals);
                    k += 1;
                }
            }
            let tc = t.elapsed();
            assert_eq!(n, m);
            assert_eq!(n, k);
            rows = n;
            if i >= 2 {
                a.push(ta);
                b.push(tb);
                c.push(tc);
            }
        }
        println!("| {} | {} | {} | {} | {} |", q.name, rows, stat(&mut a), stat(&mut b), stat(&mut c));
    }
    Ok(())
}

fn stat(v: &mut [Duration]) -> String {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    format!("{:.2} / {:.2}", ms(v[v.len() / 2]), ms(v[(v.len() * 95 / 100).min(v.len() - 1)]))
}
