//! Rolling summary state (TypeScript `AutoSummaryHistory`): what a thread's
//! history has already covered, the next bounded prose slice, and the guarded
//! writes that move that cursor. History is read in one snapshot; the cursor
//! and recap live in app.db's `auto_summary_memory`.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use laravel::db;
use patterm_harness::auto_summary::{
    SUMMARY_INPUT_BYTES, SUMMARY_SYSTEM_PROMPT, SummaryContext, SummaryCoverage, SummaryMemory,
    SummaryResult, input_envelope,
};
pub use patterm_history::SummaryIdentity;
use patterm_history::{History, SummaryCursor, SummaryMask, SummarySeed, SummarySource};
use patterm_protocol::auto_summaries::AutoSummarySettings;

use crate::database::APP;

/// The largest prose slice sent to a provider, before context overhead.
const PAGE_BYTES: i64 = 8 * 1024;
const OWNER_GOAL_BYTES: usize = 1000;
const SHAPED_FIELD_BYTES: usize = 160;
const PREVIOUS_SUMMARY_BYTES: usize = 600;
const MEMORY_FIELD_BYTES: usize = 500;
const SUMMARY_MEMORY: &str = "{}";

/// Where a thread's coverage stands. `Stale` and `Paused` never produce a
/// batch; the other three are what the runner's context names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Complete,
    Partial,
    CatchingUp,
    Stale,
    Paused,
}

impl Coverage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::CatchingUp => "catching_up",
            Self::Stale => "stale",
            Self::Paused => "paused",
        }
    }

    fn context(self) -> Option<SummaryCoverage> {
        match self {
            Self::Complete => Some(SummaryCoverage::Complete),
            Self::Partial => Some(SummaryCoverage::Partial),
            Self::CatchingUp => Some(SummaryCoverage::CatchingUp),
            Self::Stale | Self::Paused => None,
        }
    }

    pub fn of(source: &SummarySource, state: &SummaryState) -> Self {
        if state.stale {
            Self::Stale
        } else if state.paused {
            Self::Paused
        } else {
            Self::at(source, state.position, state.byte_offset, &state.origin)
        }
    }

    fn at(source: &SummarySource, position: i64, byte_offset: i64, origin: &str) -> Self {
        if position < source.message_count || byte_offset != 0 {
            Self::CatchingUp
        } else if origin == "partial" {
            Self::Partial
        } else {
            Self::Complete
        }
    }
}

#[derive(Clone, Debug, db::FromRow)]
pub struct SummaryState {
    pub project_id: String,
    pub provider: String,
    pub native_id: String,
    pub position: i64,
    pub byte_offset: i64,
    pub prefix_hash: String,
    pub message_hash: String,
    pub recap: String,
    pub origin: String,
    pub stale: bool,
    pub paused: bool,
    pub rebuild_end: Option<i64>,
    pub revision: i64,
    pub updated_at: Option<String>,
}

impl SummaryState {
    pub fn cursor(&self) -> SummaryCursor {
        SummaryCursor {
            position: self.position,
            byte_offset: self.byte_offset,
            prefix_hash: self.prefix_hash.clone(),
            message_hash: self.message_hash.clone(),
        }
    }
}

/// One bounded slice and the exact thread target it belongs to. Identity,
/// state and cursor stay private so a caller cannot persist a mixed batch.
pub struct SummaryBatch {
    thread: SummaryThread,
    prepared_session: String,
    prepared_resume: Option<String>,
    context: SummaryContext,
    text: String,
    cursor: SummaryCursor,
    coverage: Coverage,
}

impl SummaryBatch {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn context(&self) -> &SummaryContext {
        &self.context
    }

    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    pub fn cursor(&self) -> &SummaryCursor {
        &self.cursor
    }
}

/// A source and its app cursor resolved together for one thread. Only a
/// snapshot's `load` constructs it, so batch calls cannot mix identities.
#[derive(Clone)]
pub struct SummaryThread {
    source: SummarySource,
    state: SummaryState,
}

impl SummaryThread {
    pub fn source(&self) -> &SummarySource {
        &self.source
    }

    pub fn state(&self) -> &SummaryState {
        &self.state
    }

    pub fn coverage(&self) -> Coverage {
        Coverage::of(&self.source, &self.state)
    }

    fn project_id(&self) -> &str {
        &self.state.project_id
    }
}

/// The process and session a prepared batch belongs to. The caller resolves
/// these from its own thread query and supplies them with the settings
/// snapshot it captured before the provider call.
#[derive(Clone, Copy, Debug)]
pub struct SummaryTarget<'a> {
    pub process_id: &'a str,
    pub session_id: &'a str,
    pub harness: &'a str,
    pub resume_id: Option<&'a str>,
}

/// One prepared result waiting for ordered admission. Facts name the exact
/// thread and the revision observed at preparation; the result rides in a
/// single-use cell, so queue diagnostics keep only scalars.
#[derive(Clone)]
pub struct SummaryAdmission {
    facts: Box<SummaryAdmissionFacts>,
    result: Arc<Mutex<Option<SummaryResult>>>,
    cancellation: SummaryCancellation,
}

/// Cancellation and the commit claim share one atomic state, so exactly one
/// wins. Before the claim, cancellation stops the write; after it, the result
/// is already committed and later cancellation cannot roll it back.
#[derive(Clone, Default)]
pub struct SummaryCancellation(Arc<AtomicU8>);

const OPEN: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTING: u8 = 2;

impl SummaryCancellation {
    pub fn cancel(&self) {
        let _ = self
            .0
            .compare_exchange(OPEN, CANCELLED, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) == CANCELLED
    }

    /// The linearisation point: false when cancellation won first. A second
    /// claim is also true, so only the first caller here decides.
    fn claim_commit(&self) -> bool {
        match self
            .0
            .compare_exchange(OPEN, COMMITTING, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) | Err(COMMITTING) => true,
            Err(_) => false,
        }
    }
}

#[derive(Clone)]
struct SummaryAdmissionFacts {
    project_id: String,
    process_id: String,
    session_id: String,
    provider: String,
    source: SummarySource,
    harness: String,
    resume_id: Option<String>,
    settings: AutoSummarySettings,
    settings_stamp: Option<String>,
    revision: i64,
    cursor: SummaryCursor,
    origin: String,
}

impl std::fmt::Debug for SummaryAdmission {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SummaryAdmission")
            .field("project_id", &self.facts.project_id)
            .field("process_id", &self.facts.process_id)
            .field("provider", &self.facts.provider)
            .finish_non_exhaustive()
    }
}

/// Equality is for the queue's action shape only; the payload cell is
/// deliberately ignored.
impl PartialEq for SummaryAdmission {
    fn eq(&self, other: &Self) -> bool {
        self.facts.project_id == other.facts.project_id
            && self.facts.process_id == other.facts.process_id
            && self.facts.session_id == other.facts.session_id
            && self.facts.provider == other.facts.provider
            && self.facts.source.native_id == other.facts.source.native_id
            && self.facts.revision == other.facts.revision
    }
}

impl Eq for SummaryAdmission {}

impl SummaryAdmission {
    /// Captures the immutable thread and settings facts with the parsed
    /// result. The caller must not hold an APP writer or history snapshot;
    /// admission re-reads both through the history queue. None when `target`
    /// is not the session the batch was prepared for.
    pub fn from_batch(
        batch: &SummaryBatch,
        target: SummaryTarget<'_>,
        settings: AutoSummarySettings,
        settings_stamp: Option<String>,
        result: SummaryResult,
    ) -> Option<Self> {
        // The target must be the session the batch was prepared for, even if
        // a later relink leaves the same native source. The harness is the
        // history provider it was prepared from.
        if target.session_id != batch.prepared_session
            || target.resume_id != batch.prepared_resume.as_deref()
            || target.harness != batch.thread.source.provider
        {
            return None;
        }
        let state = batch.thread.state();
        let source = batch.thread.source();
        Some(Self {
            facts: Box::new(SummaryAdmissionFacts {
                project_id: state.project_id.clone(),
                process_id: target.process_id.to_owned(),
                session_id: target.session_id.to_owned(),
                provider: source.provider.clone(),
                source: source.clone(),
                harness: target.harness.to_owned(),
                resume_id: target.resume_id.map(str::to_owned),
                settings,
                settings_stamp,
                revision: state.revision,
                cursor: batch.cursor.clone(),
                origin: state.origin.clone(),
            }),
            result: Arc::new(Mutex::new(Some(result))),
            cancellation: SummaryCancellation::default(),
        })
    }

    /// Cancels every clone, including one already waiting in the history
    /// queue. Admission drops the result without a write unless the commit
    /// claim has already won.
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub fn project_id(&self) -> &str {
        &self.facts.project_id
    }

    pub(crate) fn process_id(&self) -> &str {
        &self.facts.process_id
    }

    pub(crate) fn session_id(&self) -> &str {
        &self.facts.session_id
    }

    pub(crate) fn provider(&self) -> &str {
        &self.facts.provider
    }

    pub(crate) fn source(&self) -> &SummarySource {
        &self.facts.source
    }

    pub(crate) fn harness(&self) -> &str {
        &self.facts.harness
    }

    pub(crate) fn resume_id(&self) -> Option<&str> {
        self.facts.resume_id.as_deref()
    }

    pub(crate) fn settings(&self) -> &AutoSummarySettings {
        &self.facts.settings
    }

    pub(crate) fn settings_stamp(&self) -> Option<&str> {
        self.facts.settings_stamp.as_deref()
    }

    pub(crate) fn revision(&self) -> i64 {
        self.facts.revision
    }

    pub(crate) fn cursor(&self) -> &SummaryCursor {
        &self.facts.cursor
    }

    pub(crate) fn origin(&self) -> &str {
        &self.facts.origin
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancellation.cancelled()
    }

    /// Takes the commit decision atomically against cancellation.
    pub(crate) fn claim_commit(&self) -> bool {
        self.cancellation.claim_commit()
    }

    pub(crate) fn take_result(&self) -> Option<SummaryResult> {
        self.result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// The app-side history reader for one open history database.
pub struct AutoSummaryHistory<'a> {
    history: &'a History,
}

impl<'a> AutoSummaryHistory<'a> {
    pub fn new(history: &'a History) -> Self {
        Self { history }
    }

    pub async fn snapshot(&self) -> laravel::Result<SummarySnapshot<'_>> {
        let reader = self.history.reader();
        Ok(SummarySnapshot {
            history: Some(reader.summary_snapshot().await?),
            reader,
        })
    }

    /// Resolves the thread and builds its next bounded slice on one read
    /// transaction. This is the only input-building entry point, so prose
    /// cannot be read from a later snapshot using an earlier thread.
    pub async fn prepare(
        &self,
        identity: &SummaryIdentity<'_>,
        context: SummaryContext,
        mask: &SummaryMask,
    ) -> laravel::Result<Option<SummaryBatch>> {
        let mut snapshot = self.snapshot().await?;
        let Some(thread) = snapshot.load(identity).await? else {
            return Ok(None);
        };
        let Some(mut batch) = snapshot.batch(&thread, context, mask).await? else {
            return Ok(None);
        };
        batch.prepared_session = identity.session_id.to_owned();
        batch.prepared_resume = identity.resume_id.map(str::to_owned);
        Ok(Some(batch))
    }

    /// Final result shape before persistence: clean, clip and mask every
    /// returned field. No text-bearing error or Debug form is produced.
    pub fn shape_result(
        &self,
        result: &mut SummaryResult,
        mask: &SummaryMask,
    ) -> laravel::Result<()> {
        result.summary = mask.shape(&result.summary, 600);
        if result.summary.is_empty() {
            return Err(laravel::Error::msg("Summary result was empty."));
        }
        if let Some(title) = result.title.as_mut() {
            *title = mask.shape(title, 80);
        }
        if result.title.as_deref().is_some_and(str::is_empty) {
            result.title = None;
        }
        if let Some(status) = result.status.as_mut() {
            *status = mask.shape(status, 120);
        }
        if result.status.as_deref().is_some_and(str::is_empty) {
            result.status = None;
        }
        if let Some(memory) = result.memory.as_mut() {
            memory.goal = mask.shape(&memory.goal, 500);
            memory.decisions = mask.shape(&memory.decisions, 500);
            memory.completed = mask.shape(&memory.completed, 500);
            memory.unresolved = mask.shape(&memory.unresolved, 500);
        }
        Ok(())
    }

    /// Resets coverage to the beginning, or resumes a previous rebuild from
    /// its bounded tail, then exposes the rebuild up to the current end.
    pub async fn rebuild(&self, identity: &SummaryIdentity<'_>) -> laravel::Result<()> {
        let source = loop {
            let mut snapshot = self.snapshot().await?;
            let source = snapshot
                .source(identity)
                .await?
                .ok_or_else(history_not_ready)?;
            if snapshot.state(identity, &source).await?.is_some() {
                break source;
            }
        };
        db::connection(APP)?
            .query(
                "update auto_summary_memory set position = 0, byte_offset = 0, prefix_hash = '',
                  message_hash = '', recap = ?, origin = 'beginning', stale = 0, paused = 0,
                  rebuild_end = ?, revision = revision + 1
                 where project_id = ? and provider = ? and native_id = ?",
            )
            .bind(SUMMARY_MEMORY)
            .bind((source.message_count > 0).then_some(source.message_count))
            .bind(identity.project_id)
            .bind(&source.provider)
            .bind(&source.native_id)
            .statement()
            .await?;
        Ok(())
    }

    /// Moves the app-side cursor only when its observed revision is unchanged
    /// and the thread is neither stale nor paused. It does not re-read
    /// history: callers revalidate the source and consumed cursor with
    /// [`SummarySnapshot::revalidate`] after the provider returns, so an
    /// append-only import keeps its paid prefix valid.
    pub async fn save(
        &self,
        batch: &SummaryBatch,
        memory: &SummaryMemory,
        mask: &SummaryMask,
        now: &str,
    ) -> laravel::Result<bool> {
        let cursor = &batch.cursor;
        let thread = &batch.thread;
        let state = thread.state();
        let memory = SummaryMemory {
            goal: mask.shape(&memory.goal, MEMORY_FIELD_BYTES),
            decisions: mask.shape(&memory.decisions, MEMORY_FIELD_BYTES),
            completed: mask.shape(&memory.completed, MEMORY_FIELD_BYTES),
            unresolved: mask.shape(&memory.unresolved, MEMORY_FIELD_BYTES),
        };
        let recap = serde_json::to_string(&memory)
            .map_err(|_| laravel::Error::msg("Summary memory could not be stored."))?;
        Ok(db::connection(APP)?
            .query(
                "update auto_summary_memory set position = ?, byte_offset = ?, prefix_hash = ?,
                  message_hash = ?, recap = ?, revision = revision + 1, updated_at = ?,
                  rebuild_end = case when ? >= rebuild_end and ? = 0 then null else rebuild_end end
                 where project_id = ? and provider = ? and native_id = ? and revision = ?
                  and stale = 0 and paused = 0",
            )
            .bind(cursor.position)
            .bind(cursor.byte_offset)
            .bind(&cursor.prefix_hash)
            .bind(&cursor.message_hash)
            .bind(&recap)
            .bind(now)
            .bind(cursor.position)
            .bind(cursor.byte_offset)
            .bind(thread.project_id())
            .bind(&thread.source.provider)
            .bind(&thread.source.native_id)
            .bind(state.revision)
            .statement()
            .await?
            .rows_affected()
            > 0)
    }

    pub async fn resume(&self, identity: &SummaryIdentity<'_>) -> laravel::Result<()> {
        self.set_paused(identity, false).await
    }

    pub async fn cancel(&self, identity: &SummaryIdentity<'_>) -> laravel::Result<()> {
        self.set_paused(identity, true).await
    }

    async fn set_paused(
        &self,
        identity: &SummaryIdentity<'_>,
        paused: bool,
    ) -> laravel::Result<()> {
        let mut snapshot = self.snapshot().await?;
        let source = snapshot
            .source(identity)
            .await?
            .ok_or_else(history_not_ready)?;
        drop(snapshot);
        db::connection(APP)?
            .query(
                "update auto_summary_memory set paused = ?, revision = revision + 1
                 where project_id = ? and provider = ? and native_id = ?",
            )
            .bind(paused)
            .bind(identity.project_id)
            .bind(&source.provider)
            .bind(&source.native_id)
            .statement()
            .await?;
        Ok(())
    }
}

/// One history transaction. Keeping every read for a batch on it means a
/// source, its hashes and its text cannot disagree.
pub struct SummarySnapshot<'a> {
    // Taken while a fresh history read replaces a superseded snapshot.
    history: Option<patterm_history::SummarySnapshot>,
    reader: &'a patterm_history::Reader,
}

impl SummarySnapshot<'_> {
    fn history(&mut self) -> laravel::Result<&mut patterm_history::SummarySnapshot> {
        self.history.as_mut().ok_or_else(snapshot_released)
    }

    async fn source(
        &mut self,
        identity: &SummaryIdentity<'_>,
    ) -> laravel::Result<Option<SummarySource>> {
        Ok(self.history()?.source(identity).await?)
    }

    /// Resolves the source and APP cursor once for inspection. None when the
    /// identity is ambiguous or this snapshot was superseded; reopen it.
    /// Building prose stays inside `AutoSummaryHistory::prepare` so a thread
    /// cannot be reused against a different snapshot.
    pub async fn load(
        &mut self,
        identity: &SummaryIdentity<'_>,
    ) -> laravel::Result<Option<SummaryThread>> {
        let Some(source) = self.source(identity).await? else {
            return Ok(None);
        };
        let Some(state) = self.state(identity, &source).await? else {
            return Ok(None);
        };
        Ok(Some(SummaryThread { source, state }))
    }

    /// The stored cursor, seeded on first sight and marked stale if the
    /// history under it changed. None when this snapshot was superseded;
    /// reopen one and resolve the source again before using it.
    async fn state(
        &mut self,
        identity: &SummaryIdentity<'_>,
        source: &SummarySource,
    ) -> laravel::Result<Option<SummaryState>> {
        let state = match self.read_state(identity.project_id, source).await? {
            Some(state) => state,
            None => {
                let seed = self.history()?.seed(source).await?;
                self.insert_state(identity.project_id, source, &seed)
                    .await?;
                self.read_state(identity.project_id, source)
                    .await?
                    .ok_or_else(state_missing)?
            }
        };
        if state.stale {
            return Ok(Some(state));
        }
        if self.history()?.valid(source, &state.cursor()).await? {
            return Ok(Some(state));
        }

        // The cursor is newer than this snapshot. Re-check it in fresh history
        // rather than invalidating an append that landed after the source read.
        // Release this reader first so a one-reader pool stays usable.
        drop(self.history.take());
        let mut fresh = self.reader.summary_snapshot().await?;
        let Some(fresh_source) = fresh.source(identity).await? else {
            return Ok(None);
        };
        if fresh_source.provider != source.provider
            || fresh_source.native_id != source.native_id
            || fresh_source.conversation_id != source.conversation_id
        {
            return Ok(None);
        }
        if fresh.valid(&fresh_source, &state.cursor()).await? {
            return Ok(None);
        }

        // The fresh history genuinely invalidates the observed cursor. Mark
        // stale only against that exact app revision; a lost CAS is a writer
        // change this snapshot cannot judge, so the caller retries.
        db::connection(APP)?
            .query(
                "update auto_summary_memory set stale = 1, rebuild_end = null,
                  revision = revision + 1
                 where project_id = ? and provider = ? and native_id = ?
                  and revision = ? and stale = 0",
            )
            .bind(identity.project_id)
            .bind(&source.provider)
            .bind(&source.native_id)
            .bind(state.revision)
            .statement()
            .await?;
        // The stale state, if the CAS won, is visible to the next snapshot.
        Ok(None)
    }

    /// Re-resolves the thread's source and checks the consumed cursor against
    /// that same conversation. An append while the provider ran remains
    /// valid; a changed consumed prefix, a different conversation or a missing
    /// projection returns None. Callers use this after a provider result and
    /// before [`AutoSummaryHistory::save`].
    pub async fn revalidate(
        &mut self,
        identity: &SummaryIdentity<'_>,
        batch: &SummaryBatch,
    ) -> laravel::Result<Option<(SummarySource, Coverage)>> {
        self.revalidate_consumed(
            batch.thread.project_id(),
            identity,
            batch.thread.source(),
            &batch.cursor,
            &batch.thread.state().origin,
        )
        .await
    }

    /// The same check from carried identity, source, cursor and origin, with
    /// no batch prose. Admission uses it after the provider returns.
    pub async fn revalidate_consumed(
        &mut self,
        project_id: &str,
        identity: &SummaryIdentity<'_>,
        source: &SummarySource,
        cursor: &SummaryCursor,
        origin: &str,
    ) -> laravel::Result<Option<(SummarySource, Coverage)>> {
        if identity.project_id != project_id {
            return Ok(None);
        }
        let Some(current) = self.source(identity).await? else {
            return Ok(None);
        };
        if current.provider != source.provider
            || current.native_id != source.native_id
            || current.conversation_id != source.conversation_id
            || !self.history()?.valid(&current, cursor).await?
        {
            return Ok(None);
        }
        Ok(Some((
            current.clone(),
            Coverage::at(&current, cursor.position, cursor.byte_offset, origin),
        )))
    }

    /// The next bounded slice with the runner's context filled in. None when
    /// there is no new prose, the thread is stale or paused, or a stored hash
    /// no longer matches the text it covers.
    async fn batch(
        &mut self,
        thread: &SummaryThread,
        mut context: SummaryContext,
        mask: &SummaryMask,
    ) -> laravel::Result<Option<SummaryBatch>> {
        let source = &thread.source;
        let state = &thread.state;
        if state.stale || state.paused {
            return Ok(None);
        }
        let end = source.message_count.min(
            state
                .rebuild_end
                .filter(|end| *end > 0)
                .unwrap_or(source.message_count),
        );
        let first = self
            .history()?
            .first_user_text(&source.conversation_id, mask)
            .await?;
        if state.updated_at.as_deref().is_some_and(|at| !at.is_empty()) {
            context.previous_summary = None;
        }
        if let Some(Some(text)) = context.thread_name.as_mut() {
            *text = mask.shape(text, SHAPED_FIELD_BYTES);
        }
        if let Some(Some(text)) = context.previous_summary.as_mut() {
            *text = mask.shape(text, PREVIOUS_SUMMARY_BYTES);
        }
        if let Some(Some(text)) = context.previous_title.as_mut() {
            *text = mask.shape(text, SHAPED_FIELD_BYTES);
        }
        if let Some(Some(text)) = context.native_title.as_mut() {
            *text = mask.shape(text, SHAPED_FIELD_BYTES);
        }
        if let Some(references) = context.references.as_mut() {
            for text in references {
                *text = mask.shape(text, SHAPED_FIELD_BYTES);
            }
        }
        if let Some(todos) = context.todos.as_mut() {
            for text in todos {
                *text = mask.shape(text, SHAPED_FIELD_BYTES);
            }
        }
        let mut memory = memory(&state.recap)
            .map_err(|_| laravel::Error::msg("Stored summary memory is invalid."))?;
        memory.goal = mask.shape(&memory.goal, MEMORY_FIELD_BYTES);
        memory.decisions = mask.shape(&memory.decisions, MEMORY_FIELD_BYTES);
        memory.completed = mask.shape(&memory.completed, MEMORY_FIELD_BYTES);
        memory.unresolved = mask.shape(&memory.unresolved, MEMORY_FIELD_BYTES);
        context.memory = Some(memory);
        context.owner_goal =
            Some(mask.shape(first.as_deref().unwrap_or_default(), OWNER_GOAL_BYTES));
        context.coverage = Some(SummaryCoverage::CatchingUp);

        let overhead =
            SUMMARY_SYSTEM_PROMPT.len() as i64 + input_envelope(&context, "")?.len() as i64;
        let budget = PAGE_BYTES.min(SUMMARY_INPUT_BYTES as i64 - overhead - 64);
        if budget < 128 {
            return Err(laravel::Error::msg("Summary context exceeded the limit."));
        }

        let Some(page) = self
            .history()?
            .page(source, &state.cursor(), end, budget, mask)
            .await?
        else {
            return Ok(None);
        };
        let coverage = Coverage::at(
            source,
            page.cursor.position,
            page.cursor.byte_offset,
            &state.origin,
        );
        context.coverage = coverage.context();
        let text = mask.redact(&page.text);
        let escaped = serde_json::to_string(&text)
            .map_err(|_| laravel::Error::msg("Summary text could not be encoded."))?
            .len() as i64
            - 2;
        if escaped > budget {
            return Err(laravel::Error::msg(
                "Summary text exceeded the limit after redaction.",
            ));
        }
        let input = input_envelope(&context, &text)?;
        if input.len() + SUMMARY_SYSTEM_PROMPT.len() > SUMMARY_INPUT_BYTES {
            return Err(laravel::Error::msg(
                "Summary input exceeded the limit after redaction.",
            ));
        }
        Ok(Some(SummaryBatch {
            thread: thread.clone(),
            prepared_session: String::new(),
            prepared_resume: None,
            context,
            text,
            cursor: page.cursor,
            coverage,
        }))
    }

    async fn read_state(
        &self,
        project_id: &str,
        source: &SummarySource,
    ) -> laravel::Result<Option<SummaryState>> {
        db::connection(APP)?
            .query(
                "select * from auto_summary_memory
                 where project_id = ? and provider = ? and native_id = ?",
            )
            .bind(project_id)
            .bind(&source.provider)
            .bind(&source.native_id)
            .select_one_as::<SummaryState>()
            .await
    }

    async fn insert_state(
        &self,
        project_id: &str,
        source: &SummarySource,
        seed: &SummarySeed,
    ) -> laravel::Result<()> {
        db::connection(APP)?
            .query(
                "insert or ignore into auto_summary_memory
                  (project_id, provider, native_id, position, byte_offset, message_hash,
                   prefix_hash, origin)
                 values (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(project_id)
            .bind(&source.provider)
            .bind(&source.native_id)
            .bind(seed.position)
            .bind(seed.byte_offset)
            .bind(&seed.message_hash)
            .bind(&seed.prefix_hash)
            .bind(seed.origin)
            .statement()
            .await?;
        Ok(())
    }
}

fn state_missing() -> laravel::Error {
    laravel::Error::msg("automatic summary state was not stored")
}

fn snapshot_released() -> laravel::Error {
    laravel::Error::msg("summary snapshot was superseded; reopen it")
}

fn history_not_ready() -> laravel::Error {
    laravel::Error::msg("imported conversation history is not ready")
}

fn memory(recap: &str) -> serde_json::Result<SummaryMemory> {
    if recap == SUMMARY_MEMORY {
        return Ok(empty_memory());
    }
    serde_json::from_str(recap)
}

fn empty_memory() -> SummaryMemory {
    SummaryMemory {
        goal: String::new(),
        decisions: String::new(),
        completed: String::new(),
        unresolved: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_linearises_at_the_commit_claim() {
        let token = SummaryCancellation::default();
        assert!(token.claim_commit());
        token.cancel();
        assert!(!token.cancelled());

        let token = SummaryCancellation::default();
        token.cancel();
        assert!(token.cancelled());
        assert!(!token.claim_commit());
    }
}
