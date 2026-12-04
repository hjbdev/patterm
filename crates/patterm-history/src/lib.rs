//! Patterm's conversation history: `history.db` storage, keyword search and
//! the importer from the TypeScript layout.
//!
//! One [`Writer`] owns every write; searches and reads go through a pool of
//! read-only WAL connections ([`Reader`]). Message payloads are compressed
//! with a trained zstd dictionary, and the FTS5 index reads them back through
//! the `history_text` function that every connection registers.

#[cfg(test)]
mod bindings;
mod codec;
mod families;
mod import;
mod ingest;
mod js;
mod link;
mod media;
mod parity;
mod prose;
mod read;
mod redact;
mod search;
#[cfg(feature = "semantic")]
pub mod semantic;
mod sources;
mod summary;
mod titles;
mod usage;
mod watch;
mod write;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use codec::Dictionaries;

pub use families::{
    Families, FamiliesQuery, FamilyConversation, FamilyHit, FamilyRoot, FamilySearch, ParentLink,
};
pub use import::{ImportReport, Selection, import, import_with_known_values};
pub use ingest::{
    ImportInputs, ImportOutcome, ImportRequest, Progress, ResumeMark, Totals, Trigger,
};
pub use link::{LinkContext, LinkProject, LinkSession, LinkWorktree};
pub use media::{MediaData, MediaItem, MediaList, MediaQuery, ResumedConversation};
pub use parity::{SearchParity, check_search};
pub use prose::label as prose_label;
pub use read::{
    Archive, ArchiveQuery, Conversation, ConversationList, ConversationPage, GetQuery, ImportBatch,
    ImportFile, ImportStatus, ListQuery, Media, Message, MessageText, ProseConversation,
    ProseMessage, ProseQuery, Provider, Reader, SessionState, Tail, TailView,
};
pub use search::{
    ArtifactHit, ArtifactSearch, ConversationHit, ConversationHits, ConversationSearch, MessageHit,
    MessageSearch, MessageSearchResults, SearchMatch,
};
/// A transcript time as JavaScript's `new Date(Date.parse(text)).toISOString()`
/// writes it, or `None` when it does not parse.
pub fn iso_time(text: &str) -> Option<String> {
    js::iso(js::parse_date(text)?)
}

pub use sources::{ParsedMessage, Source, SourceKind, default_sources, transcript_messages};
pub use summary::{
    SummaryCursor, SummaryIdentity, SummaryMask, SummaryPage, SummarySeed, SummarySnapshot,
    SummarySource,
};
pub use titles::SessionTitle;
pub use usage::{RateLimit, RateLimitReading, SkillUses, ThreadRow, UsageGroup, UsageRow};
pub use watch::{HistoryWatcher, SourceWatch, WatchOptions, WatchStatus};
pub use write::{NewConversation, NewMessage, Writer};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Database(sqlx::Error),
    /// A search ran past [`Options::search_timeout`] and was abandoned.
    #[error("history search took too long")]
    SearchTimeout,
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("compressing a payload failed: {0}")]
    Compression(&'static str),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("import check failed: {0}")]
    Verification(String),
    #[cfg(feature = "semantic")]
    #[error(transparent)]
    Embedding(#[from] patterm_llama::Error),
}

impl From<sqlx::Error> for Error {
    /// Only search deadlines interrupt statements.
    fn from(error: sqlx::Error) -> Self {
        let interrupted = error
            .as_database_error()
            .and_then(|error| error.code())
            .is_some_and(|code| code == libsqlite3_sys::SQLITE_INTERRUPT.to_string());
        if interrupted {
            Self::SearchTimeout
        } else {
            Self::Database(error)
        }
    }
}

impl From<patterm_staging::Error> for Error {
    /// The staging crate's refusals are import verification failures; its
    /// SQLite errors keep the interrupt handling above.
    fn from(error: patterm_staging::Error) -> Self {
        match error {
            patterm_staging::Error::Refused(message) => Self::Verification(message),
            patterm_staging::Error::Sqlite(error) => Self::from(error),
        }
    }
}

impl Error {
    /// Contention with another writer, which the caller retries, not a
    /// failure.
    pub fn is_busy(&self) -> bool {
        let Self::Database(error) = self else {
            return false;
        };
        error
            .as_database_error()
            .and_then(|error| error.code())
            .and_then(|code| code.parse::<i32>().ok())
            .is_some_and(|code| {
                matches!(
                    code & 0xff,
                    libsqlite3_sys::SQLITE_BUSY | libsqlite3_sys::SQLITE_LOCKED
                )
            })
    }
}

/// Keyword documents for conversation headers have doc IDs above this;
/// messages' are below it. The schema seeds the headers' sequence with it.
pub(crate) const HEADER_DOCS: i64 = 1 << 52;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone)]
pub struct Options {
    /// Claude replies Patterm recorded as quiet (`harness/claude/quiet-replies`).
    /// Reads and searches hide them when set.
    pub quiet_replies: Option<PathBuf>,
    pub readers: u32,
    /// A keyword search still running after this long is abandoned.
    pub search_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            quiet_replies: None,
            readers: 4,
            search_timeout: Duration::from_secs(60),
        }
    }
}

/// An open history database.
pub struct History {
    writer: Writer,
    reader: Reader,
    redactor: Arc<redact::Redactor>,
    prefixes: Mutex<ingest::Prefixes>,
    /// The redactor revision whose values the stored titles were last masked
    /// with, so an unchanged set doesn't rescan them on every import.
    title_revision: Mutex<Option<u64>>,
    quiet_replies: Option<PathBuf>,
}

impl History {
    /// Opens or creates `history.db` at `path` and brings its schema up to date.
    pub async fn open(path: &Path, options: Options) -> Result<Self> {
        let dictionaries = Arc::new(Dictionaries::default());
        let writer = pool(path, &dictionaries, &options, false, 1).await?;
        sqlx::migrate!().run(&writer).await?;
        // This is the only writer, so a batch still running was cut short.
        sqlx::query("update conversation_import_batches set status = 'interrupted' where status = 'running'")
            .execute(&writer)
            .await?;
        let writer = Writer::new(writer, dictionaries.clone()).await?;
        let reader = pool(path, &dictionaries, &options, true, options.readers.max(1)).await?;
        let redactor = Arc::new(redact::Redactor::default());
        Ok(Self {
            writer,
            reader: Reader::new(
                reader,
                options.quiet_replies.is_some(),
                options.search_timeout,
                redactor.clone(),
            ),
            redactor,
            prefixes: Mutex::default(),
            title_revision: Mutex::default(),
            quiet_replies: options.quiet_replies,
        })
    }

    fn prefixes(&self) -> MutexGuard<'_, ingest::Prefixes> {
        self.prefixes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn writer(&self) -> &Writer {
        &self.writer
    }

    pub fn reader(&self) -> &Reader {
        &self.reader
    }

    /// Retitles conversations from their sessions, masking stored values in
    /// the titles before they are written and indexed.
    pub async fn sync_session_titles(&self, sessions: &[SessionTitle]) -> Result<Vec<String>> {
        self.writer
            .sync_session_titles(sessions, &self.redactor)
            .await
    }

    /// Masks every stored title with these known values. The first import and
    /// every change to the known set run it, so imported and migrated titles
    /// are corrected before the file fast paths can skip them.
    pub async fn redact_titles(&self, values: &[String]) -> Result<u64> {
        self.redactor.use_known_values(values);
        self.redact_titles_if_needed().await
    }

    pub(crate) async fn redact_titles_if_needed(&self) -> Result<u64> {
        let revision = self.redactor.revision();
        let current = *self
            .title_revision
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if current == Some(revision) {
            return Ok(0);
        }
        let changed = self.writer.redact_titles(&self.redactor).await?;
        *self
            .title_revision
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(revision);
        Ok(changed)
    }

    /// Checks that the keyword index holds exactly what the rows project.
    pub async fn check_index(&self) -> Result<()> {
        check_index(&mut *self.writer.pool.acquire().await?).await
    }

    /// Refreshes planner statistics, as the TypeScript service did, then
    /// closes every connection, checkpointing the WAL.
    pub async fn close(&self) {
        if let Err(error) = sqlx::raw_sql("pragma optimize")
            .execute(&self.writer.pool)
            .await
        {
            tracing::warn!(%error, "pragma optimize failed");
        }
        self.reader.pool.close().await;
        self.writer.pool.close().await;
    }
}

/// FTS5's integrity check with rank 1, which compares every token in the
/// index with the view's rows.
pub(crate) async fn check_index(connection: &mut sqlx::SqliteConnection) -> Result<()> {
    sqlx::raw_sql(
        "insert into conversation_history_fts (conversation_history_fts, rank) values ('integrity-check', 1)",
    )
    .execute(connection)
    .await?;
    Ok(())
}

/// A pool whose connections all decode payloads. The writer pool has one
/// connection, which makes it the only writer.
async fn pool(
    path: &Path,
    dictionaries: &Arc<Dictionaries>,
    options: &Options,
    read_only: bool,
    connections: u32,
) -> Result<SqlitePool> {
    let connect = SqliteConnectOptions::new()
        .filename(path)
        .read_only(read_only)
        .create_if_missing(!read_only)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5))
        .pragma("cache_size", "-32000")
        .pragma("temp_store", "MEMORY");
    let dictionaries = dictionaries.clone();
    let quiet_replies = options.quiet_replies.clone();
    let pool = SqlitePoolOptions::new()
        .max_connections(connections)
        .after_connect(move |connection, _| {
            let dictionaries = dictionaries.clone();
            let quiet_replies = quiet_replies.clone();
            Box::pin(async move { codec::register(connection, dictionaries, quiet_replies).await })
        })
        // A search dropped midway leaves its deadline behind.
        .after_release(|connection, _| {
            Box::pin(async move { codec::set_deadline(connection, None).await.map(|()| true) })
        })
        .connect_with(connect)
        .await?;
    Ok(pool)
}
