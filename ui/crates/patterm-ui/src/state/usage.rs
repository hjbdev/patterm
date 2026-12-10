//! Usage & quotas (`UsagePage.vue`, `QuotaCard.vue`, `UsageDailyChart.vue`).
//!
//! Live mode reads `GET /api/usage?days=N`; demo mode builds a deterministic summary
//! locally. Fixtures exist only in [`UsageUiState::demo`].

use patterm_protocol::usage::{
    PlanHarness, UsageDay, UsageLimit, UsageModel, UsagePlanValue, UsageProject, UsageSkill,
    UsageSummary, UsageTokens,
};
use serde_json::Value;

use super::routines::{DEMO_NOW, format_iso, now_secs, parse_iso};
use super::{AppState, ConnState};
use crate::net::NetCommand;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsagePeriod {
    Week,
    Month,
    All,
}

impl UsagePeriod {
    pub const ALL: [Self; 3] = [Self::Week, Self::Month, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::Week => "7d",
            Self::Month => "30d",
            Self::All => "All",
        }
    }

    /// The server keeps up to 90 days of usage, so "All" is its longest range.
    pub fn days(self) -> u32 {
        match self {
            Self::Week => 7,
            Self::Month => 30,
            Self::All => 90,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageMetric {
    Tokens,
    Cost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageBreakdown {
    Models,
    Projects,
}

pub struct UsageUiState {
    pub summary: Option<UsageSummary>,
    pub period: UsagePeriod,
    pub metric: UsageMetric,
    pub breakdown: UsageBreakdown,
    pub loading: bool,
    pub error: Option<String>,
    pub loaded_days: Option<u32>,
    pub hovered_day: Option<usize>,
    /// Fixed demo clock; `None` reads the system clock.
    pub clock: Option<i64>,
}

impl UsageUiState {
    pub fn live() -> Self {
        Self {
            summary: None,
            period: UsagePeriod::Month,
            metric: UsageMetric::Tokens,
            breakdown: UsageBreakdown::Models,
            loading: false,
            error: None,
            loaded_days: None,
            hovered_day: None,
            clock: None,
        }
    }

    pub fn demo() -> Self {
        let period = UsagePeriod::Month;
        Self {
            summary: Some(demo_summary(period.days())),
            loaded_days: Some(period.days()),
            clock: Some(DEMO_NOW),
            ..Self::live()
        }
    }

    pub fn reset_for_live(&mut self) {
        *self = Self::live();
    }

    pub fn now(&self) -> i64 {
        self.clock.unwrap_or_else(now_secs)
    }
}

impl Default for UsageUiState {
    fn default() -> Self {
        Self::live()
    }
}

/// One harness's quota windows (`quotaGroups` in `lib/usage.ts`, without pools).
pub struct QuotaGroup<'a> {
    pub harness: &'a str,
    pub windows: Vec<&'a UsageLimit>,
    pub plan: Option<&'a UsagePlanValue>,
}

pub fn quota_groups(summary: &UsageSummary) -> Vec<QuotaGroup<'_>> {
    let mut groups: Vec<QuotaGroup<'_>> = Vec::new();
    for limit in &summary.limits {
        if let Some(g) = groups.iter_mut().find(|g| g.harness == limit.harness) {
            g.windows.push(limit);
        } else {
            groups.push(QuotaGroup {
                harness: &limit.harness,
                windows: vec![limit],
                plan: summary
                    .plans
                    .iter()
                    .find(|p| p.harness.as_str() == limit.harness),
            });
        }
    }
    groups
}

/// `processedTokens`: input + cache writes + output (cache reads excluded).
pub fn processed_tokens(t: &UsageTokens) -> i64 {
    t.input_tokens + t.cache_write_tokens + t.output_tokens
}

/// `compactTokens` from `lib/integratedUsage.ts`.
pub fn compact_tokens(value: i64) -> String {
    let v = value as f64;
    if value >= 1_000_000_000 {
        format!("{:.*}B", usize::from(value < 10_000_000_000), v / 1e9)
    } else if value >= 1_000_000 {
        format!("{:.*}M", usize::from(value < 10_000_000), v / 1e6)
    } else if value >= 1_000 {
        format!("{}k", (v / 1e3).round() as i64)
    } else {
        value.to_string()
    }
}

pub fn format_usd(value: f64) -> String {
    if value >= 1_000.0 {
        let whole = value.round() as i64;
        let s = whole.to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        format!("${out}")
    } else {
        format!("${value:.2}")
    }
}

/// `"2h 14m"`, `"3d 4h"`, `"12m"` until `iso`, or `None` once passed.
pub fn until_label(iso: &str, now: i64) -> Option<String> {
    let secs = parse_iso(iso)? - now;
    if secs <= 0 {
        return None;
    }
    let (d, h, m) = (secs / 86_400, (secs / 3600) % 24, (secs / 60) % 60);
    Some(if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 && m == 0 {
        format!("{h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{}m", m.max(1))
    })
}

/// The chart's per-day totals for the chosen metric.
pub fn daily_totals(summary: &UsageSummary, metric: UsageMetric) -> Vec<(String, f64)> {
    summary
        .day_keys
        .iter()
        .map(|day| {
            let total = summary
                .daily
                .iter()
                .filter(|row| &row.day == day)
                .map(|row| match metric {
                    UsageMetric::Tokens => processed_tokens(&row.tokens) as f64,
                    UsageMetric::Cost => row.tokens.cost_usd,
                })
                .sum();
            (day.clone(), total)
        })
        .collect()
}

/// Three "nice" axis ticks covering `max` (`niceTicks` in `UsageDailyChart.vue`).
pub fn nice_ticks(max: f64) -> [f64; 3] {
    let rough = (max / 3.0).max(1e-9);
    let power = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|f| f * power)
        .find(|c| *c >= rough)
        .unwrap_or(rough);
    [step, step * 2.0, step * 3.0]
}

pub fn format_metric(value: f64, metric: UsageMetric) -> String {
    match metric {
        UsageMetric::Tokens => compact_tokens(value.round() as i64),
        UsageMetric::Cost => format_usd(value),
    }
}

/// `"Wed 10 Dec"` from a `YYYY-MM-DD` key.
pub fn day_label(day: &str, with_weekday: bool) -> String {
    let Some(epoch) = parse_iso(&format!("{day}T00:00:00Z")) else {
        return day.to_owned();
    };
    let when = super::routines::format_when(epoch - super::routines::local_offset_secs());
    // `format_when` gives "Wed 10 Dec 00:00"; drop the time (and weekday if asked).
    let mut parts: Vec<&str> = when.split(' ').collect();
    parts.pop();
    if !with_weekday {
        parts.remove(0);
    }
    parts.join(" ")
}

impl AppState {
    pub fn ensure_usage_loaded(&mut self) {
        let days = self.usage.period.days();
        if self.conn == ConnState::Demo {
            if self.usage.loaded_days != Some(days) {
                self.usage.summary = Some(demo_summary(days));
                self.usage.loaded_days = Some(days);
                self.usage.hovered_day = None;
            }
            return;
        }
        if self.conn != ConnState::Live || self.usage.loading || self.usage.loaded_days == Some(days)
        {
            return;
        }
        self.request_usage(days);
    }

    pub fn refresh_usage(&mut self) {
        let days = self.usage.period.days();
        if self.conn == ConnState::Live {
            self.request_usage(days);
        } else if self.conn == ConnState::Demo {
            self.usage.loaded_days = None;
            self.ensure_usage_loaded();
        }
    }

    fn request_usage(&mut self, days: u32) {
        let Some(net) = &self.net else { return };
        self.usage.loading = true;
        net.send(NetCommand::HttpGet {
            id: format!("usage:{days}"),
            path: format!("/api/usage?days={days}"),
        });
    }

    pub fn set_usage_period(&mut self, period: UsagePeriod) {
        if self.usage.period != period {
            self.usage.period = period;
            self.usage.hovered_day = None;
            self.ensure_usage_loaded();
        }
    }

    pub fn on_usage_reply(&mut self, id: &str, ok: bool, result: Option<Value>, error: Option<String>) {
        if self.conn != ConnState::Live {
            return;
        }
        self.usage.loading = false;
        let days = id.strip_prefix("usage:").and_then(|d| d.parse::<u32>().ok());
        // A reply for a range the user has already left is dropped.
        if days != Some(self.usage.period.days()) {
            self.ensure_usage_loaded();
            return;
        }
        match result.filter(|_| ok).map(serde_json::from_value::<UsageSummary>) {
            Some(Ok(summary)) => {
                self.usage.summary = Some(summary);
                self.usage.loaded_days = days;
                self.usage.error = None;
                self.usage.hovered_day = None;
            }
            Some(Err(e)) => self.usage.error = Some(format!("Bad usage reply: {e}")),
            None => self.usage.error = Some(error.unwrap_or_else(|| "Usage unavailable".into())),
        }
    }

    /// Running agent sessions and routine runs, for the summary strip.
    pub fn active_work_counts(&self) -> (usize, usize) {
        let sessions = self.sessions.iter().filter(|s| s.status == "running").count();
        let runs = self
            .routines
            .routines
            .iter()
            .filter(|r| {
                r.last_run
                    .as_ref()
                    .is_some_and(|run| run.status == patterm_protocol::routines::RoutineRunStatus::Running)
            })
            .count();
        (sessions, runs)
    }
}

// ---------------------------------------------------------------------------
// Demo fixtures (only reachable from `UsageUiState::demo` / demo mode)
// ---------------------------------------------------------------------------

fn tokens(input: i64, output: i64, cache_read: i64, cache_write: i64, cost: f64) -> UsageTokens {
    UsageTokens {
        input_tokens: input,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        output_tokens: output,
        reasoning_tokens: output / 5,
        responses: (input + output) / 9_000 + 1,
        cost_usd: cost,
        unpriced_tokens: 0,
    }
}

fn sum_tokens<'a>(rows: impl Iterator<Item = &'a UsageTokens>) -> UsageTokens {
    let mut t = UsageTokens::default();
    for r in rows {
        t.input_tokens += r.input_tokens;
        t.cache_read_tokens += r.cache_read_tokens;
        t.cache_write_tokens += r.cache_write_tokens;
        t.output_tokens += r.output_tokens;
        t.reasoning_tokens += r.reasoning_tokens;
        t.responses += r.responses;
        t.cost_usd += r.cost_usd;
        t.unpriced_tokens += r.unpriced_tokens;
    }
    t
}

/// Deterministic usage for the last `days` days ending on the demo clock's date.
pub fn demo_summary(days: u32) -> UsageSummary {
    let today = DEMO_NOW.div_euclid(86_400);
    let day_keys: Vec<String> = (0..i64::from(days))
        .rev()
        .map(|back| format_iso((today - back) * 86_400)[..10].to_owned())
        .collect();

    let mut daily = Vec::new();
    for (i, day) in day_keys.iter().enumerate() {
        let idx = i as i64 + 90 - i64::from(days);
        let weekday = (today - (i64::from(days) - 1 - i as i64) + 4).rem_euclid(7);
        let weekend = weekday == 0 || weekday == 6;
        let wave = ((idx * 37 + 11) % 23) as f64 / 23.0;
        let scale = if weekend { 0.25 } else { 0.6 + wave * 0.9 };
        for (provider, base, price) in [("claude", 2_400_000.0, 9.5), ("codex", 1_100_000.0, 4.2)] {
            let input = (base * scale * 0.62) as i64;
            let output = (base * scale * 0.08) as i64;
            let cache_write = (base * scale * 0.30) as i64;
            let cache_read = (base * scale * 4.0) as i64;
            let cost = price * scale;
            daily.push(UsageDay {
                day: day.clone(),
                provider: provider.into(),
                tokens: tokens(input, output, cache_read, cache_write, cost),
            });
        }
        if idx % 3 == 0 {
            daily.push(UsageDay {
                day: day.clone(),
                provider: "opencode".into(),
                tokens: tokens(180_000, 22_000, 400_000, 40_000, 0.8),
            });
        }
    }

    let totals = sum_tokens(daily.iter().map(|d| &d.tokens));
    let share = |t: &UsageTokens, f: f64| UsageTokens {
        input_tokens: (t.input_tokens as f64 * f) as i64,
        cache_read_tokens: (t.cache_read_tokens as f64 * f) as i64,
        cache_write_tokens: (t.cache_write_tokens as f64 * f) as i64,
        output_tokens: (t.output_tokens as f64 * f) as i64,
        reasoning_tokens: (t.reasoning_tokens as f64 * f) as i64,
        responses: (t.responses as f64 * f) as i64,
        cost_usd: t.cost_usd * f,
        unpriced_tokens: 0,
    };
    let models = [
        ("claude", Some("claude-opus-4-6"), 0.46),
        ("claude", Some("claude-sonnet-4-5"), 0.21),
        ("codex", Some("gpt-5.4"), 0.19),
        ("codex", Some("gpt-5.4-mini"), 0.09),
        ("opencode", Some("sonnet"), 0.05),
    ]
    .into_iter()
    .map(|(provider, model, f)| UsageModel {
        provider: provider.into(),
        model: model.map(str::to_owned),
        tokens: share(&totals, f),
    })
    .collect();
    let projects = [
        (Some("proj_patterm"), Some("patterm-desktop"), 0.71),
        (Some("proj_rune"), Some("rune-ui"), 0.22),
        (None, None, 0.07),
    ]
    .into_iter()
    .map(|(id, name, f)| UsageProject {
        project_id: id.map(str::to_owned),
        name: name.map(str::to_owned),
        tokens: share(&totals, f),
    })
    .collect();

    let at = |offset: i64| format_iso(DEMO_NOW + offset);
    let limit = |harness: &str, label: &str, used: f64, resets: i64, exhausts: Option<i64>| UsageLimit {
        harness: harness.into(),
        label: label.into(),
        used_percent: used,
        resets_at: Some(at(resets)),
        observed_at: at(-4 * 60),
        expired: false,
        projected_percent: Some((used * 1.3).min(100.0)),
        exhausts_at: exhausts.map(at),
        history: None,
    };
    let limits = vec![
        limit("claude", "5-hour", 42.0, 2 * 3600 + 14 * 60, None),
        limit("claude", "Weekly", 78.0, 3 * 86_400 + 5 * 3600, None),
        limit("codex", "5-hour", 12.0, 4 * 3600 + 2 * 60, None),
        limit("codex", "Weekly", 93.0, 26 * 3600, Some(9 * 3600)),
    ];
    let plans = vec![UsagePlanValue {
        harness: PlanHarness::Claude,
        label: Some("Weekly".into()),
        currency: "GBP".into(),
        monthly_price: Some(90.0),
        value_per_point_usd: Some(6.4),
        weekly_capacity_usd: Some(640.0),
        monthly_capacity: Some(2_120.0),
        value_per_unit: Some(23.6),
        unused_at_last_reset: None,
    }];

    UsageSummary {
        since: format!("{}T00:00:00Z", day_keys[0]),
        days,
        day_keys,
        history_available: true,
        totals,
        auto_summaries: UsageTokens::default(),
        daily,
        models,
        projects,
        limits,
        plans,
        skills: Vec::<UsageSkill>::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_numbers_match_vue() {
        assert_eq!(compact_tokens(950), "950");
        assert_eq!(compact_tokens(12_400), "12k");
        assert_eq!(compact_tokens(3_450_000), "3.5M");
        assert_eq!(compact_tokens(24_000_000), "24M");
        assert_eq!(format_usd(12.5), "$12.50");
        assert_eq!(format_usd(1_234.4), "$1,234");
        assert_eq!(nice_ticks(2_900.0), [1_000.0, 2_000.0, 3_000.0]);
    }

    #[test]
    fn demo_summary_covers_every_day_key() {
        for days in [7, 30, 90] {
            let s = demo_summary(days);
            assert_eq!(s.day_keys.len(), days as usize);
            assert_eq!(s.day_keys.last().map(String::as_str), Some("2026-12-10"));
            assert!(daily_totals(&s, UsageMetric::Tokens).iter().all(|(_, v)| *v > 0.0));
        }
    }
}
