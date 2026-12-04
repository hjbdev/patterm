//! Runaway quota alerts, from TypeScript `UsageAlertService`: tells the owner
//! once per thread and weekly window when one thread burns a quota fast.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use laravel::db;
use patterm_protocol::notifications::{NotificationKind, NotificationSource, NotificationUrgency};
use patterm_protocol::usage::{QuotaThread, UsageLimit, UsagePlanSettings};

use super::time::{now_ms, parse_ms};
use crate::agent_messages::AgentMessages;
use crate::database::APP_READ;
use crate::notifications::{self, Dedupe, Raise, Raised};
use crate::settings;

const CHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// Weekly windows only: a 5-hour window is meant to be used up quickly.
const MIN_WINDOW_MINUTES: i64 = 24 * 60;
/// A thread that takes five points of a week in an hour would use the whole
/// window in under a day.
const BURST_PERCENT: f64 = 5.0;
/// A thread still going after hours, with a real share of the window.
const LONG_RUN_MS: i64 = 6 * 60 * 60_000;
const LONG_RUN_PERCENT: f64 = 5.0;
const STILL_RUNNING_MS: i64 = 30 * 60_000;
/// The timer and a manual check must not overlap.
static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Burst,
    Long,
}

/// Checks every ten minutes, as the TypeScript service did. The first check
/// waits one interval; an owner opening Usage in the meantime sees its own
/// figures.
pub async fn run() {
    let mut ticker = tokio::time::interval(CHECK_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if let Err(error) = check().await {
            tracing::debug!(%error, "checking runaway usage failed");
        }
    }
}

async fn check() -> laravel::Result<usize> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(0);
    }
    let result = check_once().await;
    RUNNING.store(false, Ordering::SeqCst);
    result
}

async fn check_once() -> laravel::Result<usize> {
    if !settings::read::<UsagePlanSettings>().await?.runaway_alerts {
        return Ok(0);
    }
    let usage = laravel::resolve::<crate::usage::Usage>().await?;
    let now = now_ms();
    let limits = usage.current_limits(now).await?;
    check_limits(&limits, now).await
}

async fn check_limits(limits: &[UsageLimit], now: i64) -> laravel::Result<usize> {
    let messages = laravel::resolve::<AgentMessages>().await?;
    let mut raised = 0;
    for limit in limits {
        let Some(history) = limit.history.as_ref() else {
            continue;
        };
        if history.length_minutes < MIN_WINDOW_MINUTES {
            continue;
        }
        let Some(attribution) = history.attribution.as_ref() else {
            continue;
        };
        for thread in &attribution.threads {
            let Some(reason) = runaway(thread, now) else {
                continue;
            };
            let key = dedupe_key(limit, &history.start, thread);
            if notification_exists(&key).await? {
                continue;
            }
            let project_id = project(thread.project_id.as_deref()).await?;
            let title = title(limit, thread);
            let body = describe(limit, thread, reason, now);
            let mut input = Raise::new(NotificationSource::System, NotificationKind::Attention);
            input.project_id = project_id.as_deref();
            input.urgency = Some(NotificationUrgency::Normal);
            input.title = Some(&title);
            input.body = Some(&body);
            input.dedupe = Dedupe::Key(key);
            if matches!(
                notifications::raise(&messages, input).await?,
                Raised::Suppressed | Raised::RoutedToParent { .. }
            ) {
                continue;
            }
            raised += 1;
        }
    }
    Ok(raised)
}

fn runaway(thread: &QuotaThread, now: i64) -> Option<Reason> {
    if thread.last_hour_percent >= BURST_PERCENT {
        return Some(Reason::Burst);
    }
    let first = parse_ms(thread.first_used_at.as_deref()?)?;
    let last = parse_ms(thread.last_used_at.as_deref()?)?;
    (thread.percent >= LONG_RUN_PERCENT
        && now - last <= STILL_RUNNING_MS
        && last - first >= LONG_RUN_MS)
        .then_some(Reason::Long)
}

fn dedupe_key(limit: &UsageLimit, start: &str, thread: &QuotaThread) -> String {
    format!(
        "usage-runaway:{}:{}:{start}:{}",
        limit.harness, limit.label, thread.conversation_id
    )
}

async fn notification_exists(key: &str) -> laravel::Result<bool> {
    let found: Option<i64> = db::connection(APP_READ)?
        .query("select 1 from notifications where dedupe_key = ? limit 1")
        .bind(key)
        .scalar()
        .await?;
    Ok(found.is_some())
}

async fn project(id: Option<&str>) -> laravel::Result<Option<String>> {
    let Some(id) = id else {
        return Ok(None);
    };
    let found: Option<i64> = db::connection(APP_READ)?
        .query("select 1 from projects where id = ?")
        .bind(id)
        .scalar()
        .await?;
    Ok(found.map(|_| id.to_owned()))
}

fn provider_name(harness: &str) -> &str {
    match harness {
        "claude" => "Claude",
        "codex" => "Codex",
        "agy" => "Antigravity",
        other => other,
    }
}

fn title(limit: &UsageLimit, thread: &QuotaThread) -> String {
    let thread = thread
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("A thread");
    format!(
        "{thread} is using {} quota fast",
        provider_name(&limit.harness)
    )
}

fn describe(limit: &UsageLimit, thread: &QuotaThread, reason: Reason, now: i64) -> String {
    let label = limit.label.strip_suffix(" limit").unwrap_or(&limit.label);
    let window = format!(
        "{} {} window",
        provider_name(&limit.harness),
        label.replacen("Weekly", "weekly", 1)
    );
    let hours = thread
        .first_used_at
        .as_deref()
        .and_then(parse_ms)
        .map_or(0, |first| {
            #[allow(clippy::cast_possible_truncation, reason = "hours in one quota window")]
            let hours = ((now - first) as f64 / 3_600_000.0).round() as i64;
            hours
        });
    let since = if hours >= 1 {
        format!(
            ", and {}% since it started {hours} {} ago",
            percent(thread.percent),
            if hours == 1 { "hour" } else { "hours" }
        )
    } else {
        String::new()
    };
    let lead = match reason {
        Reason::Burst => format!(
            "It used about {}% of the {window} in the last hour{since}.",
            percent(thread.last_hour_percent)
        ),
        Reason::Long => format!(
            "It is still running after {hours} hours and has used about {}% of the {window}.",
            percent(thread.percent)
        ),
    };
    format!("{lead} These figures are estimates. The Usage page shows what used each window.")
}

fn percent(value: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation, reason = "a quota percentage")]
    let rounded = value.round() as i64;
    rounded
}
