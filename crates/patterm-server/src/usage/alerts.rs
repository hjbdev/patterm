//! Runaway quota alerts, from TypeScript `UsageAlertService`: tells the owner
//! once per thread and weekly window when one thread burns a quota fast.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use laravel::db;
use patterm_history::History;
use patterm_protocol::notifications::{NotificationKind, NotificationSource, NotificationUrgency};
use patterm_protocol::usage::{QuotaThread, UsageLimit, UsagePlanSettings};

use super::time::{now_ms, parse_ms};
use crate::agent_messages::AgentMessages;
use crate::database::APP;
use crate::history::{Action, AlertAdmission, HistoryService, ImportQueue};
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
    let queue = match laravel::resolve::<HistoryService>().await {
        Ok(service) => service.get().ok().map(|running| running.queue.clone()),
        Err(_) => None,
    };
    // Attribution lives in history; without its queue there is nothing to
    // qualify or admit in order.
    let Some(queue) = queue else {
        return Ok(0);
    };
    let usage = laravel::resolve::<crate::usage::Usage>().await?;
    let now = now_ms();
    let limits = usage.current_limits(now).await?;
    check_limits(&limits, now, queue).await
}

async fn check_limits(
    limits: &[UsageLimit],
    now: i64,
    queue: ImportQueue,
) -> laravel::Result<usize> {
    let mut raised = 0;
    for limit in limits {
        let Some(history_window) = limit.history.as_ref() else {
            continue;
        };
        if history_window.length_minutes < MIN_WINDOW_MINUTES {
            continue;
        }
        let Some(attribution) = history_window.attribution.as_ref() else {
            continue;
        };
        for thread in &attribution.threads {
            let Some(reason) = runaway(thread, now) else {
                continue;
            };
            let admission = AlertAdmission {
                conversation_id: thread.conversation_id.clone(),
                project_id: thread.project_id.clone(),
                dedupe_key: dedupe_key(limit, &history_window.start, thread),
                harness: limit.harness.clone(),
                body: describe(limit, thread, reason, now),
            };
            let outcome = match queue.run_now(Action::AdmitAlert(admission)).await {
                Ok(outcome) => outcome,
                Err(error) => {
                    // A vanished tenant or a busy writer affects only this
                    // candidate; the rest of the sweep still runs.
                    tracing::debug!(%error, harness = %limit.harness, "a runaway usage alert could not be admitted");
                    continue;
                }
            };
            if outcome["raised"].as_bool() == Some(true) {
                raised += 1;
            }
        }
    }
    Ok(raised)
}

/// Runs inside the history queue, so a relink or deletion cannot interleave
/// between the fresh project read and the notification insert.
pub(crate) async fn admit(history: &History, admission: &AlertAdmission) -> laravel::Result<bool> {
    // Compare fresh history with the attribution computed outside the queue.
    // A later import can link an unlinked thread, or move it, without changing
    // its usage rows or the cache marker.
    let identity = match history
        .reader()
        .conversation_identity(&admission.conversation_id)
        .await
    {
        Ok(Some(identity)) => identity,
        Ok(None) => return Ok(false),
        Err(error) => {
            tracing::debug!(%error, conversation = %admission.conversation_id, "a runaway alert's conversation could not be checked");
            return Ok(false);
        }
    };
    if identity.project_id.as_deref() != admission.project_id.as_deref() {
        return Ok(false);
    }
    let messages = laravel::resolve::<AgentMessages>().await?;
    let title = title(&admission.harness, identity.title.as_deref());
    let mut input = Raise::new(NotificationSource::System, NotificationKind::Attention);
    input.project_id = identity.project_id.as_deref();
    input.urgency = Some(NotificationUrgency::Normal);
    input.title = Some(&title);
    input.body = Some(&admission.body);
    input.dedupe = Dedupe::Key(admission.dedupe_key.clone());
    let guard = admission_guard(identity.project_id.clone(), admission.dedupe_key.clone());
    let admit = move || Box::pin(guard) as BoxFuture<'static, laravel::Result<bool>>;
    Ok(!matches!(
        notifications::raise_admitted(&messages, input, admit).await?,
        Raised::Suppressed | Raised::RoutedToParent { .. }
    ))
}

/// The alert's tenant, dedupe and opt-in, checked on the writer transaction
/// that inserts it. Fresh history has already confirmed the project; a
/// scoped project deleted since is skipped rather than becoming a global
/// notice.
async fn admission_guard(project: Option<String>, key: String) -> laravel::Result<bool> {
    if !settings::read_on::<UsagePlanSettings>(APP)
        .await?
        .runaway_alerts
    {
        return Ok(false);
    }
    if let Some(project) = project.as_deref() {
        let found: Option<i64> = db::connection(APP)?
            .query("select 1 from projects where id = ?")
            .bind(project)
            .scalar()
            .await?;
        if found.is_none() {
            return Ok(false);
        }
    }
    let found: Option<i64> = db::connection(APP)?
        .query("select 1 from notifications where dedupe_key = ? limit 1")
        .bind(&key)
        .scalar()
        .await?;
    Ok(found.is_none())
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

fn provider_name(harness: &str) -> &str {
    match harness {
        "claude" => "Claude",
        "codex" => "Codex",
        "agy" => "Antigravity",
        other => other,
    }
}

fn title(harness: &str, thread_title: Option<&str>) -> String {
    let thread = thread_title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("A thread");
    format!("{thread} is using {} quota fast", provider_name(harness))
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
