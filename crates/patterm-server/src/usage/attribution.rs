//! Shares each quota window's rises out to the threads whose usage caused
//! them, from history's per-response usage.

use std::collections::{HashMap, HashSet};

use patterm_history::{Reader, ThreadRow, UsageRow};
use patterm_protocol::usage::{
    PreviousWindow, QuotaAttribution, QuotaPoint, QuotaThread, QuotaThreadKind, QuotaWindowHistory,
};

use super::prices::{self, ModelPrice, PricedTokens};
use super::time::{iso_ms, parse_ms};
use crate::database::Database;
use crate::error::{AppError, AppResult};

const TOP_THREADS: usize = 6;
/// Sessions report quota out of order, and a session can repeat a figure
/// several points old. A reset, such as a banked one, falls to half the
/// highest figure or less and stays there.
const RESET_DROP: f64 = 2.5;
const RESET_SETTLE_MS: i64 = 60 * 60_000;
/// A rise whose interval holds less than this share of the usage a point
/// normally takes, such as one seconds after the rise before it, is shared
/// across the usage just before and after it instead.
const MIN_INTERVAL_SHARE: f64 = 0.1;
const BORROW_BEFORE_MS: i64 = 15 * 60_000;
const BORROW_AFTER_MS: i64 = 2 * 60_000;
const HOUR_MS: i64 = 60 * 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PoolKind {
    Codex,
    Claude,
    AgyGemini,
    AgyOther,
}

/// Where a window's usage comes from. Quotas are account-wide, so these are
/// assumptions: OpenCode's GPT models are taken to use the same ChatGPT
/// account as Codex, and Antigravity's usage without a model is taken to be
/// Gemini.
#[derive(Clone, Copy, Debug)]
pub struct Pool {
    pub name: &'static str,
    pub providers: &'static [&'static str],
    kind: PoolKind,
}

impl Pool {
    fn counts(&self, provider: &str, model: Option<&str>) -> bool {
        match self.kind {
            PoolKind::Codex => {
                provider == "codex" || model.is_some_and(|model| model.starts_with("gpt-"))
            }
            PoolKind::Claude => true,
            PoolKind::AgyGemini => model.is_none_or(|model| model.starts_with("gemini")),
            PoolKind::AgyOther => {
                model.is_some_and(|model| model.starts_with("claude") || model.starts_with("gpt"))
            }
        }
    }
}

pub fn quota_pool(harness: &str, label: &str) -> Option<Pool> {
    let plain = label == "Weekly limit" || label == "5h limit";
    let (name, providers, kind): (_, &'static [&'static str], _) = match harness {
        "codex" if plain => (
            "Codex, and GPT models in OpenCode",
            &["codex", "opencode"],
            PoolKind::Codex,
        ),
        "claude" if plain => ("Claude Code", &["claude"], PoolKind::Claude),
        "agy" if label.starts_with("Gemini Models") => {
            ("Antigravity Gemini models", &["agy"], PoolKind::AgyGemini)
        }
        "agy" if label.starts_with("Claude and GPT models") => (
            "Antigravity Claude and GPT models",
            &["agy"],
            PoolKind::AgyOther,
        ),
        _ => return None,
    };
    Some(Pool {
        name,
        providers,
        kind,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub used_percent: f64,
    pub at: i64,
}

/// Readings must be sorted by time.
fn is_reset(readings: &[Reading], index: usize, highest: f64) -> bool {
    let reading = readings[index];
    if reading.used_percent > highest / 2.0 || reading.used_percent >= highest - RESET_DROP {
        return false;
    }
    !readings[index + 1..]
        .iter()
        .take_while(|next| next.at <= reading.at + RESET_SETTLE_MS)
        .any(|next| next.used_percent >= highest - RESET_DROP)
}

/// The running highest reading from a window's start, one point per rise.
/// A reset within the range starts again from the reading after the drop.
pub fn window_points(readings: &[Reading], start: i64, end: i64) -> Vec<Reading> {
    let mut points = vec![Reading {
        used_percent: 0.0,
        at: start,
    }];
    let mut highest = 0.0;
    for (index, reading) in readings.iter().enumerate() {
        if reading.at < start || reading.at > end {
            continue;
        }
        if reading.used_percent > highest || is_reset(readings, index, highest) {
            highest = reading.used_percent;
            points.push(*reading);
        }
    }
    points
}

/// The previous window ends where this one starts, and starts a window's
/// length before, or at a reset within that span.
pub fn previous_window_start(readings: &[Reading], start: i64, length: i64) -> i64 {
    let mut from = start - length;
    let mut highest: f64 = 0.0;
    for (index, reading) in readings.iter().enumerate() {
        if reading.at < start - length || reading.at >= start {
            continue;
        }
        if is_reset(readings, index, highest) {
            from = reading.at;
            highest = reading.used_percent;
        } else {
            highest = highest.max(reading.used_percent);
        }
    }
    from
}

/// Who a share goes to: a thread's root conversation, or usage outside
/// Patterm's history.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Owner {
    Thread(String),
    Unseen,
}

#[derive(Clone, Debug)]
pub struct WeightedUsage {
    at: i64,
    root: String,
    weight: f64,
    /// Whether the model has an API price, rather than a typical price
    /// shape.
    priced: bool,
}

/// Shares in the order their owners first appeared.
#[derive(Clone, Debug, Default)]
struct Shares {
    order: Vec<Owner>,
    values: HashMap<Owner, f64>,
}

impl Shares {
    fn add(&mut self, owner: &Owner, share: f64) {
        match self.values.get_mut(owner) {
            Some(value) => *value += share,
            None => {
                self.order.push(owner.clone());
                self.values.insert(owner.clone(), share);
            }
        }
    }

    fn get(&self, owner: &Owner) -> f64 {
        self.values.get(owner).copied().unwrap_or(0.0)
    }

    fn iter(&self) -> impl Iterator<Item = (&Owner, f64)> {
        self.order
            .iter()
            .map(|owner| (owner, self.values.get(owner).copied().unwrap_or(0.0)))
    }
}

#[derive(Debug, Default)]
struct Allocation {
    totals: Shares,
    steps: Vec<Shares>,
    /// Shares of usage from `since` on, by when the usage happened rather
    /// than when a reading caught up with it.
    recent: Shares,
    /// Points shared to usage whose model has an API price.
    priced_points: f64,
}

/// Shares each rise across the usage since the rise before it, weighted by
/// API price, so the shares add up to the observed figure. A rise with too
/// little usage behind it, such as one seconds after another, is shared
/// across the usage around the rise itself rather than splitting noise. With
/// no usage near it, the rise is unseen: usage outside Patterm's history.
fn allocate(points: &[Reading], usage: &[WeightedUsage], since: i64) -> Allocation {
    let mut sorted = usage.to_vec();
    sorted.sort_by_key(|row| row.at);
    let weight_of = |rows: &[&WeightedUsage]| rows.iter().map(|row| row.weight).sum::<f64>();
    let mut intervals: Vec<(f64, Vec<&WeightedUsage>)> = Vec::new();
    let mut index = 0;
    for step in 1..points.len() {
        let mut rows = Vec::new();
        while index < sorted.len() && sorted[index].at <= points[step].at {
            let row = &sorted[index];
            index += 1;
            if row.at > points[step - 1].at {
                rows.push(row);
            }
        }
        // After a reset the reading itself is the new baseline, not a rise.
        let delta = (points[step].used_percent - points[step - 1].used_percent).max(0.0);
        intervals.push((delta, rows));
    }
    let total_delta: f64 = intervals.iter().map(|(delta, _)| delta).sum();
    let per_point = if total_delta == 0.0 {
        0.0
    } else {
        intervals
            .iter()
            .map(|(_, rows)| weight_of(rows))
            .sum::<f64>()
            / total_delta
    };
    let mut result = Allocation::default();
    for (position, (delta, interval_rows)) in intervals.iter().enumerate() {
        let mut shares = Shares::default();
        if *delta == 0.0 {
            result.steps.push(shares);
            continue;
        }
        let mut rows = interval_rows.clone();
        let mut weight = weight_of(&rows);
        if weight < delta * per_point * MIN_INTERVAL_SHARE {
            let at = points[position + 1].at;
            rows = sorted
                .iter()
                .filter(|row| row.at > at - BORROW_BEFORE_MS && row.at <= at + BORROW_AFTER_MS)
                .collect();
            weight = weight_of(&rows);
        }
        if weight == 0.0 {
            shares.add(&Owner::Unseen, *delta);
            result.totals.add(&Owner::Unseen, *delta);
            result.steps.push(shares);
            continue;
        }
        for row in rows {
            let share = delta * row.weight / weight;
            let owner = Owner::Thread(row.root.clone());
            shares.add(&owner, share);
            result.totals.add(&owner, share);
            if row.at >= since {
                result.recent.add(&owner, share);
            }
            if row.priced {
                result.priced_points += share;
            }
        }
        result.steps.push(shares);
    }
    result
}

fn tokens(row: &UsageRow) -> PricedTokens {
    PricedTokens {
        input: row.input_tokens,
        cache_read: row.cache_read_tokens,
        cache_write: row.cache_write_tokens,
        cache_write_1h: row.cache_write_1h_tokens,
        output: row.output_tokens,
    }
}

/// The weight a response's tokens carry: their API price, or a typical
/// price shape for models without one.
fn usage_weight(tokens: &PricedTokens, price: Option<&ModelPrice>) -> f64 {
    match price {
        Some(price) => prices::api_cost(price, tokens),
        None => {
            (tokens.input as f64
                + 0.1 * tokens.cache_read as f64
                + 1.25 * tokens.cache_write as f64
                + 8.0 * tokens.output as f64)
                / 1_000_000.0
        }
    }
}

fn failed(error: patterm_history::Error) -> AppError {
    AppError::msg(error.to_string())
}

/// The window a history is for.
pub struct WindowKey<'a> {
    pub harness: &'a str,
    pub label: &'a str,
    pub resets_at: Option<&'a str>,
    pub expired: bool,
}

/// History for a live window whose length is known.
pub async fn window_history(
    db: &Database,
    reader: Option<&Reader>,
    limit: &WindowKey<'_>,
    readings: &[(f64, String)],
    length_minutes: Option<i64>,
    now: i64,
    detail: bool,
) -> AppResult<Option<QuotaWindowHistory>> {
    let (Some(length_minutes), Some(resets_at), false) =
        (length_minutes, limit.resets_at, limit.expired)
    else {
        return Ok(None);
    };
    let length = length_minutes * 60_000;
    let Some(start) = parse_ms(resets_at).map(|reset| reset - length) else {
        return Ok(None);
    };
    if start > now || now - start > length {
        return Ok(None);
    }
    let mut sorted: Vec<Reading> = readings
        .iter()
        .filter_map(|(used_percent, observed_at)| {
            Some(Reading {
                used_percent: *used_percent,
                at: parse_ms(observed_at)?,
            })
        })
        .collect();
    sorted.sort_by_key(|reading| reading.at);
    let points = window_points(&sorted, start, now);
    let iso = |list: &[Reading]| -> Vec<QuotaPoint> {
        list.iter()
            .map(|point| QuotaPoint {
                at: iso_ms(point.at),
                used_percent: point.used_percent,
            })
            .collect()
    };
    let from = previous_window_start(&sorted, start, length);
    let earlier = window_points(&sorted, from, start - 1);
    let previous = (detail && earlier.len() > 1).then(|| PreviousWindow {
        start: iso_ms(from),
        end: iso_ms(start),
        points: iso(&earlier),
    });
    let previous_peak = (earlier.len() > 1).then(|| {
        earlier
            .iter()
            .map(|point| point.used_percent)
            .fold(f64::NEG_INFINITY, f64::max)
    });
    let pool = quota_pool(limit.harness, limit.label);
    let mut attribution = None;
    let mut value_per_point_usd = None;
    if let (Some(reader), Some(pool)) = (reader, pool) {
        let found = attribute(db, reader, &pool, &points, now, detail).await?;
        let before = if earlier.len() > 1 {
            Some(value(reader, &pool, &earlier, start).await?)
        } else {
            None
        };
        let value = found.value_usd + before.map_or(0.0, |(value, _)| value);
        let priced_points = found.value_points + before.map_or(0.0, |(_, points)| points);
        // A few points say little about what the next ones are worth.
        if priced_points >= 5.0 && value > 0.0 {
            value_per_point_usd = Some(value / priced_points);
        }
        attribution = Some(found);
    }
    Ok(Some(QuotaWindowHistory {
        start: iso_ms(start),
        length_minutes,
        points: iso(&points),
        previous,
        previous_peak,
        attribution,
        value_per_point_usd,
    }))
}

/// One row per response: every caller sums them.
async fn buckets(
    reader: &Reader,
    pool: &Pool,
    from: i64,
    to: i64,
) -> AppResult<Vec<UsageRow>> {
    Ok(reader
        .usage_rows(pool.providers, &iso_ms(from), &iso_ms(to))
        .await
        .map_err(failed)?
        .into_iter()
        .filter(|row| pool.counts(&row.provider, row.model.as_deref()))
        .collect())
}

/// What an earlier window's usage cost at API prices, and the points priced
/// usage accounts for. Which thread used it doesn't matter here.
async fn value(
    reader: &Reader,
    pool: &Pool,
    points: &[Reading],
    end: i64,
) -> AppResult<(f64, f64)> {
    let last_rise = points.last().map_or(end, |point| point.at);
    let first = points.first().map_or(end, |point| point.at);
    let mut value_usd = 0.0;
    let mut weighted = Vec::new();
    for bucket in buckets(reader, pool, first, end).await? {
        if prices::is_free_model(bucket.model.as_deref()) {
            continue;
        }
        let Some(at) = parse_ms(&bucket.occurred_at) else {
            continue;
        };
        let price = prices::model_price(bucket.model.as_deref());
        let tokens = tokens(&bucket);
        if let Some(price) = &price
            && at <= last_rise
        {
            value_usd += prices::api_cost(price, &tokens);
        }
        weighted.push(WeightedUsage {
            at,
            root: bucket.conversation_id,
            weight: usage_weight(&tokens, price.as_ref()),
            priced: price.is_some(),
        });
    }
    Ok((
        value_usd,
        allocate(points, &weighted, i64::MAX).priced_points,
    ))
}

#[derive(Debug)]
struct Stat {
    cost_usd: f64,
    responses: i64,
    free_responses: i64,
    first: Option<i64>,
    last: Option<i64>,
}

async fn attribute(
    db: &Database,
    reader: &Reader,
    pool: &Pool,
    points: &[Reading],
    now: i64,
    detail: bool,
) -> AppResult<QuotaAttribution> {
    let first = points.first().map_or(now, |point| point.at);
    let last_rise = points.last().map_or(now, |point| point.at);
    let buckets = buckets(reader, pool, first, now).await?;
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for bucket in &buckets {
        if seen.insert(bucket.conversation_id.as_str()) {
            ids.push(bucket.conversation_id.clone());
        }
    }
    let roots = roots(reader, &ids).await?;
    let mut weighted = Vec::new();
    let mut stats: HashMap<String, Stat> = HashMap::new();
    let mut value_usd = 0.0;
    for bucket in &buckets {
        let root = roots
            .get(&bucket.conversation_id)
            .map_or_else(|| bucket.conversation_id.clone(), |row| row.id.clone());
        // A response and the quota reading it brought share a timestamp, so
        // usage at a rise's own time counts towards that rise.
        let at = parse_ms(&bucket.occurred_at);
        let stat = stats.entry(root.clone()).or_insert(Stat {
            cost_usd: 0.0,
            responses: 0,
            free_responses: 0,
            first: None,
            last: None,
        });
        // Free checks use no quota, so they don't count as the thread running.
        if prices::is_free_model(bucket.model.as_deref()) {
            stat.free_responses += 1;
            continue;
        }
        let Some(at) = at else {
            continue;
        };
        stat.first = Some(stat.first.map_or(at, |first| first.min(at)));
        stat.last = Some(stat.last.map_or(at, |last| last.max(at)));
        let price = prices::model_price(bucket.model.as_deref());
        let tokens = tokens(bucket);
        let cost = price
            .as_ref()
            .map_or(0.0, |price| prices::api_cost(price, &tokens));
        stat.cost_usd += cost;
        stat.responses += 1;
        if at <= last_rise {
            value_usd += cost;
        }
        weighted.push(WeightedUsage {
            at,
            root,
            weight: usage_weight(&tokens, price.as_ref()),
            priced: price.is_some(),
        });
    }
    let hour_ago = now - HOUR_MS;
    let Allocation {
        totals,
        steps,
        recent,
        priced_points,
    } = allocate(points, &weighted, hour_ago);
    let unseen_percent = totals.get(&Owner::Unseen);
    let mut ranked: Vec<(String, f64)> = totals
        .iter()
        .filter_map(|(owner, percent)| match owner {
            Owner::Thread(id) => Some((id.clone(), percent)),
            Owner::Unseen => None,
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    // The biggest threads, plus any that used quota in the last hour, which
    // is what a runaway alert looks for.
    let (top, rest): (Vec<_>, Vec<_>) =
        ranked
            .iter()
            .enumerate()
            .partition(|(position, (id, percent))| {
                *percent >= 0.05
                    && (*position < TOP_THREADS
                        || stats
                            .get(id)
                            .and_then(|stat| stat.last)
                            .is_some_and(|last| last >= hour_ago))
            });
    let top_ids: Vec<String> = top.iter().map(|(_, (id, _))| id.clone()).collect();
    let labels = labels(db, reader, &top_ids, &roots).await?;
    let threads: Vec<QuotaThread> = top
        .iter()
        .map(|(_, (id, percent))| {
            let stat = stats.get(id);
            let label = labels.get(id);
            QuotaThread {
                conversation_id: id.clone(),
                project_id: label.and_then(|label| label.project_id.clone()),
                title: label.and_then(|label| label.title.clone()),
                provider: label
                    .map_or_else(|| "unknown".to_owned(), |label| label.provider.clone()),
                kind: label.and_then(|label| label.kind),
                kind_name: label.and_then(|label| label.kind_name.clone()),
                percent: *percent,
                cost_usd: stat.map_or(0.0, |stat| stat.cost_usd),
                responses: stat.map_or(0, |stat| stat.responses),
                free_responses: stat.map_or(0, |stat| stat.free_responses),
                last_hour_percent: recent.get(&Owner::Thread(id.clone())),
                first_used_at: stat.and_then(|stat| stat.first).map(iso_ms),
                last_used_at: stat.and_then(|stat| stat.last).map(iso_ms),
            }
        })
        .collect();
    let attributed_percent =
        ranked.iter().map(|(_, percent)| percent).sum::<f64>() + unseen_percent;
    let cumulative = detail.then(|| {
        let positions: HashMap<&str, usize> = threads
            .iter()
            .enumerate()
            .map(|(position, thread)| (thread.conversation_id.as_str(), position))
            .collect();
        let mut running = vec![0.0; threads.len() + 2];
        let mut cumulative = vec![running.clone()];
        for shares in &steps {
            for (owner, share) in shares.iter() {
                let position = match owner {
                    Owner::Unseen => threads.len() + 1,
                    Owner::Thread(id) => {
                        positions.get(id.as_str()).copied().unwrap_or(threads.len())
                    }
                };
                running[position] += share;
            }
            cumulative.push(
                running
                    .iter()
                    .map(|value| (value * 100.0).round() / 100.0)
                    .collect(),
            );
        }
        cumulative
    });
    Ok(QuotaAttribution {
        pool: pool.name.to_owned(),
        threads,
        other_percent: rest.iter().map(|(_, (_, percent))| percent).sum(),
        other_threads: i64::try_from(rest.len()).unwrap_or(i64::MAX),
        unseen_percent,
        attributed_percent,
        value_usd,
        value_points: priced_points,
        cumulative,
    })
}

/// Each conversation's root: Codex subagents and reviews name their parent
/// thread, OpenCode subagents their parent session, and Claude sessions run
/// through OpenCode count with the OpenCode conversation.
async fn roots(reader: &Reader, ids: &[String]) -> AppResult<HashMap<String, ThreadRow>> {
    let mut by_id: HashMap<String, ThreadRow> = HashMap::new();
    let mut native: HashMap<(String, String), Option<String>> = HashMap::new();
    let remember = |row: ThreadRow,
                    by_id: &mut HashMap<String, ThreadRow>,
                    native: &mut HashMap<(String, String), Option<String>>| {
        if let Some(external) = &row.provider_conversation_id {
            native.insert(
                (row.provider.clone(), external.clone()),
                Some(row.id.clone()),
            );
        }
        by_id.insert(row.id.clone(), row);
    };
    for chunk in ids.chunks(500) {
        for row in reader.thread_rows(chunk).await.map_err(failed)? {
            remember(row, &mut by_id, &mut native);
        }
    }
    let mut roots = HashMap::new();
    for id in ids {
        let Some(mut current) = by_id.get(id).cloned() else {
            continue;
        };
        let mut seen = HashSet::from([current.id.clone()]);
        loop {
            let parent = if let Some(parent_id) = &current.parent_id {
                let key = (current.provider.clone(), parent_id.clone());
                if !native.contains_key(&key) {
                    match reader
                        .thread_by_native_id(&current.provider, parent_id)
                        .await
                        .map_err(failed)?
                    {
                        Some(row) => remember(row, &mut by_id, &mut native),
                        None => {
                            native.insert(key.clone(), None);
                        }
                    }
                }
                native
                    .get(&key)
                    .cloned()
                    .flatten()
                    .and_then(|id| by_id.get(&id).cloned())
            } else if let (true, Some(claude_id)) = (
                current.provider == "claude",
                current.provider_conversation_id.as_deref(),
            ) {
                match reader
                    .opencode_conversation_for_claude(claude_id)
                    .await
                    .map_err(failed)?
                {
                    Some(linked) => {
                        if !by_id.contains_key(&linked)
                            && let Some(row) = reader
                                .thread_rows(std::slice::from_ref(&linked))
                                .await
                                .map_err(failed)?
                                .into_iter()
                                .next()
                        {
                            remember(row, &mut by_id, &mut native);
                        }
                        by_id.get(&linked).cloned()
                    }
                    None => None,
                }
            } else {
                None
            };
            match parent {
                Some(parent) if seen.insert(parent.id.clone()) => current = parent,
                _ => break,
            }
        }
        roots.insert(id.clone(), current);
    }
    Ok(roots)
}

struct Label {
    project_id: Option<String>,
    title: Option<String>,
    provider: String,
    kind: Option<QuotaThreadKind>,
    kind_name: Option<String>,
}

#[derive(sqlx::FromRow)]
struct SessionLabel {
    id: String,
    title: Option<String>,
    role: String,
    bot_id: Option<String>,
    routine: Option<String>,
}

async fn labels(
    db: &Database,
    reader: &Reader,
    ids: &[String],
    roots: &HashMap<String, ThreadRow>,
) -> AppResult<HashMap<String, Label>> {
    let mut rows: HashMap<String, ThreadRow> = roots
        .values()
        .map(|root| (root.id.clone(), root.clone()))
        .collect();
    let missing: Vec<String> = ids
        .iter()
        .filter(|id| !rows.contains_key(*id))
        .cloned()
        .collect();
    for row in reader.thread_rows(&missing).await.map_err(failed)? {
        rows.insert(row.id.clone(), row);
    }
    let mut session_ids: Vec<String> = ids
        .iter()
        .filter_map(|id| rows.get(id)?.session_id.clone())
        .collect();
    session_ids.sort();
    session_ids.dedup();
    let sessions = session_labels(db, &session_ids).await?;
    let bots = if sessions.is_empty() {
        HashMap::new()
    } else {
        super::bot_names(db).await?
    };
    Ok(ids
        .iter()
        .map(|id| {
            let row = rows.get(id);
            let session = row
                .and_then(|row| row.session_id.as_deref())
                .and_then(|session_id| sessions.get(session_id));
            let kind = session.and_then(|session| {
                if session.routine.is_some() || session.role == "routine" {
                    Some(QuotaThreadKind::Routine)
                } else if session.role == "assistant"
                    || session.bot_id.as_deref() == Some("assistant")
                {
                    Some(QuotaThreadKind::Assistant)
                } else if session.bot_id.is_some() {
                    Some(QuotaThreadKind::Bot)
                } else {
                    None
                }
            });
            let kind_name = match kind {
                Some(QuotaThreadKind::Routine) => {
                    session.and_then(|session| session.routine.clone())
                }
                Some(QuotaThreadKind::Bot) => session
                    .and_then(|session| session.bot_id.as_deref())
                    .and_then(|bot| bots.get(bot).cloned()),
                Some(QuotaThreadKind::Assistant) => Some(
                    bots.get("assistant")
                        .cloned()
                        .unwrap_or_else(|| "Assistant".to_owned()),
                ),
                None => None,
            };
            (
                id.clone(),
                Label {
                    project_id: row.and_then(|row| row.project_id.clone()),
                    title: session
                        .and_then(|session| session.title.clone())
                        .or_else(|| row.and_then(|row| row.title.clone())),
                    provider: row.map_or_else(|| "unknown".to_owned(), |row| row.provider.clone()),
                    kind,
                    kind_name,
                },
            )
        })
        .collect())
}

/// Sessions' titles and roles, with the routine each ran for once routines
/// exist in app.db.
async fn session_labels(
    db: &Database,
    ids: &[String],
) -> AppResult<HashMap<String, SessionLabel>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let routines: Option<i64> = sqlx::query_scalar(
        "select 1 from sqlite_master where type = 'table' and name = 'routine_runs'",
    )
    .fetch_optional(db.read())
    .await?;
    let routine = if routines.is_some() {
        "(select routines.name from routine_runs join routines on routines.id = routine_runs.routine_id
          where routine_runs.session_id = sessions.id limit 1)"
    } else {
        "null"
    };
    let sql = format!(
        "select id, title, session_role as role, bot_id, {routine} as routine
         from sessions where id in (select value from json_each(?))"
    );
    let found: Vec<SessionLabel> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(serde_json::to_string(ids)?)
        .fetch_all(db.read())
        .await?;
    Ok(found
        .into_iter()
        .map(|session| (session.id.clone(), session))
        .collect())
}
