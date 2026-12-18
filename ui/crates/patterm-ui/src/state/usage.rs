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
use super::hosts::HostScope;
use super::{AppState, ConnState};
use crate::net::NetCommand;

/// The range pills beside "Tokens" (`RANGES` in `UsagePage.vue`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsagePeriod {
    Today,
    Week,
    Month,
    /// 90 days, the longest range the server keeps.
    All,
}

impl UsagePeriod {
    pub const ALL: [Self; 4] = [Self::Today, Self::Week, Self::Month, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::All => "90d",
        }
    }

    pub fn days(self) -> u32 {
        match self {
            Self::Today => 1,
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

pub struct UsageUiState {
    pub summary: Option<UsageSummary>,
    pub period: UsagePeriod,
    pub metric: UsageMetric,
    /// Every skill rather than the first [`SKILL_LIMIT`].
    pub all_skills: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub loaded_days: Option<u32>,
    pub hovered_day: Option<usize>,
    /// Fixed demo clock; `None` reads the system clock.
    pub clock: Option<i64>,
    /// The host whose usage is shown (`UsagePage.vue`'s Host select).
    pub host: HostScope,
}

impl UsageUiState {
    pub fn live() -> Self {
        Self {
            summary: None,
            period: UsagePeriod::Month,
            metric: UsageMetric::Tokens,
            all_skills: false,
            loading: false,
            error: None,
            loaded_days: None,
            hovered_day: None,
            clock: None,
            host: HostScope::default(),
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

/// Skills listed before "Show all" (`SKILL_LIMIT` in `UsagePage.vue`).
pub const SKILL_LIMIT: usize = 12;

/// Whole percent of a quota window still left (`remaining` in `QuotaCard.vue`).
pub fn remaining_percent(used_percent: f64) -> i64 {
    (100.0 - used_percent).round().max(0.0) as i64
}

/// `"52% left"` for a window that has used 48%.
pub fn remaining_label(used_percent: f64) -> String {
    format!("{}% left", remaining_percent(used_percent))
}

/// How low a window's remaining quota is; calm until it runs low (`toneClass`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaTone {
    Calm,
    Low,
    Critical,
}

pub fn quota_tone(used_percent: f64) -> QuotaTone {
    match remaining_percent(used_percent) {
        r if r <= 10 => QuotaTone::Critical,
        r if r <= 25 => QuotaTone::Low,
        _ => QuotaTone::Calm,
    }
}

/// The line under a quota bar (`pace` in `QuotaCard.vue`), and whether it warns.
pub fn pace_label(limit: &UsageLimit, now: i64) -> (String, bool) {
    if let Some(ex) = limit.exhausts_at.as_deref() {
        if parse_iso(ex).is_some_and(|at| at > now)
            && let Some(until) = until_label(ex, now)
        {
            return (format!("Runs out in {until} at this pace"), true);
        }
    } else if let Some(p) = limit.projected_percent {
        return (
            format!("On pace for {}% left at reset", remaining_percent(p)),
            false,
        );
    }
    (seen_label(&limit.observed_at, now), false)
}

/// `"Seen 4m ago"` from an observation time.
pub fn seen_label(iso: &str, now: i64) -> String {
    format!("Seen {}", ago_label(iso, now))
}

/// `"just now"`, `"4m ago"`, `"3h ago"`, `"2d ago"` (`relativeTime` in `lib/format.ts`).
pub fn ago_label(iso: &str, now: i64) -> String {
    let Some(at) = parse_iso(iso) else {
        return "recently".into();
    };
    let secs = (now - at).max(0);
    if secs < 60 {
        "just now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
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
            if i > 0 && (s.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        format!("${out}")
    } else {
        format!("${value:.2}")
    }
}

/// `"2h 14m"`, `"3d 4h"`, `"12m"` until `iso` (`untilLabel` in `lib/usage.ts`). A time
/// already passed clamps to `"0m"`; `None` only when `iso` does not parse.
pub fn until_label(iso: &str, now: i64) -> Option<String> {
    let secs = parse_iso(iso)? - now;
    // `Math.round(ms / 60_000)`, never negative.
    let minutes = ((secs as f64) / 60.0).round().max(0.0) as i64;
    if minutes < 60 {
        return Some(format!("{minutes}m"));
    }
    let hours = minutes / 60;
    Some(if hours < 24 {
        format!("{hours}h {}m", minutes % 60)
    } else {
        format!("{}d {}h", hours / 24, hours % 24)
    })
}

/// The harnesses in chart order (`HARNESSES` in `lib/usage.ts`); colour follows the
/// harness, so a filtered range never repaints the survivors.
pub const HARNESSES: [&str; 4] = ["claude", "codex", "opencode", "agy"];

/// `--series-*` in `UsageDailyChart.vue`: categorical slots 1–4 of the dark palette.
pub const SERIES_CLAUDE: &str = "#3987e5";
pub const SERIES_CODEX: &str = "#d95926";
pub const SERIES_OPENCODE: &str = "#199e70";
pub const SERIES_AGY: &str = "#4285f4";

/// The chart colour of a harness's series.
pub fn series_color(harness: &str) -> rune::Color {
    crate::ds::tokens::c_hex(match harness {
        "codex" => SERIES_CODEX,
        "opencode" => SERIES_OPENCODE,
        "agy" => SERIES_AGY,
        _ => SERIES_CLAUDE,
    })
}

fn metric_value(t: &UsageTokens, metric: UsageMetric) -> f64 {
    match metric {
        UsageMetric::Tokens => processed_tokens(t) as f64,
        UsageMetric::Cost => t.cost_usd,
    }
}

/// The harnesses with any usage of `metric` in the range, in [`HARNESSES`] order
/// (`series` in `UsageDailyChart.vue`).
pub fn chart_series(summary: &UsageSummary, metric: UsageMetric) -> Vec<&'static str> {
    HARNESSES
        .into_iter()
        .filter(|h| {
            summary
                .daily
                .iter()
                .any(|row| row.provider == *h && metric_value(&row.tokens, metric) > 0.0)
        })
        .collect()
}

/// One day's stacked column: `(harness, value)` per series with usage, bottom first.
pub struct DayColumn {
    pub day: String,
    pub segments: Vec<(&'static str, f64)>,
    pub total: f64,
}

/// Per-day, per-harness values for the stacked chart (`columns` in `UsageDailyChart.vue`).
pub fn daily_columns(summary: &UsageSummary, metric: UsageMetric) -> Vec<DayColumn> {
    let series = chart_series(summary, metric);
    summary
        .day_keys
        .iter()
        .map(|day| {
            let segments: Vec<(&'static str, f64)> = series
                .iter()
                .map(|h| {
                    let v = summary
                        .daily
                        .iter()
                        .filter(|row| &row.day == day && row.provider == *h)
                        .map(|row| metric_value(&row.tokens, metric))
                        .sum::<f64>();
                    (*h, v)
                })
                .filter(|(_, v)| *v > 0.0)
                .collect();
            let total = segments.iter().map(|(_, v)| v).sum();
            DayColumn {
                day: day.clone(),
                segments,
                total,
            }
        })
        .collect()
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

/// The stacked chart's ticks from zero (`niceTicks` in `UsageDailyChart.vue`): a third tick
/// step only when the second falls short of `max`. Token steps are whole numbers.
pub fn chart_ticks(max: f64, metric: UsageMetric) -> Vec<f64> {
    let max = max.max(1.0);
    let [mut step, ..] = nice_ticks(max);
    if metric == UsageMetric::Tokens && step < 1.0 {
        step = (max / 3.0).ceil().max(1.0);
    }
    let mut ticks = vec![0.0, step, step * 2.0];
    if step * 2.0 < max {
        ticks.push(step * 3.0);
    }
    ticks
}

/// Axis tick text: the metric's figure without cents (`formatTick`).
pub fn format_tick(value: f64, metric: UsageMetric) -> String {
    match metric {
        UsageMetric::Tokens => compact_tokens(value.round() as i64),
        UsageMetric::Cost if value >= 1_000.0 => format!("${}", compact_tokens(value as i64)),
        UsageMetric::Cost => {
            // `Number(value.toPrecision(3))`
            if value == 0.0 {
                return "$0".into();
            }
            let digits = (2 - value.abs().log10().floor() as i32).max(0) as usize;
            let s = format!("{value:.digits$}");
            let s = if s.contains('.') {
                s.trim_end_matches('0').trim_end_matches('.').to_owned()
            } else {
                s
            };
            format!("${s}")
        }
    }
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
    let when = super::routines::format_calendar(epoch);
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
        self.ensure_hosts_loaded();
        let days = self.usage.period.days();
        if self.conn == ConnState::Demo {
            if self.usage.loaded_days != Some(days) {
                self.usage.summary = Some(demo_summary(days));
                self.usage.loaded_days = Some(days);
                self.usage.hovered_day = None;
            }
            return;
        }
        if self.conn != ConnState::Live
            || self.usage.loading
            || self.usage.loaded_days == Some(days)
        {
            return;
        }
        self.request_usage(days);
    }

    pub fn refresh_usage(&mut self) {
        let days = self.usage.period.days();
        // A request already in flight answers for the range, or re-requests on reply.
        if self.conn == ConnState::Live && !self.usage.loading {
            self.request_usage(days);
        } else if self.conn == ConnState::Demo {
            self.usage.loaded_days = None;
            self.ensure_usage_loaded();
        }
    }

    fn request_usage(&mut self, days: u32) {
        if self.usage.loading {
            return;
        }
        let Some(net) = &self.net else { return };
        self.usage.loading = true;
        net.send(NetCommand::HttpGet {
            id: self.usage.host.fence(&format!("usage:{days}")),
            path: self.usage.host.path(&format!("/api/usage?days={days}")),
        });
    }

    /// Show another host's usage (`None` is this host): drop this host's figures, then load.
    /// A reply still on its way from the previous host is not admitted.
    pub fn select_usage_host(&mut self, host: Option<String>) {
        if !self.usage.host.select(host) {
            return;
        }
        self.usage.summary = None;
        self.usage.error = None;
        self.usage.loading = false;
        self.usage.loaded_days = None;
        self.usage.hovered_day = None;
        self.usage.all_skills = false;
        self.ensure_usage_loaded();
    }

    pub fn set_usage_period(&mut self, period: UsagePeriod) {
        if self.usage.period != period {
            self.usage.period = period;
            self.usage.hovered_day = None;
            self.ensure_usage_loaded();
        }
    }

    pub fn on_usage_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if self.conn != ConnState::Live {
            return;
        }
        // A reply for a host the page has left: the current host's request owns `loading`.
        let Some(id) = self.usage.host.admit(id) else {
            return;
        };
        self.usage.loading = false;
        let days = id
            .strip_prefix("usage:")
            .and_then(|d| d.parse::<u32>().ok());
        // A reply for a range the user has already left is dropped.
        if days != Some(self.usage.period.days()) {
            self.ensure_usage_loaded();
            return;
        }
        match result
            .filter(|_| ok)
            .map(serde_json::from_value::<UsageSummary>)
        {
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
    let limit =
        |harness: &str, label: &str, used: f64, resets: i64, exhausts: Option<i64>| UsageLimit {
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
        auto_summaries: tokens(
            i64::from(days) * 1_400,
            i64::from(days) * 280,
            i64::from(days) * 3_000,
            0,
            f64::from(days) * 0.014,
        ),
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

    /// Another host's usage: Vue's options and `?host=`, a late reply from the host the page
    /// left is dropped, an offline host stays chosen, and writes stay with their pin.
    #[test]
    fn usage_follows_the_chosen_host_and_drops_late_replies() {
        use crate::state::hosts::{HostList, on_host};
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        let labels = |s: &AppState, sel: Option<&str>| s.host_options(HostList::Connected, sel);
        let opt = rune_kit::SelectOption::new;
        assert_eq!(labels(&s, None), [opt("", "This host"), opt("mac-studio", "mac-studio")]);
        assert_eq!(
            labels(&s, Some("travel-laptop")),
            [opt("", "This host"), opt("mac-studio", "mac-studio"), opt("travel-laptop", "travel-laptop (offline)")]
        );
        assert_eq!(on_host("/api/usage?days=30", Some("mac studio/2")), "/api/usage?days=30&host=mac%20studio%2F2");
        assert_eq!(on_host("/api/usage", None), "/api/usage");

        let local = s.usage.host.fence("usage:30");
        let local_pin = s.usage.host.pin();
        s.select_usage_host(Some("mac-studio".into()));
        assert!(s.usage.summary.is_none(), "this host's figures are dropped");
        assert_eq!(s.usage.host.path("/api/usage?days=30"), "/api/usage?days=30&host=mac-studio");
        let summary = serde_json::to_value(demo_summary(30)).unwrap();
        s.on_usage_reply(&local, true, Some(summary.clone()), None);
        assert!(s.usage.summary.is_none(), "a late reply from this host is not admitted");
        assert!(s.host_write_path(HostList::Connected, &s.usage.host, &local_pin, "/x").is_none());

        let remote = s.usage.host.fence("usage:30");
        let pin = s.usage.host.pin();
        assert_eq!(
            s.host_write_path(HostList::Connected, &s.usage.host, &pin, "/x").as_deref(),
            Some("/x?host=mac-studio")
        );
        // A reconnect drops owed replies but keeps the pin's host.
        s.usage.host.refence();
        s.on_usage_reply(&remote, true, Some(summary.clone()), None);
        assert!(s.usage.summary.is_none());
        assert!(s.usage.host.holds(&pin));
        s.usage.loading = true;
        s.on_usage_reply(&s.usage.host.fence("usage:30"), true, Some(summary), None);
        assert!(s.usage.summary.is_some(), "the current host's reply lands");

        // The hosts list binds the name to its host_id; re-reading the same host keeps pins.
        s.hosts_requested = true;
        s.hosts_on_reply();
        assert!(!s.hosts_requested, "the next page entry reads the hosts again");
        assert!(s.usage.host.holds(&pin));
        // Another host re-paired under the same name voids old pins and owed replies.
        s.settings.hosts.as_mut().unwrap().peers[0].host_id = "host_new_mac".into();
        let owed = s.usage.host.fence("usage:30");
        s.hosts_on_reply();
        assert!(!s.usage.host.holds(&pin), "an old dialog's pin no longer holds");
        assert!(s.host_write_path(HostList::Connected, &s.usage.host, &pin, "/x").is_none());
        assert!(s.usage.host.admit(&owed).is_none());
        assert_eq!(s.usage.host.selected(), Some("mac-studio"), "the page keeps its host by name");
        let pin = s.usage.host.pin();

        // Offline: the host stays chosen and writes are refused, never sent to this host.
        s.settings.hosts.as_mut().unwrap().peers[0].link.state =
            patterm_protocol::hosts::PeerLinkState::Offline;
        assert_eq!(s.usage.host.selected(), Some("mac-studio"));
        assert!(s.host_write_path(HostList::Connected, &s.usage.host, &pin, "/x").is_none());
        assert_eq!(labels(&s, Some("mac-studio")), [opt("", "This host"), opt("mac-studio", "mac-studio (offline)")]);
    }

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
    fn quota_reads_as_remaining() {
        assert_eq!(remaining_label(48.0), "52% left");
        assert_eq!(remaining_label(112.0), "0% left");
        let mut limit = demo_summary(30).limits.remove(0);
        limit.used_percent = 48.0;
        limit.projected_percent = Some(72.0);
        limit.exhausts_at = None;
        assert_eq!(
            pace_label(&limit, DEMO_NOW),
            ("On pace for 28% left at reset".to_owned(), false)
        );
        limit.exhausts_at = Some(format_iso(DEMO_NOW + 3 * 3600));
        assert_eq!(
            pace_label(&limit, DEMO_NOW),
            ("Runs out in 3h 0m at this pace".to_owned(), true)
        );
        // A run-out time already passed falls back to when the window was seen.
        limit.exhausts_at = Some(format_iso(DEMO_NOW - 60));
        assert_eq!(pace_label(&limit, DEMO_NOW).0, "Seen 4m ago");
        assert_eq!(quota_tone(48.0), QuotaTone::Calm);
        assert_eq!(quota_tone(78.0), QuotaTone::Low);
        assert_eq!(quota_tone(93.0), QuotaTone::Critical);
    }

    #[test]
    fn until_label_matches_vue_and_clamps_past_times() {
        let at = |offset: i64| format_iso(DEMO_NOW + offset);
        assert_eq!(until_label(&at(-600), DEMO_NOW).as_deref(), Some("0m"));
        assert_eq!(until_label(&at(0), DEMO_NOW).as_deref(), Some("0m"));
        assert_eq!(until_label(&at(12 * 60), DEMO_NOW).as_deref(), Some("12m"));
        assert_eq!(
            until_label(&at(2 * 3600 + 14 * 60), DEMO_NOW).as_deref(),
            Some("2h 14m")
        );
        assert_eq!(
            until_label(&at(3 * 86_400 + 5 * 3600), DEMO_NOW).as_deref(),
            Some("3d 5h")
        );
        assert_eq!(until_label("not a date", DEMO_NOW), None);
    }

    #[test]
    fn daily_columns_stack_per_harness_in_fixed_order() {
        let s = demo_summary(30);
        assert_eq!(
            chart_series(&s, UsageMetric::Tokens),
            ["claude", "codex", "opencode"]
        );
        let cols = daily_columns(&s, UsageMetric::Tokens);
        let totals = daily_totals(&s, UsageMetric::Tokens);
        assert_eq!(cols.len(), 30);
        for (col, (day, total)) in cols.iter().zip(totals) {
            assert_eq!(&col.day, &day);
            assert!((col.total - total).abs() < 1e-6);
            let order: Vec<usize> = col
                .segments
                .iter()
                .map(|(h, _)| HARNESSES.iter().position(|x| x == h).unwrap())
                .collect();
            assert!(
                order.windows(2).all(|w| w[0] < w[1]),
                "segments keep harness order"
            );
        }
        assert_ne!(series_color("claude"), series_color("codex"));
        // `niceTicks`: a fourth tick only when the third falls short of the maximum.
        assert_eq!(
            chart_ticks(2_900.0, UsageMetric::Tokens),
            [0.0, 1_000.0, 2_000.0, 3_000.0]
        );
        assert_eq!(
            chart_ticks(1_800.0, UsageMetric::Tokens),
            [0.0, 1_000.0, 2_000.0]
        );
        assert_eq!(format_tick(2_500_000.0, UsageMetric::Tokens), "2.5M");
        assert_eq!(format_tick(12.5, UsageMetric::Cost), "$12.5");
        assert_eq!(format_tick(0.0, UsageMetric::Cost), "$0");
        assert_eq!(format_tick(2_000.0, UsageMetric::Cost), "$2k");
    }

    #[test]
    fn ranges_match_vue_pills() {
        let pills: Vec<(&str, u32)> = UsagePeriod::ALL
            .iter()
            .map(|p| (p.label(), p.days()))
            .collect();
        assert_eq!(pills, [("Today", 1), ("7d", 7), ("30d", 30), ("90d", 90)]);
        let mut s = AppState::demo();
        for period in UsagePeriod::ALL {
            s.set_usage_period(period);
            let summary = s.usage.summary.as_ref().unwrap();
            assert_eq!(summary.days, period.days());
            assert_eq!(s.usage.loaded_days, Some(period.days()));
        }
    }

    #[test]
    fn live_state_starts_without_demo_usage() {
        let s = AppState::live();
        assert!(s.usage.summary.is_none());
        assert!(s.usage.clock.is_none());
        assert_eq!(s.usage.period, UsagePeriod::Month);
    }

    #[test]
    fn demo_summary_covers_every_day_key() {
        for days in [1, 7, 30, 90] {
            let s = demo_summary(days);
            assert_eq!(s.day_keys.len(), days as usize);
            assert_eq!(s.day_keys.last().map(String::as_str), Some("2026-12-10"));
            assert!(
                daily_totals(&s, UsageMetric::Tokens)
                    .iter()
                    .all(|(_, v)| *v > 0.0)
            );
        }
    }
}
