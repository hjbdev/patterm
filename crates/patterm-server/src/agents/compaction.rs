//! Compacts an idle Integrated agent just before its prompt cache expires
//! (TypeScript `IdleCompactionService`).
//!
//! A prompt cache expires a fixed time after its last use. Compacting an idle
//! agent just before then reads the conversation from the cache once, so the
//! next turn rewrites a short summary instead of the whole context. Only
//! harnesses with a known cache lifetime and a native compaction request are
//! listed:
//! - Claude Code caches for 1 hour on a subscription within its limits.
//! - Codex keys the cache by thread; GPT-5.6 and later keep it for 30 minutes.
//! - OpenCode on those OpenAI models keys it by session, as Codex does. Other
//!   providers, such as DeepSeek, keep it for hours. Its Claude Agent provider
//!   runs each request through Claude Code, so it has Claude Code's cache;
//!   OpenCode's own Anthropic provider caches for 5 minutes and is left alone.
//!
//! The lifetime runs from the last request, which starts before the turn
//! ends. Across two weeks of transcripts a turn's final request took at most
//! about 2.5 minutes (p99 under 30 seconds), so compaction leaves 3 minutes'
//! margin.
//!
//! Each agent compacts at most once per idle period. An admitted prompt or
//! command arms it; activity never does, so neither the compaction's own turn
//! nor a turn it aborted re-arms it, and an agent left idle compacts once
//! rather than every hour. A turn the native agent starts on its own, such as
//! after a background task, isn't compacted.
//!
//! The state lives on the process row (`cache_compaction`, `cache_idle_since`
//! and `cache_compaction_notice`), so a deadline outlives a server restart.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::db;
use laravel::event::Event;
use laravel::http::StatusCode;
use laravel::time::Timestamp;
use patterm_protocol::harness_host::Command;
use patterm_protocol::settings::{
    IdleCompaction as Described, IdleCompactionMinutes, IdleCompactionSettings,
};
use tokio::task::AbortHandle;

use super::Agents;
use crate::database::{APP, APP_READ};
use crate::events::ActivityChanged;
use crate::time::iso;

const MINUTE_MS: i64 = 60_000;
const CLAUDE_AFTER_MS: i64 = 57 * MINUTE_MS;
const CODEX_AFTER_MS: i64 = 27 * MINUTE_MS;
const OPENCODE_AFTER_MS: i64 = 27 * MINUTE_MS;
const CLAUDE_AGENT_PROVIDER: &str = "claude-agent/";
/// The slowest final request leaves Claude under 30 seconds of headroom, so
/// a deadline overdue by more than timer delay is skipped rather than risk
/// an expired cache.
const LATE_MS: i64 = 20_000;
/// A deadline saved before a restart is kept only if the native agent did
/// nothing after it went idle. Times this close to the idle are that turn's.
const RESTORED_SLOP_MS: i64 = 2_000;

/// What the agent service tells idle compaction beyond activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// A prompt, command or work-starting goal was admitted.
    Turn,
    /// A compaction is being sent, automatic or typed.
    Compact,
    /// That compaction was refused or may not have arrived.
    CompactRejected,
    /// The model changed: the cache belongs to the old one.
    Model,
    /// The native connection dropped: work can start unseen meanwhile.
    Disconnected,
}

/// Whether an OpenAI model keeps its prompt cache for 30 minutes: GPT-5.6
/// and later. Matches the TypeScript `/^gpt-(\d+)(?:\.(\d+))?(?![\d.])/`.
pub fn thirty_minute_cache_model(model: &str) -> bool {
    fn digits(text: &str) -> usize {
        text.bytes().take_while(u8::is_ascii_digit).count()
    }
    let Some(rest) = model.strip_prefix("gpt-") else {
        return false;
    };
    let major_len = digits(rest);
    if major_len == 0 {
        return false;
    }
    let major = rest[..major_len].parse::<u64>().unwrap_or(u64::MAX);
    let minor = match rest[major_len..].strip_prefix('.') {
        None => 0,
        Some(tail) => {
            let minor_len = digits(tail);
            if minor_len == 0 || tail[minor_len..].starts_with('.') {
                return false;
            }
            tail[..minor_len].parse::<u64>().unwrap_or(u64::MAX)
        }
    };
    major > 5 || (major == 5 && minor >= 6)
}

/// The model is read when a deadline arrives, so a harness's first deadline
/// is the soonest any of its models can be due.
fn first_delay(harness: &str) -> Option<i64> {
    match harness {
        "claude" => Some(CLAUDE_AFTER_MS),
        "codex" => Some(CODEX_AFTER_MS),
        "opencode" => Some(OPENCODE_AFTER_MS.min(CLAUDE_AFTER_MS)),
        _ => None,
    }
}

/// How long an agent on this model idles before compacting, or none when
/// its cache lifetime is unknown.
fn idle_delay(harness: &str, model: Option<&str>) -> Option<i64> {
    if harness == "claude" {
        return Some(CLAUDE_AFTER_MS);
    }
    let model = model?;
    match harness {
        "codex" => thirty_minute_cache_model(model).then_some(CODEX_AFTER_MS),
        "opencode" if model.starts_with(CLAUDE_AGENT_PROVIDER) => Some(CLAUDE_AFTER_MS),
        "opencode" => model
            .strip_prefix("openai/")
            .filter(|model| thirty_minute_cache_model(model))
            .map(|_| OPENCODE_AFTER_MS),
        _ => None,
    }
}

fn enabled(settings: IdleCompactionSettings, harness: &str) -> bool {
    match harness {
        "claude" => settings.claude,
        "codex" => settings.codex,
        "opencode" => settings.opencode,
        _ => false,
    }
}

/// The settings, with each harness's idle time in minutes.
pub async fn describe() -> laravel::Result<Described> {
    let minutes = |ms: i64| u32::try_from(ms / MINUTE_MS).unwrap_or(0);
    Ok(Described {
        settings: crate::settings::read::<IdleCompactionSettings>().await?,
        after_minutes: IdleCompactionMinutes {
            claude: minutes(CLAUDE_AFTER_MS),
            codex: minutes(CODEX_AFTER_MS),
            opencode: minutes(OPENCODE_AFTER_MS),
        },
    })
}

#[derive(Clone, Debug, db::FromRow)]
struct Row {
    harness: Option<String>,
    activity: Option<String>,
    state: Option<String>,
    idle_since: Option<String>,
    /// The automatic attempt whose turn is running, so its end isn't
    /// announced.
    notice: Option<String>,
}

impl Row {
    fn harness(&self) -> &str {
        self.harness.as_deref().unwrap_or_default()
    }

    fn activity(&self) -> &str {
        self.activity.as_deref().unwrap_or_default()
    }

    fn armed(&self) -> bool {
        self.state.as_deref() == Some("armed")
    }

    fn eligible(&self) -> bool {
        first_delay(self.harness()).is_some()
    }
}

/// One instance, from the container.
#[derive(Debug, Default)]
pub struct IdleCompaction {
    /// Each armed agent's deadline, with the generation that set it.
    timers: Mutex<HashMap<String, (u64, AbortHandle)>>,
    /// Deadlines saved before a restart, checked against the native agent.
    restored: Mutex<HashSet<String>>,
    generations: AtomicU64,
    attempts: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now_ms() -> i64 {
    laravel::now().timestamp().as_millisecond()
}

fn now_iso() -> String {
    iso(laravel::now().timestamp())
}

fn parse_ms(value: &str) -> Option<i64> {
    value
        .parse::<Timestamp>()
        .ok()
        .map(|time| time.as_millisecond())
}

/// Tells idle compaction about a turn, compaction or model change. Failures
/// are logged: compaction must never hold up the agent.
pub async fn signal(process_id: &str, signal: Signal) {
    let result = match laravel::resolve::<IdleCompaction>().await {
        Ok(service) => service.signalled(process_id, signal).await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        tracing::warn!(process = process_id, ?signal, %error, "idle compaction could not follow a signal");
    }
}

/// Listens to `ActivityChanged`, after the activity notifications, so they
/// see a compaction's turn end before its notice clears.
pub async fn activity_changed(
    event: Event<ActivityChanged>,
    service: laravel::container::Inject<IdleCompaction>,
) {
    if let Err(error) = service.changed(&event).await {
        tracing::warn!(process = %event.process_id, %error, "idle compaction could not follow an activity change");
    }
}

/// Whether an automatic compaction's turn is running, so its end isn't
/// announced. A /compact the user typed is announced as usual.
pub async fn compacting(process_id: &str) -> laravel::Result<bool> {
    let notice: Option<Option<String>> = db::connection(APP_READ)?
        .query("select cache_compaction_notice from processes where id = ?")
        .bind(process_id)
        .scalar()
        .await?;
    Ok(notice.flatten().is_some())
}

impl IdleCompaction {
    /// Native agents run on while Patterm restarts, so a saved idle time
    /// keeps its deadline only if the native agent shows nothing ran since;
    /// that's checked when the deadline arrives. A compaction still running
    /// is announced when it ends. Runs before any activity event.
    pub async fn start(&self) -> laravel::Result<()> {
        db::connection(APP)?
            .query(
                "update processes set cache_compaction_notice = null
                 where cache_compaction_notice is not null",
            )
            .statement()
            .await?;
        let saved: Vec<String> = db::connection(APP_READ)?
            .query(
                "select id from processes where status = 'running'
                   and cache_compaction = 'armed' and cache_idle_since is not null",
            )
            .select_as()
            .await?;
        for process_id in saved {
            self.schedule(&process_id, None).await?;
            if lock(&self.timers).contains_key(&process_id) {
                lock(&self.restored).insert(process_id.clone());
                tracing::info!(process = %process_id, "idle compaction restored a deadline");
            }
        }
        Ok(())
    }

    async fn changed(&self, change: &ActivityChanged) -> laravel::Result<()> {
        let process_id = change.process_id.as_str();
        let Some(row) = read_row(process_id).await? else {
            return Ok(());
        };
        if !row.eligible() {
            return Ok(());
        }
        match change.activity.as_str() {
            "working" | "thinking" => {
                // Only an admitted prompt or command arms an agent. Activity
                // alone can be a turn Codex aborted to compact, or the
                // compaction itself.
                self.cancel(process_id);
                if row.armed() && row.idle_since.is_some() {
                    self.write(process_id, Some("armed"), None).await?;
                }
            }
            // A background task can ask between turns. That isn't a new
            // turn, so it only holds the deadline.
            "permission" | "question" => self.cancel(process_id),
            activity @ ("idle" | "error") => {
                // Automatic compaction is admitted only while idle, so its
                // turn is the next to end, seen live or in a reconnect
                // snapshot.
                if row.notice.is_some() {
                    set_notice(process_id, None).await?;
                    tracing::info!(process = process_id, "idle compaction finished");
                }
                if row.armed() && activity == "idle" {
                    if row.idle_since.is_some() {
                        self.schedule(process_id, None).await?;
                    } else if change.snapshot {
                        // The turn ended while Patterm wasn't watching, so
                        // the cache's age is unknown.
                        self.write(process_id, None, None).await?;
                        tracing::info!(
                            process = process_id,
                            reason = "unknown idle time",
                            "idle compaction skipped"
                        );
                    } else {
                        self.write(process_id, Some("armed"), Some(now_iso()))
                            .await?;
                        self.schedule(process_id, None).await?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn signalled(&self, process_id: &str, signal: Signal) -> laravel::Result<()> {
        let Some(row) = read_row(process_id).await? else {
            return Ok(());
        };
        if !row.eligible() {
            return Ok(());
        }
        match signal {
            // An automatic attempt handles its own rejection; a late one
            // mustn't touch a newer turn's state or deadline.
            Signal::CompactRejected => {}
            // While the native connection is down, work can start unseen and
            // activity stays as it was, so the agent waits for its next
            // prompt.
            Signal::Disconnected => {
                if row.armed() {
                    self.cancel(process_id);
                    self.write(process_id, None, None).await?;
                    tracing::info!(
                        process = process_id,
                        reason = "disconnected",
                        "idle compaction skipped"
                    );
                }
            }
            Signal::Turn => {
                // Arms even while a compaction runs: the new prompt extends
                // the conversation after it. A turn that already ended
                // starts idling now.
                self.cancel(process_id);
                let idle = row.activity() == "idle";
                self.write(process_id, Some("armed"), idle.then(now_iso))
                    .await?;
                if idle {
                    self.schedule(process_id, None).await?;
                }
            }
            // Any compaction counts as the idle period's; the cache belongs
            // to the previous model until a turn runs on the new one.
            Signal::Compact | Signal::Model => {
                self.cancel(process_id);
                self.write(process_id, None, None).await?;
            }
        }
        Ok(())
    }

    /// Sets the agent's deadline from its idle time, `after` past it or its
    /// harness's first deadline.
    async fn schedule(&self, process_id: &str, after: Option<i64>) -> laravel::Result<()> {
        self.cancel(process_id);
        let Some(row) = read_row(process_id).await? else {
            return Ok(());
        };
        let Some(after) = after.or_else(|| first_delay(row.harness())) else {
            return Ok(());
        };
        let Some(idle_since) = row.idle_since.as_deref().and_then(parse_ms) else {
            return Ok(());
        };
        let delay = u64::try_from(idle_since + after - now_ms()).unwrap_or(0);
        self.arm(process_id, Duration::from_millis(delay));
        Ok(())
    }

    /// Fires the deadline after `delay`. Synchronous, so a deadline's
    /// future, which can schedule again, doesn't contain itself.
    fn arm(&self, process_id: &str, delay: Duration) {
        let generation = self.generations.fetch_add(1, Ordering::Relaxed);
        let owned = process_id.to_owned();
        let handle = laravel::task::spawn(async move {
            tokio::time::sleep(delay).await;
            let service = match laravel::resolve::<IdleCompaction>().await {
                Ok(service) => service,
                Err(error) => {
                    tracing::warn!(%error, "idle compaction is unavailable");
                    return;
                }
            };
            {
                let mut timers = lock(&service.timers);
                if timers.get(&owned).map(|(current, _)| *current) != Some(generation) {
                    return;
                }
                timers.remove(&owned);
            }
            if let Err(error) = service.fire(&owned).await {
                tracing::warn!(process = %owned, %error, "idle compaction failed");
            }
        })
        .abort_handle();
        lock(&self.timers).insert(process_id.to_owned(), (generation, handle));
    }

    fn cancel(&self, process_id: &str) {
        if let Some((_, handle)) = lock(&self.timers).remove(process_id) {
            handle.abort();
        }
    }

    async fn fire(&self, process_id: &str) -> laravel::Result<()> {
        let Some(row) = waiting(process_id).await? else {
            return Ok(());
        };
        let harness = row.harness().to_owned();
        let settings = crate::settings::read::<IdleCompactionSettings>().await?;
        if !enabled(settings, &harness) {
            self.write(process_id, None, None).await?;
            tracing::info!(process = process_id, %harness, reason = "disabled", "idle compaction skipped");
            return Ok(());
        }
        let agents: Arc<Agents> = laravel::resolve::<Agents>().await?.into();
        if lock(&self.restored).contains(process_id) {
            let last = last_activity(&agents, process_id).await.ok().flatten();
            if !unchanged(process_id, &row).await? {
                return Ok(());
            }
            // Unknown, or work that ran while Patterm wasn't watching, leaves
            // the cache's age unknown too.
            let idle_since = row.idle_since.as_deref().and_then(parse_ms);
            if last.is_none() || idle_since.is_none_or(|idle| last > Some(idle + RESTORED_SLOP_MS))
            {
                self.write(process_id, None, None).await?;
                tracing::info!(process = process_id, %harness, reason = "restart", last_activity = ?last, "idle compaction skipped");
                return Ok(());
            }
            lock(&self.restored).remove(process_id);
        }
        let model = if harness == "claude" {
            None
        } else {
            model(&agents, process_id).await?
        };
        if !unchanged(process_id, &row).await? {
            return Ok(());
        }
        let Some(after) = idle_delay(&harness, model.as_deref()) else {
            self.write(process_id, None, None).await?;
            tracing::info!(process = process_id, %harness, ?model, reason = "model", "idle compaction skipped");
            return Ok(());
        };
        // A model with a longer cache waits on from the harness's first
        // deadline.
        if !self.due(process_id, after).await? {
            return Ok(());
        }
        // A bot or the assistant compacts only with its voice call inactive.
        if crate::bots::voice::voice_active(process_id).await {
            self.write(process_id, None, None).await?;
            tracing::info!(process = process_id, %harness, reason = "voice", "idle compaction skipped");
            return Ok(());
        }
        tracing::info!(process = process_id, %harness, "idle compaction started");
        let attempt = format!(
            "{}:{}",
            now_ms(),
            self.attempts.fetch_add(1, Ordering::Relaxed) + 1
        );
        set_notice(process_id, Some(&attempt)).await?;
        let Err(error) = agents.turn_command(process_id, Command::Compact).await else {
            return Ok(());
        };
        // Only this attempt's notice, and only if the attempt never started.
        // An uncertain failure is a timeout or a lost connection, by when a
        // compaction the agent received usually shows as working. One still
        // idle has no turn whose end would clear the notice, so it goes; if
        // it did start, its end is announced rather than hiding the next
        // turn's. The next turn arms the agent again.
        let uncertain = error.status() == StatusCode::BAD_GATEWAY;
        if let Some(current) = read_row(process_id).await?
            && current.notice.as_deref() == Some(attempt.as_str())
            && (!uncertain || current.activity() == "idle")
        {
            set_notice(process_id, None).await?;
        }
        Err(error)
    }

    /// Whether a waiting agent has idled for `after`, and not so long that
    /// its cache has gone. Too soon, it waits on.
    async fn due(&self, process_id: &str, after: i64) -> laravel::Result<bool> {
        let Some(row) = waiting(process_id).await? else {
            return Ok(false);
        };
        let Some(idle_since) = row.idle_since.as_deref().and_then(parse_ms) else {
            return Ok(false);
        };
        let idle_for = now_ms() - idle_since;
        if idle_for < after {
            self.schedule(process_id, Some(after)).await?;
            return Ok(false);
        }
        if idle_for > after + LATE_MS {
            self.write(process_id, None, None).await?;
            tracing::info!(
                process = process_id,
                reason = "late",
                idle_minutes = idle_for / MINUTE_MS,
                "idle compaction skipped"
            );
            return Ok(false);
        }
        Ok(true)
    }

    /// A new state is one Patterm saw, so a restored deadline no longer
    /// applies.
    async fn write(
        &self,
        process_id: &str,
        state: Option<&str>,
        idle_since: Option<String>,
    ) -> laravel::Result<()> {
        lock(&self.restored).remove(process_id);
        db::connection(APP)?
            .query("update processes set cache_compaction = ?, cache_idle_since = ? where id = ?")
            .bind(state)
            .bind(idle_since)
            .bind(process_id)
            .statement()
            .await?;
        Ok(())
    }
}

async fn read_row(process_id: &str) -> laravel::Result<Option<Row>> {
    db::connection(APP_READ)?
        .query(
            "select sessions.harness, processes.activity,
               processes.cache_compaction as state, processes.cache_idle_since as idle_since,
               processes.cache_compaction_notice as notice
             from processes join sessions on sessions.process_id = processes.id
             where processes.id = ? and processes.status = 'running' and sessions.exited_at is null
             order by sessions.started_at desc limit 1",
        )
        .bind(process_id)
        .select_one_as::<Row>()
        .await
}

/// An armed agent that's still idle.
async fn waiting(process_id: &str) -> laravel::Result<Option<Row>> {
    Ok(read_row(process_id).await?.filter(|row| {
        row.eligible() && row.armed() && row.idle_since.is_some() && row.activity() == "idle"
    }))
}

/// A turn, model change or compaction during a lookup owns the row now.
async fn unchanged(process_id: &str, row: &Row) -> laravel::Result<bool> {
    Ok(read_row(process_id)
        .await?
        .is_some_and(|current| current.armed() && current.idle_since == row.idle_since))
}

async fn set_notice(process_id: &str, notice: Option<&str>) -> laravel::Result<()> {
    db::connection(APP)?
        .query("update processes set cache_compaction_notice = ? where id = ?")
        .bind(notice)
        .bind(process_id)
        .statement()
        .await?;
    Ok(())
}

/// The agent's model, from its `model` selector.
async fn model(agents: &Agents, process_id: &str) -> laravel::Result<Option<String>> {
    let subscribed = agents.snapshot(process_id).await?;
    Ok(subscribed
        .snapshot
        .controls
        .selectors
        .into_iter()
        .find(|selector| selector.id == "model")
        .map(|selector| selector.value)
        .filter(|value| !value.is_empty()))
}

/// When the native agent last did anything, in epoch milliseconds: the
/// latest start or finish time of its conversation's live rows, which carry
/// the native time where the harness has one.
async fn last_activity(agents: &Agents, process_id: &str) -> laravel::Result<Option<i64>> {
    let subscribed = agents.snapshot(process_id).await?;
    Ok(subscribed
        .snapshot
        .messages
        .iter()
        .flat_map(|message| {
            [
                message.created_at.as_deref(),
                message.completed_at.as_deref(),
            ]
        })
        .flatten()
        .filter_map(parse_ms)
        .max())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thirty_minute_models_match_the_typescript_pattern() {
        for model in [
            "gpt-5.6",
            "gpt-5.6-mini",
            "gpt-5.10",
            "gpt-6",
            "gpt-6.1-codex",
            "gpt-12",
        ] {
            assert!(thirty_minute_cache_model(model), "{model}");
        }
        for model in [
            "gpt-5",
            "gpt-5.5",
            "gpt-5.6.1",
            "gpt-5.",
            "gpt-4o",
            "o3",
            "gpt-",
            "openai/gpt-6",
        ] {
            assert!(!thirty_minute_cache_model(model), "{model}");
        }
    }

    #[test]
    fn delays_follow_harness_and_model() {
        assert_eq!(idle_delay("claude", None), Some(CLAUDE_AFTER_MS));
        assert_eq!(idle_delay("codex", Some("gpt-5.6")), Some(CODEX_AFTER_MS));
        assert_eq!(idle_delay("codex", Some("gpt-5.5")), None);
        assert_eq!(
            idle_delay("opencode", Some("openai/gpt-6")),
            Some(OPENCODE_AFTER_MS)
        );
        assert_eq!(
            idle_delay("opencode", Some("claude-agent/sonnet")),
            Some(CLAUDE_AFTER_MS)
        );
        assert_eq!(idle_delay("opencode", Some("anthropic/claude")), None);
        assert_eq!(idle_delay("agy", Some("x")), None);
        assert_eq!(first_delay("opencode"), Some(OPENCODE_AFTER_MS));
    }
}
