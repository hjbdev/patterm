//! Imports native transcripts into history.db, as the TypeScript
//! `AgentHistoryImportService.importWithParser` did: one batch over the
//! sources asked for, skipping files and conversations that have not changed.

use std::collections::{HashMap, VecDeque};

use patterm_protocol::bots::without_finished_turns;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;

use crate::link::{Link, LinkContext, Linker, OPENCODE_BACKING_REASON, RESUME_REASON};
use crate::read::Provider;
use crate::redact::{MESSAGE_TEXT_CAP, TOOL_INPUT_CAP, TOOL_OUTPUT_CAP};
use crate::sources::{
    Adapter, Fingerprint, ParseOptions, ParsedConversation, ParsedMessage, Source, field,
    is_object, stat_digest, stat_fingerprint,
};
use crate::write::MessageWrite;
use crate::{History, NewConversation, NewMessage, Result, js, prose};

/// Watched transcripts can change in the same mtime tick as the last scan,
/// and directory events can coalesce, so JSONL scans look back this far.
const JSONL_LOOKBACK_MS: f64 = 5.0 * 60_000.0;
const READING_RETENTION_MS: f64 = 35.0 * 24.0 * 60.0 * 60_000.0;
const PREFIX_CACHE_LIMIT: usize = 256;
const UNSTABLE_WARNING: &str = "source changed during import; queued retry will re-read";

struct FileRecord<'a> {
    path: &'a str,
    parser_version: &'a str,
    fingerprint: &'a Fingerprint,
    warnings: &'a [String],
    error: Option<&'a str>,
    status: &'a str,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    #[default]
    Manual,
    Startup,
    Watcher,
    SessionExit,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Startup => "startup",
            Self::Watcher => "watcher",
            Self::SessionExit => "session_exit",
        }
    }

    fn automatic(self) -> bool {
        self != Self::Manual
    }
}

/// What to import: every enabled source, one provider's, or one path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ImportRequest {
    pub provider: Option<Provider>,
    pub path: Option<String>,
    pub project_id: Option<String>,
    #[serde(default)]
    pub trigger: Trigger,
}

/// What app.db knows that an import needs, loaded by the server per job.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ImportInputs {
    /// Enabled history sources, with their app.db IDs.
    pub sources: Vec<Source>,
    pub link: LinkContext,
    /// Stored agent secrets, masked wherever they appear.
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub files_seen: u64,
    pub files_imported: u64,
    pub conversations_imported: u64,
    pub messages_imported: u64,
    pub skipped_count: u64,
    pub error_count: u64,
    pub unstable_files: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress<'a> {
    pub batch_id: &'a str,
    pub current_file: Option<&'a str>,
    #[serde(flatten)]
    pub totals: &'a Totals,
}

/// A Patterm session whose native conversation was imported, so the server
/// can record its resume ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeMark {
    pub session_id: String,
    pub resume_id: String,
    #[serde(skip)]
    pub provider: Provider,
    #[serde(skip)]
    pub newly_imported: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOutcome {
    #[serde(rename = "batch_id")]
    pub batch_id: String,
    /// `completed` or `completed_with_errors`.
    pub status: &'static str,
    /// A file changed while it was read; another import will catch up.
    pub retry_suggested: bool,
    pub resume_marks: Vec<ResumeMark>,
    pub conversations_retired: u64,
    #[serde(flatten)]
    pub totals: Totals,
}

/// The raw hash of a conversation's stored message prefix, so an appended
/// turn need not decode and redact every earlier message again.
#[derive(Debug, Clone)]
struct Prefix {
    count: usize,
    last_row: Option<String>,
    revision: u64,
    hash: String,
}

#[derive(Debug, Default)]
pub(crate) struct Prefixes {
    entries: HashMap<String, Prefix>,
    order: VecDeque<String>,
}

impl Prefixes {
    fn get(&self, id: &str) -> Option<&Prefix> {
        self.entries.get(id)
    }

    fn remember(&mut self, id: &str, prefix: Prefix) {
        self.forget(id);
        self.entries.insert(id.to_owned(), prefix);
        self.order.push_back(id.to_owned());
        while self.order.len() > PREFIX_CACHE_LIMIT {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    fn forget(&mut self, id: &str) {
        if self.entries.remove(id).is_some() {
            self.order.retain(|entry| entry != id);
        }
    }
}

/// Streamed into the hash, so a long transcript is never serialised whole.
fn raw_hash(messages: &[ParsedMessage]) -> String {
    let mut hasher = Sha256::new();
    let _ = serde_json::to_writer(&mut hasher, messages);
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone, FromRow)]
struct FileState {
    id: String,
    source_id: Option<String>,
    size_bytes: Option<i64>,
    mtime_ms: Option<i64>,
    content_hash: Option<String>,
    parser_version: Option<String>,
    status: String,
    metadata: String,
}

impl FileState {
    fn completed(&self) -> bool {
        completed(&self.status)
    }

    /// The fingerprint metadata recorded with the file.
    fn fingerprint(&self) -> Option<Value> {
        let parsed = js::parse_json(&self.metadata).ok()?;
        let fingerprint = field(&parsed, "fingerprint");
        is_object(fingerprint).then(|| fingerprint.clone())
    }
}

fn completed(status: &str) -> bool {
    matches!(status, "imported" | "imported_with_warnings" | "skipped")
}

struct Plan {
    incremental: bool,
    source_id: Option<String>,
    kind: &'static str,
    since_ms: Option<f64>,
    force: Vec<String>,
}

struct FilePlan {
    path: String,
    /// False for an OpenCode database read in full despite the watermark.
    incremental: bool,
}

#[derive(Debug, Clone, PartialEq, FromRow)]
struct StoredMessage {
    provider_message_id: Option<String>,
    parent_provider_message_id: Option<String>,
    turn_id: Option<String>,
    seq: i64,
    role: String,
    kind: String,
    text: String,
    tool_name: Option<String>,
    tool_status: Option<String>,
    tool_input_summary: Option<String>,
    tool_output_summary: Option<String>,
    token_count: Option<i64>,
    provider_created_at: Option<String>,
    metadata: String,
}

impl From<&NewMessage> for StoredMessage {
    fn from(row: &NewMessage) -> Self {
        Self {
            provider_message_id: row.provider_message_id.clone(),
            parent_provider_message_id: row.parent_provider_message_id.clone(),
            turn_id: row.turn_id.clone(),
            seq: row.seq,
            role: row.role.clone(),
            kind: row.kind.clone(),
            text: row.text.clone(),
            tool_name: row.tool_name.clone(),
            tool_status: row.tool_status.clone(),
            tool_input_summary: row.tool_input_summary.clone(),
            tool_output_summary: row.tool_output_summary.clone(),
            token_count: row.token_count,
            provider_created_at: row.provider_created_at.clone(),
            metadata: row.metadata.clone(),
        }
    }
}

#[derive(Debug, FromRow)]
struct ConversationState {
    id: String,
    project_id: Option<String>,
    session_id: Option<String>,
    process_id: Option<String>,
    worktree_id: Option<String>,
    title: Option<String>,
    cwd: Option<String>,
    provider_version: Option<String>,
    updated_at: Option<String>,
    ended_at: Option<String>,
    status: String,
    link_confidence: Option<f64>,
    link_reason: Option<String>,
    metadata: String,
    message_count: i64,
    max_seq: Option<i64>,
}

type ProgressFn<'a> = dyn FnMut(&Progress<'_>) + Send + Sync + 'a;

/// The sources an import reads: one path, or the enabled sources.
fn candidates(request: &ImportRequest, sources: &[Source]) -> Vec<Source> {
    if let (Some(path), Some(provider)) = (&request.path, request.provider) {
        // A source saved under this path keeps its row's ID.
        let id = sources
            .iter()
            .find(|source| source.provider == provider && source.path == *path)
            .and_then(|source| source.id.clone());
        return vec![Source::for_path(provider, path, id)];
    }
    sources
        .iter()
        .filter(|source| {
            source.exists()
                && request
                    .provider
                    .is_none_or(|provider| source.provider == provider)
        })
        .cloned()
        .collect()
}

impl History {
    /// Imports the sources a request names. The batch row records the
    /// outcome even when the import fails.
    pub async fn ingest(
        &self,
        request: &ImportRequest,
        inputs: &ImportInputs,
        progress: &mut ProgressFn<'_>,
    ) -> Result<ImportOutcome> {
        self.redactor.use_known_values(&inputs.secrets);
        self.redact_titles_if_needed().await?;
        let batch_id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "insert into conversation_import_batches (id, trigger, provider, project_id, started_at, status) values (?, ?, ?, ?, ?, 'running')",
        )
        .bind(&batch_id)
        .bind(request.trigger.as_str())
        .bind(request.provider.map(Provider::as_str))
        .bind(&request.project_id)
        .bind(js::now_iso())
        .execute(&self.writer.pool)
        .await?;
        let mut run = Run {
            history: self,
            linker: Linker::new(&inputs.link),
            batch_id,
            // Only an explicit file import assigns its conversations to the
            // requested project; a source scan links by resume ID and path.
            scope: request.path.as_ref().and(request.project_id.clone()),
            totals: Totals::default(),
            resume_marks: Vec::new(),
            progress,
        };
        run.report(None);
        let result = run
            .sources(&candidates(request, &inputs.sources), request.trigger)
            .await;
        let status = match &result {
            Err(_) => "failed",
            Ok(_) if run.totals.error_count > 0 => "completed_with_errors",
            Ok(_) => "completed",
        };
        let totals = &run.totals;
        let finished = sqlx::query(
            "update conversation_import_batches set finished_at = ?, status = ?, files_seen = ?, files_imported = ?,
              conversations_imported = ?, messages_imported = ?, skipped_count = ?, error_count = ? where id = ?",
        )
        .bind(js::now_iso())
        .bind(status)
        .bind(totals.files_seen as i64)
        .bind(totals.files_imported as i64)
        .bind(totals.conversations_imported as i64)
        .bind(totals.messages_imported as i64)
        .bind(totals.skipped_count as i64)
        .bind(totals.error_count as i64)
        .bind(&run.batch_id)
        .execute(&self.writer.pool)
        .await;
        let published = self.publish_missing_prose().await;
        run.report(None);
        let retired = result?;
        finished?;
        published?;
        Ok(ImportOutcome {
            status: if run.totals.error_count > 0 {
                "completed_with_errors"
            } else {
                "completed"
            },
            retry_suggested: run.totals.unstable_files > 0,
            conversations_retired: retired,
            batch_id: run.batch_id,
            resume_marks: run.resume_marks,
            totals: run.totals,
        })
    }

    async fn publish_missing_prose(&self) -> Result<()> {
        for id in prose::missing(&self.writer).await? {
            prose::publish(&self.writer, &self.redactor, &id).await?;
        }
        Ok(())
    }
}

struct Run<'a, 'p> {
    history: &'a History,
    linker: Linker<'a>,
    batch_id: String,
    scope: Option<String>,
    totals: Totals,
    resume_marks: Vec<ResumeMark>,
    progress: &'p mut ProgressFn<'p>,
}

impl Run<'_, '_> {
    fn report(&mut self, file: Option<&str>) {
        (self.progress)(&Progress {
            batch_id: &self.batch_id,
            current_file: file,
            totals: &self.totals,
        });
    }

    fn pool(&self) -> &sqlx::SqlitePool {
        &self.history.writer.pool
    }

    async fn sources(&mut self, sources: &[Source], trigger: Trigger) -> Result<u64> {
        for source in sources {
            if !source.exists() {
                self.totals.skipped_count += 1;
                self.report(Some(&source.path));
                continue;
            }
            self.source(source, trigger).await?;
        }
        self.retire_backing_transcripts().await
    }

    async fn source(&mut self, source: &Source, trigger: Trigger) -> Result<()> {
        let adapter = Adapter::new(source.provider, self.history.quiet_replies.clone());
        let plan = self.plan(source, adapter.parser_version(), trigger).await?;
        let files = self.file_plans(source, &adapter, &plan).await?;
        let mut unstable = false;
        let mut unrecorded_error = false;
        let mut watermark: Option<f64> = None;
        for file in files {
            self.totals.files_seen += 1;
            self.report(Some(&file.path));
            match self.file(source, &adapter, &file, &mut watermark).await {
                Ok(changed) => unstable |= changed,
                Err(error) => {
                    self.totals.error_count += 1;
                    // Without an error row nothing would retry the file.
                    if self
                        .record_error(source, &adapter, &file.path, &error.to_string())
                        .await
                        .is_err()
                    {
                        unrecorded_error = true;
                    }
                    self.report(Some(&file.path));
                }
            }
        }
        // Failed files with an error row stay forced until they import, so
        // they need not hold the watermark back.
        if !unstable && !unrecorded_error {
            self.advance(source, &plan, adapter.parser_version(), watermark)
                .await?;
        }
        Ok(())
    }

    /// Imports one file. Returns whether it changed while it was read.
    async fn file(
        &mut self,
        source: &Source,
        adapter: &Adapter,
        file: &FilePlan,
        watermark: &mut Option<f64>,
    ) -> Result<bool> {
        let path = file.path.as_str();
        let previous = self.file_state(source.provider, path).await?;
        if let Some(quick) = self.quick_unchanged(source, adapter, path, previous.as_ref()) {
            max_watermark(watermark, from_fingerprint(source.provider, &quick));
            self.totals.skipped_count += 1;
            self.report(Some(path));
            return Ok(false);
        }
        let before = adapter.fingerprint(path).await?;
        max_watermark(watermark, from_fingerprint(source.provider, &before));
        if is_unchanged(previous.as_ref(), adapter.parser_version(), &before) {
            self.upsert_file(
                source,
                FileRecord {
                    path,
                    parser_version: adapter.parser_version(),
                    fingerprint: &before,
                    warnings: &[],
                    error: None,
                    status: "skipped",
                },
            )
            .await?;
            self.totals.skipped_count += 1;
            self.report(Some(path));
            return Ok(false);
        }
        let recovering = previous.as_ref().is_some_and(|row| !row.completed());
        let mut options = None;
        if file.incremental {
            let stored = previous.as_ref().and_then(FileState::fingerprint);
            options = adapter
                .changed_conversations(stored.as_ref(), &before.metadata)
                .map(|ids| ParseOptions {
                    provider_conversation_ids: Some(ids),
                    ..ParseOptions::default()
                });
        }
        if options.is_none() {
            options = self.upgrade_options(adapter, previous.as_ref()).await?;
        }
        let mut parsed = adapter.parse(path, &options.unwrap_or_default()).await?;
        let parser_changed = previous
            .as_ref()
            .and_then(|row| row.parser_version.as_deref())
            != Some(parsed.parser_version);
        let file_id = self
            .upsert_file(
                source,
                FileRecord {
                    path,
                    parser_version: parsed.parser_version,
                    fingerprint: &before,
                    warnings: &parsed.warnings,
                    error: None,
                    status: "importing",
                },
            )
            .await?;
        let mut imported = false;
        let mut count = 0u64;
        let mut repeated = Vec::new();
        while let Some(conversation) = parsed.next().await? {
            let conversation = with_unique_message_ids(conversation, &mut repeated);
            count += 1;
            if source.provider == Provider::Opencode {
                max_watermark(
                    watermark,
                    conversation.updated_at.as_deref().and_then(js::parse_date),
                );
            }
            self.report(Some(path));
            if self.is_deleted(&conversation).await? {
                self.totals.skipped_count += 1;
                continue;
            }
            let backing = match conversation.provider {
                Provider::Claude => {
                    self.backing_project(&conversation.provider_conversation_id)
                        .await?
                }
                _ => None,
            };
            let link = self
                .linker
                .link(&conversation, self.scope.as_deref(), backing);
            let conversation = without_backing_transcript(conversation, &link);
            if !parser_changed
                && !recovering
                && self.is_conversation_unchanged(&conversation, &link).await?
            {
                // Usage can grow without a new message, such as a late token count.
                self.sync_usage(&conversation).await?;
                self.sync_media(&conversation).await?;
                self.totals.skipped_count += 1;
                continue;
            }
            let messages = self
                .upsert_conversation(&conversation, &file_id, &link)
                .await?;
            self.sync_usage(&conversation).await?;
            self.sync_media(&conversation).await?;
            self.totals.conversations_imported += 1;
            self.totals.messages_imported += messages;
            imported = true;
        }
        let after = adapter.fingerprint(path).await?;
        let changed = before.digest != after.digest;
        if changed {
            self.totals.unstable_files += 1;
        }
        let mut warnings = std::mem::take(&mut parsed.warnings);
        warnings.extend(repeated);
        if changed {
            warnings.push(UNSTABLE_WARNING.to_owned());
        }
        self.finalize_file(source.provider, path, &warnings, count > 0)
            .await?;
        if imported {
            self.totals.files_imported += 1;
        }
        if count == 0 {
            self.totals.skipped_count += 1;
        }
        self.report(Some(path));
        Ok(changed)
    }

    async fn plan(&self, source: &Source, parser_version: &str, trigger: Trigger) -> Result<Plan> {
        let kind = watermark_kind(source.provider);
        let full = |source_id: Option<String>| Plan {
            incremental: false,
            source_id,
            kind,
            since_ms: None,
            force: Vec::new(),
        };
        let Some(source_id) = source.id.clone() else {
            return Ok(full(None));
        };
        if !trigger.automatic() {
            return Ok(full(Some(source_id)));
        }
        let mismatched: i64 = sqlx::query_scalar(
            "select count(*) from conversation_import_files where source_id = ? and parser_version != ? and status != 'retired'",
        )
        .bind(&source_id)
        .bind(parser_version)
        .fetch_one(self.pool())
        .await?;
        if mismatched > 0 {
            return Ok(full(Some(source_id)));
        }
        let watermark: Option<(String, Option<i64>)> = sqlx::query_as(
            "select parser_version, value_ms from conversation_import_watermarks where source_id = ? and watermark_kind = ?",
        )
        .bind(&source_id)
        .bind(kind)
        .fetch_optional(self.pool())
        .await?;
        let Some((_, Some(value))) = watermark.filter(|(version, _)| version == parser_version)
        else {
            return Ok(full(Some(source_id)));
        };
        let lookback = if source.provider == Provider::Opencode {
            0.0
        } else {
            JSONL_LOOKBACK_MS
        };
        // Retired rows stay forced: a file a scan could not see, such as one
        // in an unreadable directory, is read again when it reappears.
        let force = sqlx::query_scalar(
            "select path from conversation_import_files where source_id = ?
              and (status = 'retired' or (parser_version = ? and status not in ('imported', 'imported_with_warnings', 'skipped')))",
        )
        .bind(&source_id)
        .bind(parser_version)
        .fetch_all(self.pool())
        .await?;
        Ok(Plan {
            incremental: true,
            since_ms: Some((value as f64 - lookback).max(0.0)),
            source_id: Some(source_id),
            kind,
            force,
        })
    }

    async fn advance(
        &self,
        source: &Source,
        plan: &Plan,
        parser_version: &str,
        value: Option<f64>,
    ) -> Result<()> {
        let (Some(source_id), Some(value)) =
            (&plan.source_id, value.filter(|value| value.is_finite()))
        else {
            return Ok(());
        };
        let now = js::now_iso();
        let mode = if plan.incremental {
            "incremental"
        } else {
            "full"
        };
        sqlx::query(
            "insert into conversation_import_watermarks (id, source_id, provider, source_path, parser_version, watermark_kind, value_ms, metadata, last_batch_id, created_at, updated_at)
            values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            on conflict(source_id, watermark_kind) do update set provider = excluded.provider, source_path = excluded.source_path, parser_version = excluded.parser_version,
              value_ms = max(coalesce(conversation_import_watermarks.value_ms, 0), excluded.value_ms), metadata = excluded.metadata,
              last_batch_id = excluded.last_batch_id, updated_at = excluded.updated_at",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(source_id)
        .bind(source.provider.as_str())
        .bind(&source.path)
        .bind(parser_version)
        .bind(plan.kind)
        .bind(js::round(value) as i64)
        .bind(js::stringify(&json!({ "mode": mode })))
        .bind(&self.batch_id)
        .bind(&now)
        .bind(&now)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn file_plans(
        &self,
        source: &Source,
        adapter: &Adapter,
        plan: &Plan,
    ) -> Result<Vec<FilePlan>> {
        if let (true, Some(since)) = (plan.incremental, plan.since_ms) {
            if source.provider == Provider::Opencode {
                return Ok(adapter
                    .discover_files(&source.path)
                    .into_iter()
                    .map(|path| FilePlan {
                        incremental: !plan.force.contains(&path),
                        path,
                    })
                    .collect());
            }
            if let Some(files) =
                adapter.discover_files_since(&source.path, since as i64, &plan.force)
            {
                return Ok(files
                    .into_iter()
                    .map(|path| FilePlan {
                        path,
                        incremental: false,
                    })
                    .collect());
            }
        }
        let discovered = adapter.discover_files(&source.path);
        self.retire_undiscovered(source, &discovered).await?;
        Ok(discovered
            .into_iter()
            .map(|path| FilePlan {
                path,
                incremental: false,
            })
            .collect())
    }

    /// A full scan that no longer finds a file, such as a deleted transcript
    /// or a Claude subagent file now read with its parent, retires its row.
    /// Otherwise its old parser version would make every later scan full.
    async fn retire_undiscovered(&self, source: &Source, discovered: &[String]) -> Result<()> {
        let root = source.path.trim_end_matches(std::path::MAIN_SEPARATOR);
        let inside =
            |path: &str| path != source.path && patterm_platform::path::text_contains(root, path);
        let rows: Vec<(String, String)> =
            sqlx::query_as("select id, path from conversation_import_files where provider = ? and status != 'retired'")
                .bind(source.provider.as_str())
                .fetch_all(self.pool())
                .await?;
        let retired: Vec<&String> = rows
            .iter()
            .filter(|(_, path)| inside(path) && !discovered.contains(path))
            .map(|(id, _)| id)
            .collect();
        if retired.is_empty() {
            return Ok(());
        }
        let mut tx = self.history.writer.begin().await?;
        for id in retired {
            sqlx::query("update conversation_import_files set status = 'retired' where id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn file_state(&self, provider: Provider, path: &str) -> Result<Option<FileState>> {
        Ok(sqlx::query_as(
            "select id, source_id, size_bytes, mtime_ms, content_hash, parser_version, status, metadata
            from conversation_import_files where provider = ? and path = ?",
        )
        .bind(provider.as_str())
        .bind(path)
        .fetch_optional(self.pool())
        .await?)
    }

    /// The stat-only fingerprint of a file that can be skipped unread. A row
    /// from another source falls through so the full path adopts it.
    fn quick_unchanged(
        &self,
        source: &Source,
        adapter: &Adapter,
        path: &str,
        row: Option<&FileState>,
    ) -> Option<Fingerprint> {
        let row = row.filter(|row| {
            row.completed() && row.parser_version.as_deref() == Some(adapter.parser_version())
        })?;
        if row.source_id != source.id {
            return None;
        }
        let stored = row.fingerprint().unwrap_or(Value::Null);
        let expected = match field(&stored, "physicalDigest") {
            Value::Null => stat_digest(field(&stored, "files")),
            Value::String(digest) => Some(digest.clone()),
            _ => None,
        }?;
        let quick = adapter.quick_fingerprint(path);
        (expected == quick.digest).then_some(quick)
    }

    /// A new parser re-reads everything already imported from the file,
    /// including conversations it would now skip, so none keeps the old
    /// parse. A failed or interrupted import already recorded the new
    /// version, so it re-reads them too.
    async fn upgrade_options(
        &self,
        adapter: &Adapter,
        row: Option<&FileState>,
    ) -> Result<Option<ParseOptions>> {
        let Some(row) = row else { return Ok(None) };
        if row.parser_version.as_deref() == Some(adapter.parser_version()) && row.completed() {
            return Ok(None);
        }
        let ids: Vec<String> = sqlx::query_scalar(
            "select provider_conversation_id from conversations where source_file_id = ? and provider_conversation_id is not null",
        )
        .bind(&row.id)
        .fetch_all(self.pool())
        .await?;
        Ok((!ids.is_empty()).then(|| ParseOptions {
            imported_provider_conversation_ids: Some(ids),
            ..ParseOptions::default()
        }))
    }

    async fn upsert_file(&self, source: &Source, file: FileRecord<'_>) -> Result<String> {
        Ok(sqlx::query_scalar(
            "insert into conversation_import_files (id, source_id, batch_id, provider, path, source_kind, size_bytes, mtime_ms, content_hash, parser_version, status, warning, error, last_imported_at, metadata)
            values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            on conflict(provider, path) do update set source_id = excluded.source_id, batch_id = excluded.batch_id, source_kind = excluded.source_kind,
              size_bytes = excluded.size_bytes, mtime_ms = excluded.mtime_ms, content_hash = excluded.content_hash, parser_version = excluded.parser_version,
              status = excluded.status, warning = excluded.warning, error = excluded.error, last_imported_at = excluded.last_imported_at, metadata = excluded.metadata
            returning id",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&source.id)
        .bind(&self.batch_id)
        .bind(source.provider.as_str())
        .bind(file.path)
        .bind(source.kind.as_str())
        .bind(file.fingerprint.size_bytes)
        .bind(file.fingerprint.mtime_ms)
        .bind(&file.fingerprint.digest)
        .bind(file.parser_version)
        .bind(file.status)
        .bind(joined(file.warnings))
        .bind(file.error)
        .bind(js::now_iso())
        .bind(js::stringify(&json!({ "fingerprint": file.fingerprint.metadata })))
        .fetch_one(self.pool())
        .await?)
    }

    async fn finalize_file(
        &self,
        provider: Provider,
        path: &str,
        warnings: &[String],
        imported: bool,
    ) -> Result<()> {
        let status = match (imported, warnings.is_empty()) {
            (false, _) => "skipped",
            (true, true) => "imported",
            (true, false) => "imported_with_warnings",
        };
        sqlx::query(
            "update conversation_import_files set status = ?, warning = ?, error = null, last_imported_at = ? where provider = ? and path = ?",
        )
        .bind(status)
        .bind(joined(warnings))
        .bind(js::now_iso())
        .bind(provider.as_str())
        .bind(path)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn record_error(
        &self,
        source: &Source,
        adapter: &Adapter,
        path: &str,
        error: &str,
    ) -> Result<()> {
        // Stat only when the full fingerprint fails: an unreadable file still
        // needs an error row to be retried.
        let fingerprint = match adapter.fingerprint(path).await {
            Ok(fingerprint) => fingerprint,
            Err(_) if std::path::Path::new(path).exists() => stat_fingerprint(&[path.to_owned()]),
            Err(_) => Fingerprint::missing(path),
        };
        self.upsert_file(
            source,
            FileRecord {
                path,
                parser_version: adapter.parser_version(),
                fingerprint: &fingerprint,
                warnings: &[],
                error: Some(error),
                status: "error",
            },
        )
        .await?;
        Ok(())
    }

    async fn is_deleted(&self, conversation: &ParsedConversation) -> Result<bool> {
        let found: Option<String> =
            sqlx::query_scalar("select id from conversation_deletions where provider = ? and provider_conversation_id = ?")
                .bind(conversation.provider.as_str())
                .bind(&conversation.provider_conversation_id)
                .fetch_optional(self.pool())
                .await?;
        Ok(found.is_some())
    }

    /// The project of the OpenCode conversation whose usage names this Claude
    /// session, when one does.
    async fn backing_project(&self, claude_session_id: &str) -> Result<Option<Option<String>>> {
        Ok(sqlx::query_scalar(
            "select conversations.project_id from conversation_usage join conversations on conversations.id = conversation_usage.conversation_id
            where conversation_usage.claude_session_id = ? and conversation_usage.provider = 'opencode' limit 1",
        )
        .bind(claude_session_id)
        .fetch_optional(self.pool())
        .await?)
    }

    fn message_row(&self, message: &ParsedMessage, now: &str) -> NewMessage {
        let redactor = &self.history.redactor;
        // A bot's prompt is kept as its sender wrote it.
        let typed = (message.role == "user" && message.kind == "message")
            .then(|| without_finished_turns(&message.text))
            .flatten();
        let text = redactor.redact_native(
            Some(typed.as_deref().unwrap_or(&message.text)),
            MESSAGE_TEXT_CAP,
        );
        let input = redactor.redact_native(message.tool_input_summary.as_deref(), TOOL_INPUT_CAP);
        let output =
            redactor.redact_native(message.tool_output_summary.as_deref(), TOOL_OUTPUT_CAP);
        NewMessage {
            id: uuid::Uuid::new_v4().to_string(),
            provider_message_id: message.provider_message_id.clone(),
            parent_provider_message_id: message.parent_provider_message_id.clone(),
            turn_id: message.turn_id.clone(),
            seq: message.seq,
            role: message.role.to_owned(),
            kind: message.kind.to_owned(),
            redaction_count: text.count + input.count + output.count,
            text: text.text,
            tool_name: message.tool_name.clone(),
            tool_status: message.tool_status.clone(),
            tool_input_summary: Some(input.text).filter(|text| !text.is_empty()),
            tool_output_summary: Some(output.text).filter(|text| !text.is_empty()),
            token_count: message.token_count,
            provider_created_at: message.provider_created_at.clone(),
            metadata: js::stringify(&redactor.mask_known(&message.metadata)),
            created_at: now.to_owned(),
        }
    }

    async fn stored_messages(
        &self,
        conversation_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<StoredMessage>> {
        Ok(sqlx::query_as(
            "select provider_message_id, parent_provider_message_id, turn_id, seq, role, kind, history_text(text, dict_id) as text,
              tool_name, tool_status, history_text(tool_input_summary, dict_id) as tool_input_summary,
              history_text(tool_output_summary, dict_id) as tool_output_summary, token_count, provider_created_at,
              history_text(metadata, dict_id) as metadata
            from conversation_messages where conversation_id = ? order by seq limit ?",
        )
        .bind(conversation_id)
        .bind(limit.map_or(-1, |limit| limit as i64))
        .fetch_all(self.pool())
        .await?)
    }

    /// True when the stored messages are what these would store.
    async fn stored_match(
        &self,
        conversation_id: &str,
        messages: &[ParsedMessage],
        limit: Option<usize>,
    ) -> Result<bool> {
        let stored = self.stored_messages(conversation_id, limit).await?;
        Ok(stored.len() == messages.len()
            && stored.iter().zip(messages).all(|(stored, message)| {
                *stored == StoredMessage::from(&self.message_row(message, ""))
            }))
    }

    async fn last_stored_id(&self, conversation_id: &str) -> Result<Option<String>> {
        Ok(sqlx::query_scalar("select id from conversation_messages where conversation_id = ? order by seq desc limit 1")
            .bind(conversation_id)
            .fetch_optional(self.pool())
            .await?)
    }

    async fn prefix_matches(
        &self,
        conversation_id: &str,
        messages: &[ParsedMessage],
        count: usize,
    ) -> Result<bool> {
        let Some(cached) = self.history.prefixes().get(conversation_id).cloned() else {
            return Ok(false);
        };
        if cached.count != count
            || cached.revision != self.history.redactor.revision()
            || messages.len() < count
        {
            return Ok(false);
        }
        if self.last_stored_id(conversation_id).await? != cached.last_row {
            return Ok(false);
        }
        Ok(raw_hash(&messages[..count]) == cached.hash)
    }

    fn remember_prefix(
        &self,
        conversation_id: &str,
        messages: &[ParsedMessage],
        last_row: Option<String>,
    ) {
        let prefix = Prefix {
            count: messages.len(),
            last_row,
            revision: self.history.redactor.revision(),
            hash: raw_hash(messages),
        };
        self.history.prefixes().remember(conversation_id, prefix);
    }

    async fn is_conversation_unchanged(
        &self,
        conversation: &ParsedConversation,
        link: &Link,
    ) -> Result<bool> {
        let row: Option<ConversationState> = sqlx::query_as(
            "select id, project_id, session_id, process_id, worktree_id, title, cwd, provider_version, updated_at, ended_at, status,
              link_confidence, link_reason, metadata,
              (select count(*) from conversation_messages where conversation_id = conversations.id) as message_count,
              (select max(seq) from conversation_messages where conversation_id = conversations.id) as max_seq
            from conversations where provider = ? and provider_conversation_id = ?",
        )
        .bind(conversation.provider.as_str())
        .bind(&conversation.provider_conversation_id)
        .fetch_optional(self.pool())
        .await?;
        let Some(row) = row else { return Ok(false) };
        let title = self.history.redactor.stored_title(
            conversation.title.as_deref(),
            conversation.title_truncated,
            usize::from(conversation.title_truncated.is_some()),
        );
        let count = conversation.messages.len() as i64;
        let same = row.project_id == link.project_id
            && row.session_id == link.session_id
            && row.process_id == link.process_id
            && row.worktree_id == link.worktree_id
            && row.title == title
            && row.cwd == conversation.cwd
            && row.provider_version == conversation.provider_version
            && row.updated_at == conversation.updated_at
            && row.ended_at == conversation.ended_at
            && row.status == conversation.status
            && row.link_confidence == Some(link.confidence)
            && row.link_reason.as_deref() == Some(link.reason)
            && row.metadata == js::stringify(&conversation.metadata)
            && row.message_count == count
            && row.max_seq == Some(count - 1);
        if !same {
            return Ok(false);
        }
        let messages = &conversation.messages;
        if self
            .prefix_matches(&row.id, messages, messages.len())
            .await?
        {
            return Ok(true);
        }
        let unchanged = self.stored_match(&row.id, messages, None).await?;
        if unchanged {
            let last = self.last_stored_id(&row.id).await?;
            self.remember_prefix(&row.id, messages, last);
        }
        Ok(unchanged)
    }

    /// Writes the conversation and its messages, appending when the stored
    /// messages are a prefix of the parsed ones. Returns how many messages
    /// were written.
    async fn upsert_conversation(
        &mut self,
        conversation: &ParsedConversation,
        file_id: &str,
        link: &Link,
    ) -> Result<u64> {
        let existing: Option<String> = sqlx::query_scalar(
            "select id from conversations where provider = ? and provider_conversation_id = ?",
        )
        .bind(conversation.provider.as_str())
        .bind(&conversation.provider_conversation_id)
        .fetch_optional(self.pool())
        .await?;
        let id = existing
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let newly_imported = existing.is_none();
        let now = js::now_iso();
        let messages = &conversation.messages;
        let appended_from = match existing {
            Some(_) => self.append_point(&id, messages).await?,
            None => None,
        };
        let rows: Vec<NewMessage> = messages[appended_from.unwrap_or(0)..]
            .iter()
            .map(|message| self.message_row(message, &now))
            .collect();
        let write = if appended_from.is_some() {
            MessageWrite::Append(&rows)
        } else {
            MessageWrite::Replace(&rows)
        };
        let title = self.history.redactor.stored_title(
            conversation.title.as_deref(),
            conversation.title_truncated,
            usize::from(conversation.title_truncated.is_some()),
        );
        let row = NewConversation {
            id: id.clone(),
            provider: conversation.provider.as_str().to_owned(),
            provider_conversation_id: Some(conversation.provider_conversation_id.clone()),
            project_id: link.project_id.clone(),
            session_id: link.session_id.clone(),
            process_id: link.process_id.clone(),
            worktree_id: link.worktree_id.clone(),
            source_file_id: Some(file_id.to_owned()),
            title,
            cwd: conversation.cwd.clone(),
            provider_version: conversation.provider_version.clone(),
            started_at: conversation.started_at.clone(),
            updated_at: conversation.updated_at.clone(),
            ended_at: conversation.ended_at.clone(),
            status: conversation.status.to_owned(),
            link_confidence: Some(link.confidence),
            link_reason: Some(link.reason.to_owned()),
            metadata: js::stringify(&conversation.metadata),
            created_at: now.clone(),
            imported_at: now,
        };
        self.history.writer.save_conversation(&row, write).await?;
        self.history.writer.train_first_dictionary().await?;
        let last_row = match rows.last() {
            Some(last) => Some(last.id.clone()),
            None if appended_from.is_some() => self.last_stored_id(&id).await?,
            None => None,
        };
        self.remember_prefix(&id, messages, last_row);
        prose::publish(&self.history.writer, &self.history.redactor, &id).await?;
        if let Some(session_id) = &link.session_id {
            let mark = ResumeMark {
                session_id: session_id.clone(),
                resume_id: conversation.provider_conversation_id.clone(),
                provider: conversation.provider,
                newly_imported,
            };
            if !self.resume_marks.iter().any(|previous| {
                previous.session_id == mark.session_id && previous.resume_id == mark.resume_id
            }) {
                self.resume_marks.push(mark);
            }
        }
        Ok(rows.len() as u64)
    }

    /// Where new messages start when the stored ones are a prefix of the
    /// parsed ones and there are more of them.
    async fn append_point(&self, id: &str, messages: &[ParsedMessage]) -> Result<Option<usize>> {
        let (count, max_seq): (i64, Option<i64>) = sqlx::query_as(
            "select count(*), max(seq) from conversation_messages where conversation_id = ?",
        )
        .bind(id)
        .fetch_one(self.pool())
        .await?;
        let stored = count as usize;
        if count == 0 || max_seq != Some(count - 1) || messages.len() <= stored {
            return Ok(None);
        }
        let prefix = &messages[..stored];
        if self.prefix_matches(id, messages, stored).await?
            || self.stored_match(id, prefix, Some(stored)).await?
        {
            return Ok(Some(stored));
        }
        Ok(None)
    }

    /// Replaces the conversation's usage and skill rows when they differ,
    /// and keeps the newest observation of each quota window and its recent
    /// changes.
    async fn sync_usage(&self, conversation: &ParsedConversation) -> Result<()> {
        let Some(id) = self.conversation_id(conversation).await? else {
            return Ok(());
        };
        type UsageRow = (
            Option<String>,
            Option<String>,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            Option<f64>,
            bool,
            Option<String>,
        );
        let stored: Vec<UsageRow> = sqlx::query_as(
            "select model, occurred_at, input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens, output_tokens,
              reasoning_tokens, cost_usd, subagent, claude_session_id from conversation_usage where conversation_id = ? order by id",
        )
        .bind(&id)
        .fetch_all(self.pool())
        .await?;
        // Every stored field counts: a reclassified cache write or corrected
        // model changes cost without changing the totals.
        let parsed: Vec<UsageRow> = conversation
            .usage
            .iter()
            .map(|u| {
                (
                    u.model.clone(),
                    u.occurred_at.clone(),
                    u.input_tokens,
                    u.cache_read_tokens,
                    u.cache_write_tokens,
                    u.cache_write_1h_tokens,
                    u.output_tokens,
                    u.reasoning_tokens,
                    u.cost_usd,
                    u.subagent,
                    u.claude_session_id.clone(),
                )
            })
            .collect();
        let stored_skills: Vec<(String, String, Option<String>, bool)> = sqlx::query_as(
            "select skill, invoked_by, occurred_at, subagent from conversation_skill_uses where conversation_id = ? order by id",
        )
        .bind(&id)
        .fetch_all(self.pool())
        .await?;
        let skills: Vec<(String, String, Option<String>, bool)> = conversation
            .skills
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.invoked_by.to_owned(),
                    s.occurred_at.clone(),
                    s.subagent,
                )
            })
            .collect();
        let provider = conversation.provider.as_str();
        let mut tx = self.history.writer.begin().await?;
        if stored != parsed {
            sqlx::query("delete from conversation_usage where conversation_id = ?")
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            for u in &parsed {
                sqlx::query(
                    "insert into conversation_usage (conversation_id, provider, model, occurred_at, input_tokens, cache_read_tokens, cache_write_tokens,
                      cache_write_1h_tokens, output_tokens, reasoning_tokens, cost_usd, subagent, claude_session_id)
                    values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(provider)
                .bind(&u.0)
                .bind(&u.1)
                .bind(u.2)
                .bind(u.3)
                .bind(u.4)
                .bind(u.5)
                .bind(u.6)
                .bind(u.7)
                .bind(u.8)
                .bind(u.9)
                .bind(&u.10)
                .execute(&mut *tx)
                .await?;
            }
        }
        if stored_skills != skills {
            sqlx::query("delete from conversation_skill_uses where conversation_id = ?")
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            for (skill, invoked_by, occurred_at, subagent) in &skills {
                sqlx::query(
                    "insert into conversation_skill_uses (conversation_id, provider, skill, invoked_by, occurred_at, subagent) values (?, ?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(provider)
                .bind(skill)
                .bind(invoked_by)
                .bind(occurred_at)
                .bind(subagent)
                .execute(&mut *tx)
                .await?;
            }
        }
        for limit in &conversation.rate_limits {
            sqlx::query(
                "insert into provider_rate_limits (provider, limit_key, label, used_percent, window_minutes, resets_at, observed_at)
                values (?, ?, ?, ?, ?, ?, ?)
                on conflict(provider, limit_key) do update set label = excluded.label, used_percent = excluded.used_percent,
                  window_minutes = excluded.window_minutes, resets_at = excluded.resets_at, observed_at = excluded.observed_at
                where excluded.observed_at > provider_rate_limits.observed_at",
            )
            .bind(provider)
            .bind(&limit.key)
            .bind(&limit.label)
            .bind(limit.used_percent)
            .bind(limit.window_minutes)
            .bind(&limit.resets_at)
            .bind(&limit.observed_at)
            .execute(&mut *tx)
            .await?;
        }
        if !conversation.rate_limit_readings.is_empty() {
            let cutoff = js::iso(js::now_ms() - READING_RETENTION_MS).unwrap_or_default();
            for reading in conversation
                .rate_limit_readings
                .iter()
                .filter(|reading| reading.observed_at >= cutoff)
            {
                // Only a change from the reading before it adds to the window's history.
                sqlx::query(
                    "insert or ignore into provider_rate_limit_readings (provider, label, used_percent, observed_at)
                    select ?1, ?2, ?3, ?4 where (select used_percent from provider_rate_limit_readings
                      where provider = ?1 and label = ?2 and observed_at <= ?4 order by observed_at desc limit 1) is not ?3",
                )
                .bind(provider)
                .bind(&reading.label)
                .bind(reading.used_percent)
                .bind(&reading.observed_at)
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query("delete from provider_rate_limit_readings where observed_at < ?")
                .bind(&cutoff)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Replaces the conversation's image index when it differs.
    async fn sync_media(&self, conversation: &ParsedConversation) -> Result<()> {
        let Some(id) = self.conversation_id(conversation).await? else {
            return Ok(());
        };
        type MediaRow = (
            Option<i64>,
            String,
            String,
            String,
            i64,
            Option<String>,
            Option<String>,
            String,
            String,
        );
        let parsed: Vec<MediaRow> = conversation
            .media
            .iter()
            .map(|m| {
                (
                    m.message_seq,
                    m.kind.to_owned(),
                    m.mime.clone(),
                    m.sha256.clone(),
                    m.size_bytes,
                    m.name.clone(),
                    m.occurred_at.clone(),
                    conversation.source_path.clone(),
                    js::stringify(&m.locator),
                )
            })
            .collect();
        let stored: Vec<MediaRow> = sqlx::query_as(
            "select message_seq, kind, mime, sha256, size_bytes, name, occurred_at, source_path, locator from conversation_media where conversation_id = ? order by id",
        )
        .bind(&id)
        .fetch_all(self.pool())
        .await?;
        if stored == parsed {
            return Ok(());
        }
        let mut tx = self.history.writer.begin().await?;
        sqlx::query("delete from conversation_media where conversation_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        for m in &parsed {
            sqlx::query(
                "insert into conversation_media (conversation_id, message_seq, kind, mime, sha256, size_bytes, name, occurred_at, source_path, locator)
                values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(m.0)
            .bind(&m.1)
            .bind(&m.2)
            .bind(&m.3)
            .bind(m.4)
            .bind(&m.5)
            .bind(&m.6)
            .bind(&m.7)
            .bind(&m.8)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn conversation_id(&self, conversation: &ParsedConversation) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "select id from conversations where provider = ? and provider_conversation_id = ?",
        )
        .bind(conversation.provider.as_str())
        .bind(&conversation.provider_conversation_id)
        .fetch_optional(self.pool())
        .await?)
    }

    /// A Claude transcript imported before the OpenCode session that names
    /// it keeps its usage but loses its messages, media and session link, so
    /// it is no longer listed or linked to an unrelated agent in the same
    /// directory. A resume mark from its earlier link goes too, or the app
    /// would give that agent the transcript's ID. Returns how many it cleared.
    async fn retire_backing_transcripts(&mut self) -> Result<u64> {
        let claimed: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "select claude.id, claude.provider_conversation_id, (select conversations.project_id from conversation_usage
                join conversations on conversations.id = conversation_usage.conversation_id
                where conversation_usage.claude_session_id = claude.provider_conversation_id and conversation_usage.provider = 'opencode' limit 1)
            from conversations claude
            where claude.provider = 'claude' and claude.link_reason not in (?, ?)
              and exists (select 1 from conversation_usage where conversation_usage.claude_session_id = claude.provider_conversation_id
                and conversation_usage.provider = 'opencode')",
        )
        .bind(OPENCODE_BACKING_REASON)
        .bind(RESUME_REASON)
        .fetch_all(self.pool())
        .await?;
        for (id, _, project_id) in &claimed {
            self.history
                .writer
                .clear_backing_transcript(id, project_id.as_deref(), OPENCODE_BACKING_REASON)
                .await?;
            self.history.prefixes().forget(id);
            prose::publish(&self.history.writer, &self.history.redactor, id).await?;
        }
        self.resume_marks.retain(|mark| {
            !claimed
                .iter()
                .any(|(_, resume, _)| *resume == mark.resume_id)
        });
        Ok(claimed.len() as u64)
    }
}

fn joined(warnings: &[String]) -> Option<String> {
    (!warnings.is_empty()).then(|| warnings.join("\n"))
}

fn is_unchanged(row: Option<&FileState>, parser_version: &str, fingerprint: &Fingerprint) -> bool {
    let Some(row) =
        row.filter(|row| row.completed() && row.parser_version.as_deref() == Some(parser_version))
    else {
        return false;
    };
    match &row.content_hash {
        Some(hash) if !hash.is_empty() => *hash == fingerprint.digest,
        _ => row.size_bytes == fingerprint.size_bytes && row.mtime_ms == fingerprint.mtime_ms,
    }
}

fn watermark_kind(provider: Provider) -> &'static str {
    match provider {
        Provider::Opencode => "opencode_session_updated_ms",
        _ => "jsonl_mtime_ms",
    }
}

fn from_fingerprint(provider: Provider, fingerprint: &Fingerprint) -> Option<f64> {
    match provider {
        Provider::Opencode => field(&fingerprint.metadata, "historyMaxUpdated").as_f64(),
        _ => fingerprint.mtime_ms.map(|ms| ms as f64),
    }
}

fn max_watermark(current: &mut Option<f64>, next: Option<f64>) {
    if let Some(next) = next.filter(|next| next.is_finite())
        && current.is_none_or(|current| next > current)
    {
        *current = Some(next);
    }
}

/// Kept for its usage only: no messages or media to list, search or show.
fn without_backing_transcript(
    mut conversation: ParsedConversation,
    link: &Link,
) -> ParsedConversation {
    if link.reason == OPENCODE_BACKING_REASON {
        conversation.messages.clear();
        conversation.media.clear();
    }
    conversation
}

/// A repeated provider message ID would fail the unique index and roll back
/// the conversation, so the first copy is kept and a warning recorded.
fn with_unique_message_ids(
    mut conversation: ParsedConversation,
    warnings: &mut Vec<String>,
) -> ParsedConversation {
    let before = conversation.messages.len();
    let mut seen = std::collections::HashSet::new();
    conversation.messages.retain(|message| {
        message
            .provider_message_id
            .as_ref()
            .is_none_or(|id| seen.insert(id.clone()))
    });
    let dropped = before - conversation.messages.len();
    if dropped == 0 {
        return conversation;
    }
    let noun = if dropped == 1 { "message" } else { "messages" };
    warnings.push(format!(
        "skipped {dropped} repeated {} {noun}",
        conversation.provider.as_str()
    ));
    for (seq, message) in conversation.messages.iter_mut().enumerate() {
        message.seq = seq as i64;
    }
    conversation
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "contract fixtures must succeed")]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_bots_prompt_is_stored_as_its_sender_wrote_it() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::open(&dir.path().join("history.db"), crate::Options::default())
            .await
            .unwrap();
        let prompt = "What's new?\n\n[Patterm finished turns since your last turn.]\n- Demo / Worker: Finished its turn\n[End of finished turns]";
        let transcript = dir.path().join("rollout.jsonl");
        let write = |replies: &[&str]| {
            let message = |role: &str, text: &str| {
                json!({ "type": "response_item", "payload": {
                    "type": "message", "role": role,
                    "content": [{ "type": "input_text", "text": text }] } })
            };
            let mut rows = vec![
                json!({ "type": "session_meta", "payload": { "id": "native", "cwd": "/repo" } }),
                message("user", prompt),
            ];
            rows.extend(replies.iter().map(|reply| message("assistant", reply)));
            let lines: Vec<String> = rows.iter().map(ToString::to_string).collect();
            std::fs::write(&transcript, lines.join("\n") + "\n").unwrap();
        };
        let path = transcript.to_string_lossy().into_owned();
        let import = async || {
            let request = ImportRequest {
                provider: Some(Provider::Codex),
                path: Some(path.clone()),
                ..ImportRequest::default()
            };
            let inputs = ImportInputs {
                sources: vec![Source::for_path(Provider::Codex, &path, None)],
                ..ImportInputs::default()
            };
            history
                .ingest(&request, &inputs, &mut |_| {})
                .await
                .unwrap()
        };
        let ids = async || -> Vec<String> {
            sqlx::query_scalar("select id from conversation_messages order by seq")
                .fetch_all(&history.writer.pool)
                .await
                .unwrap()
        };
        write(&["Nothing."]);
        import().await;
        let first = ids().await;
        // A grown transcript still matches the prompt already stored, so it
        // is added to rather than replaced.
        *history.prefixes() = Prefixes::default();
        write(&["Nothing.", "Done."]);
        import().await;
        assert_eq!(ids().await[..2], first);
        let stored: Vec<String> = sqlx::query_scalar(
            "select history_text(text, dict_id) from conversation_messages order by seq",
        )
        .fetch_all(&history.writer.pool)
        .await
        .unwrap();
        assert_eq!(stored, ["What's new?", "Nothing.", "Done."]);
    }
}
