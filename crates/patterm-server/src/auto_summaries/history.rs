//! Rolling summary state (TypeScript `AutoSummaryHistory`): what a thread's
//! history has already covered, the next bounded prose slice, and the guarded
//! writes that move that cursor. History is read in one snapshot; the cursor
//! and recap live in app.db's `auto_summary_memory`.

use laravel::db;
use patterm_harness::auto_summary::{
    SUMMARY_INPUT_BYTES, SUMMARY_SYSTEM_PROMPT, SummaryContext, SummaryCoverage, SummaryMemory,
};
pub use patterm_history::SummaryIdentity;
use patterm_history::{History, SummaryCursor, SummarySeed, SummarySource};
use serde::Serialize;

use crate::database::APP;

/// The largest prose slice sent to a provider, before context overhead.
const PAGE_BYTES: i64 = 8 * 1024;
const OWNER_GOAL_BYTES: usize = 1000;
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

pub struct SummaryBatch {
    pub source: SummarySource,
    pub state: SummaryState,
    pub context: SummaryContext,
    pub text: String,
    pub cursor: SummaryCursor,
    pub coverage: Coverage,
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
            .bind(source.message_count)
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
        recap: &str,
        now: &str,
    ) -> laravel::Result<bool> {
        let cursor = &batch.cursor;
        let state = &batch.state;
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
            .bind(recap)
            .bind(now)
            .bind(cursor.position)
            .bind(cursor.byte_offset)
            .bind(&state.project_id)
            .bind(&batch.source.provider)
            .bind(&batch.source.native_id)
            .bind(state.revision)
            .statement()
            .await?
            .rows_affected()
            > 0)
    }

    pub async fn resume(
        &self,
        identity: &SummaryIdentity<'_>,
        source: &SummarySource,
    ) -> laravel::Result<()> {
        self.set_paused(identity, source, false).await
    }

    pub async fn cancel(
        &self,
        identity: &SummaryIdentity<'_>,
        source: &SummarySource,
    ) -> laravel::Result<()> {
        self.set_paused(identity, source, true).await
    }

    async fn set_paused(
        &self,
        identity: &SummaryIdentity<'_>,
        source: &SummarySource,
        paused: bool,
    ) -> laravel::Result<()> {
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

    pub async fn source(
        &mut self,
        identity: &SummaryIdentity<'_>,
    ) -> laravel::Result<Option<SummarySource>> {
        Ok(self.history()?.source(identity).await?)
    }

    /// The stored cursor, seeded on first sight and marked stale if the
    /// history under it changed. None when this snapshot was superseded;
    /// reopen one and resolve the source again before using it.
    pub async fn state(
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

    pub async fn valid(
        &mut self,
        source: &SummarySource,
        cursor: &SummaryCursor,
    ) -> laravel::Result<bool> {
        Ok(self.history()?.valid(source, cursor).await?)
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
        let Some(current) = self.source(identity).await? else {
            return Ok(None);
        };
        if current.provider != batch.source.provider
            || current.native_id != batch.source.native_id
            || current.conversation_id != batch.source.conversation_id
            || !self.history()?.valid(&current, &batch.cursor).await?
        {
            return Ok(None);
        }
        Ok(Some((
            current.clone(),
            Coverage::at(
                &current,
                batch.cursor.position,
                batch.cursor.byte_offset,
                &batch.state.origin,
            ),
        )))
    }

    /// The next bounded slice with the runner's context filled in. None when
    /// there is no new prose, the thread is stale or paused, or a stored hash
    /// no longer matches the text it covers.
    pub async fn batch(
        &mut self,
        source: &SummarySource,
        state: &SummaryState,
        mut context: SummaryContext,
    ) -> laravel::Result<Option<SummaryBatch>> {
        if state.stale || state.paused {
            return Ok(None);
        }
        let end = source
            .message_count
            .min(state.rebuild_end.unwrap_or(source.message_count));
        let first = self
            .history()?
            .first_user_text(&source.conversation_id)
            .await?;
        if state.updated_at.as_deref().is_some_and(|at| !at.is_empty()) {
            context.previous_summary = None;
        }
        context.memory = Some(memory(&state.recap)?);
        context.owner_goal = Some(first.as_deref().map_or_else(String::new, |text| {
            head_utf8(text, OWNER_GOAL_BYTES).to_owned()
        }));
        context.coverage = Some(SummaryCoverage::CatchingUp);

        #[derive(Serialize)]
        struct Input<'a> {
            #[serde(flatten)]
            context: &'a SummaryContext,
            conversation_text: &'a str,
        }
        let overhead = SUMMARY_SYSTEM_PROMPT.len() as i64
            + serde_json::to_string(&Input {
                context: &context,
                conversation_text: "",
            })?
            .len() as i64;
        let budget = PAGE_BYTES.min(SUMMARY_INPUT_BYTES as i64 - overhead - 64);
        if budget < 128 {
            return Err(laravel::Error::msg("Summary context exceeded the limit."));
        }

        let Some(page) = self
            .history()?
            .page(source, &state.cursor(), end, budget)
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
        Ok(Some(SummaryBatch {
            source: source.clone(),
            state: state.clone(),
            context,
            text: page.text,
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

fn head_utf8(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
