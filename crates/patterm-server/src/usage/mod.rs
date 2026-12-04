//! Token usage and quota windows. Usage comes from imported transcripts in
//! history.db and from auto summaries' own records in app.db; quota windows
//! come from transcripts and from live Integrated sessions.

pub mod alerts;
pub mod attribution;
pub mod plans;
pub mod prices;
pub mod time;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use laravel::db;
use patterm_history::{Reader, UsageGroup};
use patterm_protocol::usage::{
    QuotaWindowHistory, UsageDay, UsageLimit, UsageModel, UsagePlanSettings, UsageProject,
    UsageSkill, UsageSummary, UsageTokens,
};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::database::{APP, APP_READ};
use crate::history::HistoryService;
use attribution::WindowKey;
use prices::PricedTokens;
use time::{DayRange, day_range, iso_ms, now_ms, parse_ms};

/// How long quota readings are kept, matching history's retention.
pub const READING_RETENTION_MS: i64 = 35 * 24 * 60 * 60_000;
/// Snapshots waiting for the quota writer. Live snapshots repeat their
/// windows, so a short queue loses nothing that the next snapshot won't
/// bring; it keeps a busy writer off the agent and conversation paths.
const LIMIT_QUEUE: usize = 64;
/// Completed observations remembered per window for repeat suppression. A
/// snapshot from an old session can repeat far more than this; evicted ones
/// are processed again, and the database guards still keep the newest.
const SEEN_PER_WINDOW: usize = 64;
const STALE_LIMIT_MS: i64 = 7 * 24 * 60 * 60_000;
/// Claude's extra-usage allowance, which is not a plan limit.
const HIDDEN_LIMITS: &[(&str, &str)] = &[("claude", "seven_day_overage_included")];
/// The longest range the dashboard offers; shorter ones filter its groups.
const CACHED_DAYS: u32 = 90;
/// Cached figures are recomputed at most this often while the dashboard
/// polls, and at least this often even without new usage rows.
const MIN_REFRESH_MS: i64 = 2 * 60_000;
const MAX_CACHE_AGE_MS: i64 = 15 * 60_000;
/// Summing transcript usage takes seconds on a large history, so it waits
/// until startup has settled.
const WARM_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

/// Usage summed by local day, provider, model and project, priced.
#[derive(Clone, Debug)]
struct Group {
    day: String,
    provider: String,
    model: Option<String>,
    project_id: Option<String>,
    tokens: UsageTokens,
}

#[derive(Debug)]
struct Cache {
    since: String,
    marker: i64,
    computed_at: i64,
    groups: Vec<UsageGroup>,
}

/// A window's history with the signature and time it was computed at.
type CachedWindow = (String, i64, Option<QuotaWindowHistory>);

#[derive(Debug, Default)]
struct State {
    /// Completed observations per window, so a repeated snapshot skips the
    /// writer. Late unseen observations are still queued.
    seen: HashMap<(String, String), BTreeSet<String>>,
    /// Bumped whenever a history deletion makes cached history figures stale,
    /// including when the usage marker does not move.
    generation: u64,
    cache: Option<Arc<Cache>>,
    refreshing: bool,
    /// Each window's history changes only with new readings or usage rows.
    window_histories: HashMap<(String, String, bool), CachedWindow>,
}

/// One quota window, parsed from a snapshot or a caller's JSON.
#[derive(Clone, Debug)]
struct Window {
    label: String,
    used_percent: f64,
    resets_at: Option<String>,
    observed_at: String,
}

/// One snapshot's unseen quota windows, waiting for the writer.
#[derive(Debug)]
struct Limits {
    harness: String,
    windows: Vec<Window>,
}

/// The usage service, one per server.
#[derive(Debug)]
pub struct Usage {
    state: Mutex<State>,
    limits: mpsc::Sender<Limits>,
    received: Mutex<Option<mpsc::Receiver<Limits>>>,
}

impl Default for Usage {
    fn default() -> Self {
        let (limits, received) = mpsc::channel(LIMIT_QUEUE);
        Self {
            state: Mutex::default(),
            limits,
            received: Mutex::new(Some(received)),
        }
    }
}

/// A quota window as last observed.
#[derive(Clone, Debug, db::FromRow)]
struct Observation {
    harness: String,
    label: String,
    used_percent: f64,
    resets_at: Option<String>,
    observed_at: String,
}

#[derive(Clone, Debug, db::FromRow)]
struct Reading {
    harness: String,
    label: String,
    used_percent: f64,
    observed_at: String,
}

#[derive(Debug, db::FromRow)]
struct SummaryGroup {
    day: String,
    provider: String,
    model: Option<String>,
    project_id: Option<String>,
    input_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    cache_write_1h_tokens: i64,
    output_tokens: i64,
    reasoning_tokens: i64,
    responses: i64,
    reported_cost: Option<f64>,
}

impl From<SummaryGroup> for UsageGroup {
    fn from(group: SummaryGroup) -> Self {
        Self {
            day: group.day,
            provider: group.provider,
            model: group.model,
            project_id: group.project_id,
            input_tokens: group.input_tokens,
            cache_read_tokens: group.cache_read_tokens,
            cache_write_tokens: group.cache_write_tokens,
            cache_write_1h_tokens: group.cache_write_1h_tokens,
            output_tokens: group.output_tokens,
            reasoning_tokens: group.reasoning_tokens,
            responses: group.responses,
            reported_cost: group.reported_cost,
        }
    }
}

fn failed(error: patterm_history::Error) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}

/// A window's fields as the usage store reads them. Hosts started before
/// observation times existed cannot date their windows.
fn parse_window(window: &Value) -> Option<Window> {
    Some(Window {
        label: window["label"].as_str()?.to_owned(),
        used_percent: window["usedPercent"]
            .as_f64()
            .filter(|value| value.is_finite())?,
        resets_at: window["resetsAt"].as_str().map(str::to_owned),
        observed_at: iso_ms(window["observedAt"].as_str().and_then(parse_ms)?),
    })
}

/// The open history, if any.
async fn history() -> Option<Arc<crate::history::Running>> {
    laravel::resolve::<HistoryService>()
        .await
        .ok()
        .and_then(|service| service.get().ok())
}

/// Bots' names by ID, the assistant's included.
pub async fn bot_names() -> laravel::Result<HashMap<String, String>> {
    let stored: Option<String> = db::connection(APP_READ)?
        .query("select value from settings where key = 'bots.v1'")
        .scalar()
        .await?;
    let mut names = HashMap::new();
    if let Some(bots) = stored
        .and_then(|json| serde_json::from_str::<Value>(&json).ok())
        .and_then(|value| value.get("bots").cloned())
        .and_then(|bots| bots.as_array().cloned())
    {
        for bot in bots {
            if let (Some(id), Some(name)) = (bot["id"].as_str(), bot["name"].as_str()) {
                names.insert(id.to_owned(), name.to_owned());
            }
        }
    }
    names
        .entry("assistant".to_owned())
        .or_insert_with(|| "Assistant".to_owned());
    Ok(names)
}

impl Usage {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues a session's quota windows for the writer. Every snapshot repeats
    /// the session's latest windows, including an idle session's old ones;
    /// each carries when the provider reported it, and only a newer report
    /// replaces the stored one. A changed figure is also kept as a reading.
    /// The critical paths only parse and filter here; a full queue drops
    /// optional observations and the next snapshot repeats them.
    pub async fn record_limits(&self, harness: &str, limits: &Value) -> laravel::Result<()> {
        let Some(limits) = limits.as_array() else {
            return Ok(());
        };
        let windows: Vec<Window> = limits
            .iter()
            .filter_map(parse_window)
            .filter(|window| !self.completed(harness, window))
            .collect();
        if windows.is_empty() {
            return Ok(());
        }
        match self.limits.try_send(Limits {
            harness: harness.to_owned(),
            windows,
        }) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::debug!(harness, "the live quota queue is full; skipping a snapshot");
            }
        }
        Ok(())
    }

    /// Writes queued windows until the server stops. One worker keeps quota
    /// I/O off the agent event and conversation response paths.
    pub async fn drain_limits(&self) {
        let Some(mut limits) = self
            .received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };
        while let Some(batch) = limits.recv().await {
            if let Err(error) = self.store_limits(&batch.harness, &batch.windows).await {
                tracing::debug!(%error, harness = %batch.harness, "live quota windows were not recorded");
            }
        }
    }

    fn completed(&self, harness: &str, window: &Window) -> bool {
        self.state()
            .seen
            .get(&(harness.to_owned(), window.label.clone()))
            .is_some_and(|seen| seen.contains(&window.observed_at))
    }

    /// Writes one snapshot's windows and their history points in one writer
    /// transaction. `seen` changes only after the commit, so a transient
    /// failure leaves the observation eligible for the next identical replay.
    async fn store_limits(&self, harness: &str, windows: &[Window]) -> laravel::Result<()> {
        let pending: Vec<&Window> = windows
            .iter()
            .filter(|window| !self.completed(harness, window))
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        let connection = db::connection(APP)?;
        db::transaction(async |_| {
            for window in &pending {
                connection
                    .query(
                        "insert into harness_rate_limits (harness, label, used_percent, resets_at, observed_at)
                         values (?, ?, ?, ?, ?)
                         on conflict(harness, label) do update set used_percent = excluded.used_percent,
                           resets_at = excluded.resets_at, observed_at = excluded.observed_at
                         where excluded.observed_at > harness_rate_limits.observed_at",
                    )
                    .bind(harness)
                    .bind(&window.label)
                    .bind(window.used_percent)
                    .bind(window.resets_at.as_deref())
                    .bind(&window.observed_at)
                    .statement()
                    .await?;
                // Sessions report independently and out of order, so a late
                // observation is still kept when it differs from the one before.
                connection
                    .query(
                        "insert or ignore into harness_rate_limit_readings (harness, label, used_percent, observed_at)
                         select ?1, ?2, ?3, ?4 where (select used_percent from harness_rate_limit_readings
                           where harness = ?1 and label = ?2 and observed_at <= ?4
                           order by observed_at desc limit 1) is not ?3",
                    )
                    .bind(harness)
                    .bind(&window.label)
                    .bind(window.used_percent)
                    .bind(&window.observed_at)
                    .statement()
                    .await?;
            }
            connection
                .query("delete from harness_rate_limit_readings where observed_at < ?")
                .bind(iso_ms(now_ms() - READING_RETENTION_MS))
                .statement()
                .await?;
            Ok(())
        })
        .await?;
        let mut state = self.state();
        for window in pending {
            let seen = state
                .seen
                .entry((harness.to_owned(), window.label.clone()))
                .or_default();
            seen.insert(window.observed_at.clone());
            if seen.len() > SEEN_PER_WINDOW {
                seen.pop_first();
            }
        }
        Ok(())
    }

    /// Reads every figure fresh. With detail, quota windows carry their full
    /// history for the dashboard's charts.
    pub async fn summary(
        &self,
        days: u32,
        now: i64,
        detail: bool,
    ) -> laravel::Result<UsageSummary> {
        let range = day_range(days, now);
        let history = history().await;
        let reader = history.as_ref().map(|running| running.history.reader());
        let groups = match reader {
            Some(reader) => reader.usage_groups(&range.since).await.map_err(failed)?,
            None => Vec::new(),
        };
        self.build(range, reader, groups, now, detail).await
    }

    /// The dashboard's read. Transcript usage comes from one cached set of
    /// daily groups covering the longest range, which every shorter range
    /// filters by day. A stale set is returned at once and replaced in the
    /// background; quota windows, skills and summary usage are read fresh.
    pub async fn cached_summary(
        &self,
        days: u32,
        now: i64,
        detail: bool,
    ) -> laravel::Result<UsageSummary> {
        let Some(history) = history().await else {
            return self.summary(days, now, detail).await;
        };
        if days > CACHED_DAYS {
            return self.summary(days, now, detail).await;
        }
        let reader = history.history.reader();
        let range = day_range(days, now);
        let longest = day_range(CACHED_DAYS, now).since;
        let cached = self.state().cache.clone();
        let cache = match cached {
            Some(cache) => {
                if self.is_stale(&cache, reader, &longest, now).await? {
                    self.schedule_refresh();
                }
                cache
            }
            None => {
                let generation = self.state().generation;
                let cache = Arc::new(collect(reader, &longest, now).await?);
                self.publish_cache(generation, cache.clone());
                cache
            }
        };
        let first = range.day_keys.first().cloned().unwrap_or_default();
        let groups = cache
            .groups
            .iter()
            .filter(|group| group.day >= first)
            .cloned()
            .collect();
        self.build(range, Some(reader), groups, now, detail).await
    }

    /// Forgets cached history-derived figures after a deletion changes rows
    /// without moving the usage marker. The generation bump also stops an
    /// in-flight read from publishing what it collected before the deletion.
    pub fn invalidate_history(&self) {
        let mut state = self.state();
        state.generation = state.generation.wrapping_add(1);
        state.cache = None;
        state.window_histories.clear();
    }

    fn publish_cache(&self, generation: u64, cache: Arc<Cache>) {
        let mut state = self.state();
        if state.generation == generation {
            state.cache = Some(cache);
        }
    }

    fn publish_window(&self, generation: u64, key: (String, String, bool), value: CachedWindow) {
        let mut state = self.state();
        if state.generation == generation {
            state.window_histories.insert(key, value);
        }
    }

    /// Every quota window with its history and threads, for background
    /// checks.
    pub async fn current_limits(&self, now: i64) -> laravel::Result<Vec<UsageLimit>> {
        let history = history().await;
        self.limits(
            history.as_ref().map(|running| running.history.reader()),
            now,
            false,
        )
        .await
    }

    /// Fills the cache ahead of the first visit to the dashboard.
    pub async fn warm(&self) -> laravel::Result<()> {
        if self.state().cache.is_some() {
            return Ok(());
        }
        let Some(history) = history().await else {
            return Ok(());
        };
        let now = now_ms();
        let generation = self.state().generation;
        let cache = collect(
            history.history.reader(),
            &day_range(CACHED_DAYS, now).since,
            now,
        )
        .await?;
        self.publish_cache(generation, Arc::new(cache));
        Ok(())
    }

    async fn is_stale(
        &self,
        cache: &Cache,
        reader: &Reader,
        since: &str,
        now: i64,
    ) -> laravel::Result<bool> {
        let age = now - cache.computed_at;
        if age < MIN_REFRESH_MS {
            return Ok(false);
        }
        Ok(age >= MAX_CACHE_AGE_MS
            || cache.since != since
            || cache.marker != reader.usage_marker().await.map_err(failed)?)
    }

    /// Recomputes the cache after the current response; reads keep the
    /// previous figures until it's done, and a failure leaves them.
    fn schedule_refresh(&self) {
        {
            let mut state = self.state();
            if state.refreshing {
                return;
            }
            state.refreshing = true;
        }
        laravel::task::spawn(async {
            let Ok(usage) = laravel::resolve::<Self>().await else {
                return;
            };
            if let Some(history) = history().await {
                let now = now_ms();
                let generation = usage.state().generation;
                match collect(
                    history.history.reader(),
                    &day_range(CACHED_DAYS, now).since,
                    now,
                )
                .await
                {
                    Ok(cache) => usage.publish_cache(generation, Arc::new(cache)),
                    Err(error) => tracing::debug!(%error, "refreshing usage failed"),
                }
            }
            usage.state().refreshing = false;
        });
    }

    async fn build(
        &self,
        range: DayRange,
        reader: Option<&Reader>,
        rows: Vec<UsageGroup>,
        now: i64,
        detail: bool,
    ) -> laravel::Result<UsageSummary> {
        let DayRange {
            since,
            days,
            day_keys,
        } = range;
        let summary_rows: Vec<SummaryGroup> = db::connection(APP_READ)?
            .query(
                "select date(occurred_at, 'localtime') as day, provider, model, project_id,
                   sum(input_tokens) as input_tokens, sum(cache_read_tokens) as cache_read_tokens,
                   sum(cache_write_tokens) as cache_write_tokens, sum(cache_write_1h_tokens) as cache_write_1h_tokens,
                   sum(output_tokens) as output_tokens, sum(reasoning_tokens) as reasoning_tokens,
                   count(*) as responses, sum(cost_usd) as reported_cost
                 from auto_summary_usage where occurred_at >= ? group by day, provider, model, project_id",
            )
            .bind(&since)
            .select_as::<SummaryGroup>()
            .await?;
        let summary_groups: Vec<Group> = summary_rows
            .into_iter()
            .map(|group| price_group(group.into()))
            .collect();
        let auto_summaries = sum_groups(&summary_groups, |_| String::new())
            .into_iter()
            .next()
            .map(|(_, tokens)| tokens)
            .unwrap_or_default();
        let mut groups: Vec<Group> = rows.into_iter().map(price_group).collect();
        groups.extend(summary_groups);
        let totals = sum_groups(&groups, |_| String::new())
            .into_iter()
            .next()
            .map(|(_, tokens)| tokens)
            .unwrap_or_default();
        let mut daily: Vec<UsageDay> = sum_groups(&groups, |group| {
            format!("{}\0{}", group.day, group.provider)
        })
        .into_iter()
        .map(|(first, tokens)| UsageDay {
            day: first.day.clone(),
            provider: first.provider.clone(),
            tokens,
        })
        .collect();
        daily.sort_by(|a, b| a.day.cmp(&b.day).then_with(|| a.provider.cmp(&b.provider)));
        let mut models: Vec<UsageModel> = sum_groups(&groups, |group| {
            format!(
                "{}\0{}",
                group.provider,
                group.model.as_deref().unwrap_or("\0null")
            )
        })
        .into_iter()
        .map(|(first, tokens)| UsageModel {
            provider: first.provider.clone(),
            model: first.model.clone(),
            tokens,
        })
        .collect();
        models.sort_by_key(|model| std::cmp::Reverse(processed(&model.tokens)));
        let mut projects: Vec<UsageProject> = sum_groups(&groups, |group| {
            group.project_id.clone().unwrap_or_default()
        })
        .into_iter()
        .map(|(first, tokens)| UsageProject {
            project_id: first.project_id.clone(),
            name: None,
            tokens,
        })
        .collect();
        projects.sort_by_key(|project| std::cmp::Reverse(processed(&project.tokens)));
        let ids: Vec<String> = projects
            .iter()
            .filter_map(|project| project.project_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        let names = project_names(&ids).await?;
        for project in &mut projects {
            project.name = project
                .project_id
                .as_ref()
                .and_then(|id| names.get(id).cloned());
        }
        let limits = self.limits(reader, now, detail).await?;
        let settings = crate::settings::read::<UsagePlanSettings>().await?;
        let plans = plans::plan_values(&limits, &settings);
        let skills = match reader {
            Some(reader) => reader
                .skill_uses(&since)
                .await
                .map_err(failed)?
                .into_iter()
                .map(|skill| {
                    let mut providers: Vec<String> =
                        skill.providers.split(',').map(str::to_owned).collect();
                    providers.sort();
                    UsageSkill {
                        name: skill.name,
                        agent_uses: skill.agent_uses,
                        user_uses: skill.user_uses,
                        providers,
                        last_used_at: skill.last_used_at,
                    }
                })
                .collect(),
            None => Vec::new(),
        };
        Ok(UsageSummary {
            since,
            days,
            day_keys,
            history_available: reader.is_some(),
            totals,
            auto_summaries,
            daily,
            models,
            projects,
            limits,
            plans,
            skills,
        })
    }

    async fn limits(
        &self,
        reader: Option<&Reader>,
        now: i64,
        detail: bool,
    ) -> laravel::Result<Vec<UsageLimit>> {
        let generation = self.state().generation;
        let connection = db::connection(APP_READ)?;
        let mut observations: Vec<Observation> = connection
            .query("select harness, label, used_percent, resets_at, observed_at from harness_rate_limits")
            .select_as::<Observation>()
            .await?;
        let since = iso_ms(now - READING_RETENTION_MS);
        let mut readings: Vec<Reading> = connection
            .query(
                "select harness, label, used_percent, observed_at from harness_rate_limit_readings
                 where observed_at >= ?",
            )
            .bind(&since)
            .select_as::<Reading>()
            .await?;
        let mut marker = 0;
        if let Some(reader) = reader {
            observations.extend(reader.rate_limits().await.map_err(failed)?.into_iter().map(
                |limit| Observation {
                    harness: limit.harness,
                    label: limit.label,
                    used_percent: limit.used_percent,
                    resets_at: limit.resets_at,
                    observed_at: limit.observed_at,
                },
            ));
            readings.extend(
                reader
                    .rate_limit_readings(&since)
                    .await
                    .map_err(failed)?
                    .into_iter()
                    .map(|reading| Reading {
                        harness: reading.harness,
                        label: reading.label,
                        used_percent: reading.used_percent,
                        observed_at: reading.observed_at,
                    }),
            );
            marker = reader.usage_marker().await.map_err(failed)?;
        }
        let mut by_window: HashMap<(String, String), Vec<(f64, String)>> = HashMap::new();
        for reading in readings {
            by_window
                .entry((reading.harness, reading.label))
                .or_default()
                .push((reading.used_percent, reading.observed_at));
        }
        let mut order = Vec::new();
        let mut newest: HashMap<(String, String), Observation> = HashMap::new();
        for limit in observations {
            let key = (limit.harness.clone(), limit.label.clone());
            match newest.get(&key) {
                Some(current) if limit.observed_at <= current.observed_at => {}
                Some(_) => {
                    newest.insert(key, limit);
                }
                None => {
                    order.push(key.clone());
                    newest.insert(key, limit);
                }
            }
        }
        let mut limits = Vec::new();
        for key in order {
            let Some(limit) = newest.remove(&key) else {
                continue;
            };
            let expired = limit
                .resets_at
                .as_deref()
                .and_then(parse_ms)
                .is_some_and(|reset| reset <= now);
            // A quota not seen for a week, such as one for a retired model,
            // is dropped once it has reset.
            if expired
                && parse_ms(&limit.observed_at)
                    .is_none_or(|observed| now - observed >= STALE_LIMIT_MS)
            {
                continue;
            }
            if HIDDEN_LIMITS.contains(&(limit.harness.as_str(), limit.label.as_str())) {
                continue;
            }
            let window_readings = by_window.remove(&key).unwrap_or_default();
            let pace = if expired {
                None
            } else {
                usage_pace(&limit, &window_readings, now)
            };
            let history = self
                .window_history(
                    reader,
                    &limit,
                    expired,
                    window_readings,
                    marker,
                    now,
                    detail,
                    generation,
                )
                .await?;
            limits.push(UsageLimit {
                harness: limit.harness,
                label: limit.label,
                used_percent: limit.used_percent,
                resets_at: limit.resets_at,
                observed_at: limit.observed_at,
                expired,
                projected_percent: pace.map(|(projected, _)| projected),
                exhausts_at: pace.and_then(|(_, exhausts)| exhausts).map(iso_ms),
                history,
            });
        }
        limits.sort_by(|a, b| {
            a.harness
                .cmp(&b.harness)
                .then_with(|| window_order(&a.label).cmp(&window_order(&b.label)))
                .then_with(|| a.label.cmp(&b.label))
        });
        Ok(limits)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the window, its readings and how to read them"
    )]
    async fn window_history(
        &self,
        reader: Option<&Reader>,
        limit: &Observation,
        expired: bool,
        mut readings: Vec<(f64, String)>,
        marker: i64,
        now: i64,
        detail: bool,
        generation: u64,
    ) -> laravel::Result<Option<QuotaWindowHistory>> {
        let key = (limit.harness.clone(), limit.label.clone(), detail);
        let latest = readings
            .iter()
            .map(|(_, at)| at.as_str())
            .max()
            .unwrap_or("");
        let signature = [
            marker.to_string(),
            prices::version(),
            limit.resets_at.clone().unwrap_or_default(),
            expired.to_string(),
            limit.observed_at.clone(),
            readings.len().to_string(),
            latest.to_owned(),
        ]
        .join("\0");
        if let Some((cached, computed_at, value)) = self.state().window_histories.get(&key)
            && *cached == signature
            && now - computed_at < MAX_CACHE_AGE_MS
        {
            return Ok(value.clone());
        }
        readings.push((limit.used_percent, limit.observed_at.clone()));
        let value = attribution::window_history(
            reader,
            &WindowKey {
                harness: &limit.harness,
                label: &limit.label,
                resets_at: limit.resets_at.as_deref(),
                expired,
            },
            &readings,
            window_minutes(&limit.label),
            now,
            detail,
        )
        .await?;
        self.publish_window(generation, key, (signature, now, value.clone()));
        Ok(value)
    }
}

/// Keeps model prices current, and sums transcript usage once, shortly
/// after startup, so the first visit to the Usage page needn't wait for it.
pub async fn run() {
    let writer = async {
        match laravel::resolve::<Usage>().await {
            Ok(usage) => usage.drain_limits().await,
            Err(error) => tracing::debug!(%error, "usage is not available"),
        }
    };
    let warm = async {
        tokio::time::sleep(WARM_AFTER).await;
        match laravel::resolve::<Usage>().await {
            Ok(usage) => {
                if let Err(error) = usage.warm().await {
                    tracing::debug!(%error, "warming usage failed");
                }
            }
            Err(error) => tracing::debug!(%error, "usage is not available"),
        }
    };
    tokio::join!(prices::run(), alerts::run(), writer, warm);
}

async fn collect(reader: &Reader, since: &str, now: i64) -> laravel::Result<Cache> {
    // The marker first, so rows imported during the query mark it stale.
    let marker = reader.usage_marker().await.map_err(failed)?;
    let groups = reader.usage_groups(since).await.map_err(failed)?;
    Ok(Cache {
        since: since.to_owned(),
        marker,
        computed_at: now,
        groups,
    })
}

async fn project_names(ids: &[String]) -> laravel::Result<HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, String)> = db::connection(APP_READ)?
        .query("select id, name from projects where id in (select value from json_each(?))")
        .bind(serde_json::to_string(ids)?)
        .select_as::<(String, String)>()
        .await?;
    Ok(rows.into_iter().collect())
}

/// Backtested on five weeks of Codex weekly windows: the pace over the last
/// seventh of a window (a day of a week) predicted the reset figure best,
/// and no pace was reliable in a window's first quarter. The projected
/// figure, and when it reaches 100 if before the reset.
fn usage_pace(
    limit: &Observation,
    readings: &[(f64, String)],
    now: i64,
) -> Option<(f64, Option<i64>)> {
    let minutes = window_minutes(&limit.label)?;
    let reset = limit.resets_at.as_deref().and_then(parse_ms)?;
    if limit.used_percent >= 100.0 {
        return None;
    }
    let length = minutes * 60_000;
    let start = reset - length;
    // In milliseconds as JavaScript counts them: a seventh of a window isn't
    // a whole number.
    #[allow(clippy::cast_precision_loss, reason = "instants stay far below 2^53")]
    let (now_f, lookback) = (now as f64, length as f64 / 7.0);
    if now >= reset || now - start < length / 4 {
        return None;
    }
    // No reading for a whole lookback says nothing about the current pace.
    #[allow(clippy::cast_precision_loss, reason = "instants stay far below 2^53")]
    if parse_ms(&limit.observed_at).is_none_or(|observed| (now - observed) as f64 > lookback) {
        return None;
    }
    let from = now_f - lookback;
    let mut seen: Vec<(f64, i64)> = readings
        .iter()
        .chain(std::iter::once(&(
            limit.used_percent,
            limit.observed_at.clone(),
        )))
        .filter_map(|(used, at)| Some((*used, parse_ms(at)?)))
        .filter(|(_, at)| *at >= start && *at <= now)
        .collect();
    seen.sort_by_key(|(_, at)| *at);
    // Usage holds steady between readings, so the last one before the
    // lookback gives its starting figure. Without one, the earliest reading
    // will do if it covers enough of the lookback.
    #[allow(clippy::cast_precision_loss, reason = "instants stay far below 2^53")]
    let anchor = match seen.iter().rev().find(|(_, at)| *at as f64 <= from) {
        Some((used, _)) => (*used, from),
        None => seen.first().map(|(used, at)| (*used, *at as f64))?,
    };
    if now_f - anchor.1 < lookback / 2.0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss, reason = "instants stay far below 2^53")]
    let rate = ((limit.used_percent - anchor.0) / (now_f - anchor.1)).max(0.0);
    #[allow(clippy::cast_precision_loss, reason = "instants stay far below 2^53")]
    let projected = limit.used_percent + rate * (reset - now) as f64;
    if projected < 100.0 {
        return Some((projected, None));
    }
    let exhausts = now as f64 + (100.0 - limit.used_percent) / rate;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "an instant within the window"
    )]
    Some((100.0, Some(exhausts.trunc() as i64)))
}

fn window_minutes(label: &str) -> Option<i64> {
    if label.contains("5h") || label.contains("five_hour") {
        return Some(300);
    }
    if label.contains("Weekly") || label.contains("seven_day") {
        return Some(10_080);
    }
    let (digits, _) = label.split_once("m limit")?;
    let digits: String = digits
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

fn window_order(label: &str) -> u8 {
    if label.contains("5h") {
        0
    } else if label.contains("Weekly") {
        1
    } else {
        2
    }
}

fn processed(tokens: &UsageTokens) -> i64 {
    tokens.input_tokens + tokens.cache_write_tokens + tokens.output_tokens
}

/// List prices win: OpenCode reports $0 for models billed to a
/// subscription.
fn price_group(group: UsageGroup) -> Group {
    let (cost_usd, unpriced_tokens) = match prices::model_price(group.model.as_deref()) {
        Some(price) => (
            prices::api_cost(
                &price,
                &PricedTokens {
                    input: group.input_tokens,
                    cache_read: group.cache_read_tokens,
                    cache_write: group.cache_write_tokens,
                    cache_write_1h: group.cache_write_1h_tokens,
                    output: group.output_tokens,
                },
            ),
            0,
        ),
        None => match group.reported_cost {
            Some(cost) => (cost, 0),
            None => (
                0.0,
                group.input_tokens + group.cache_write_tokens + group.output_tokens,
            ),
        },
    };
    Group {
        day: group.day,
        provider: group.provider,
        model: group.model,
        project_id: group.project_id,
        tokens: UsageTokens {
            input_tokens: group.input_tokens,
            cache_read_tokens: group.cache_read_tokens,
            cache_write_tokens: group.cache_write_tokens,
            output_tokens: group.output_tokens,
            reasoning_tokens: group.reasoning_tokens,
            responses: group.responses,
            cost_usd,
            unpriced_tokens,
        },
    }
}

/// Sums by key, in the order keys first appear, with each key's first group.
fn sum_groups(groups: &[Group], key_of: impl Fn(&Group) -> String) -> Vec<(&Group, UsageTokens)> {
    let mut sums: Vec<(&Group, UsageTokens)> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for group in groups {
        let position = *positions.entry(key_of(group)).or_insert_with(|| {
            sums.push((group, UsageTokens::default()));
            sums.len() - 1
        });
        let tokens = &mut sums[position].1;
        tokens.input_tokens += group.tokens.input_tokens;
        tokens.cache_read_tokens += group.tokens.cache_read_tokens;
        tokens.cache_write_tokens += group.tokens.cache_write_tokens;
        tokens.output_tokens += group.tokens.output_tokens;
        tokens.reasoning_tokens += group.tokens.reasoning_tokens;
        tokens.responses += group.tokens.responses;
        tokens.cost_usd += group.tokens.cost_usd;
        tokens.unpriced_tokens += group.tokens.unpriced_tokens;
    }
    sums
}
