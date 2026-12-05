//! Antigravity's native quota report. `agy --print /usage` is a one-shot
//! command, not a model turn; only its structured windows enter the existing
//! usage store. Provider diagnostics never reach logs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::db;
use patterm_protocol::harnesses::HarnessId;
use serde_json::{Map, Value, json};

use super::time::{iso_ms, now_ms, parse_ms};
use crate::database::APP_READ;
use crate::harnesses::run::{self, Run};

const OUTPUT_LIMIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
const REFRESH_THROTTLE_MS: i64 = 60_000;
const IDLE_REFRESH_MS: i64 = 60 * 60_000;
const POLL_INTERVAL: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
struct State {
    pending: bool,
    last: Option<(PathBuf, i64)>,
}

/// The owner-local Antigravity quota refresh. One command at a time, at most
/// once a minute for an executable; page reads start a background refresh and
/// the poller asks every ten minutes while an Antigravity session is live,
/// otherwise hourly.
#[derive(Clone, Default)]
pub struct AntigravityQuota {
    state: Arc<Mutex<State>>,
}

impl AntigravityQuota {
    /// Starts a background refresh when an available `agy` was discovered and
    /// this executable has not been tried in the last minute. The response
    /// waits only for the executable lookup, never for the native command.
    pub async fn refresh(&self) -> laravel::Result<()> {
        if self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending
        {
            return Ok(());
        }
        let Some(executable) = crate::harnesses::executable(HarnessId::Agy).await? else {
            return Ok(());
        };
        let at = now_ms();
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.pending {
                return Ok(());
            }
            if let Some((last_executable, last_at)) = &state.last
                && last_executable == &executable
                && at >= *last_at
                && at - *last_at < REFRESH_THROTTLE_MS
            {
                return Ok(());
            }
            state.pending = true;
            state.last = Some((executable.clone(), at));
        }
        let this = self.clone();
        laravel::task::spawn(async move {
            if this.collect(&executable).await.is_err() {
                // The CLI's diagnostics can name the account. Keep the fixed
                // message and leave the last dated observation in place.
                tracing::debug!("antigravity quota refresh failed");
            }
            this.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pending = false;
        });
        Ok(())
    }

    async fn collect(&self, executable: &Path) -> laravel::Result<()> {
        let environment = crate::shell_environment::resolved().await;
        let windows = fetch(executable, environment.as_ref(), now_ms())
            .await
            .ok_or_else(|| laravel::Error::msg("Antigravity quota refresh failed"))?;
        if windows.is_empty() {
            return Ok(());
        }
        let usage = laravel::resolve::<super::Usage>().await?;
        usage.record_limits("agy", &Value::Array(windows)).await
    }

    /// The active/idle cadence: ten minutes while an Antigravity session is
    /// live, otherwise only when the last attempt is an hour old.
    async fn poll(&self) -> laravel::Result<()> {
        let live: Option<i64> = db::connection(APP_READ)?
            .query("select 1 from sessions where harness = 'agy' and exited_at is null limit 1")
            .scalar()
            .await?;
        let due = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .last
                .as_ref()
                .is_none_or(|(_, at)| now_ms() - *at >= IDLE_REFRESH_MS)
        };
        if live.is_some() || due {
            self.refresh().await?;
        }
        Ok(())
    }

    async fn run_poller(&self) {
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if self.poll().await.is_err() {
                tracing::debug!("antigravity quota poll failed");
            }
        }
    }
}

/// Starts this host's quota poller. It waits one interval, as the TypeScript
/// service did.
pub async fn run() {
    let Ok(quota) = laravel::resolve::<AntigravityQuota>().await else {
        return;
    };
    quota.run_poller().await;
}

/// Runs the native report and returns its windows as the usage writer reads
/// them. Any start, exit, timeout, size or parse failure is `None`; no
/// diagnostic text is retained.
async fn fetch(
    executable: &Path,
    environment: &HashMap<String, String>,
    now: i64,
) -> Option<Vec<Value>> {
    let home = std::env::home_dir();
    let output = run::capture_in_group(Run {
        executable,
        args: &["--print", "/usage", "--output-format", "json"],
        environment,
        cwd: home.as_deref(),
        timeout: TIMEOUT,
        limit: OUTPUT_LIMIT,
    })
    .await?;
    if output.code != Some(0)
        || output.overflowed
        || output.stdout.len() + output.stderr.len() > OUTPUT_LIMIT
    {
        return None;
    }
    parse_report(&output.stdout, now).ok()
}

/// The pinned subset of `agy`'s report. Unknown fields are ignored, as the
/// TypeScript schema ignored them.
fn parse_report(bytes: &[u8], now: i64) -> Result<Vec<Value>, ()> {
    let report: Value = serde_json::from_slice(bytes).map_err(|_| ())?;
    if report["status"].as_str() != Some("SUCCESS") || report["num_turns"].as_f64() != Some(0.0) {
        return Err(());
    }
    if report["command"]["name"].as_str() != Some("usage") {
        return Err(());
    }
    let groups = report["command"]["data"]["groups"].as_array().ok_or(())?;
    let observed_at = iso_ms(now);
    let mut windows = Vec::new();
    for group in groups {
        let name = group["name"].as_str().map(str::trim).ok_or(())?;
        if !(1..=120).contains(&name.chars().count()) {
            return Err(());
        }
        let buckets = group["buckets"].as_array().ok_or(())?;
        for bucket in buckets {
            let id = bucket["id"].as_str().ok_or(())?;
            if !(1..=120).contains(&id.chars().count()) {
                return Err(());
            }
            let bucket_name = bucket["name"].as_str().map(str::trim).ok_or(())?;
            if !(1..=120).contains(&bucket_name.chars().count()) {
                return Err(());
            }
            let window = match bucket.get("window") {
                None => None,
                Some(value) => Some(value.as_str().ok_or(())?),
            };
            let remaining = match bucket.get("remaining_fraction") {
                None => None,
                Some(value) => {
                    let fraction = value.as_f64().ok_or(())?;
                    if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
                        return Err(());
                    }
                    Some(fraction)
                }
            };
            let resets_at = match bucket.get("reset_time") {
                None => None,
                Some(value) => Some(parse_offset(value.as_str().ok_or(())?).ok_or(())?),
            };
            let disabled = match bucket.get("disabled") {
                None => false,
                Some(value) => value.as_bool().ok_or(())?,
            };
            if disabled {
                continue;
            }
            let Some(remaining) = remaining else {
                continue;
            };
            let window = match window {
                Some("5h") => "5h limit",
                Some("weekly") => "Weekly limit",
                _ => bucket_name,
            };
            let mut entry = Map::new();
            entry.insert("label".into(), json!(format!("{name} · {window}")));
            entry.insert("usedPercent".into(), json!((1.0 - remaining) * 100.0));
            entry.insert("observedAt".into(), json!(observed_at));
            if let Some(resets_at) = resets_at {
                entry.insert("resetsAt".into(), json!(iso_ms(resets_at)));
            }
            windows.push(Value::Object(entry));
        }
    }
    Ok(windows)
}

/// A timestamp zod's `datetime({ offset: true })` accepts: same Rust parse,
/// but an explicit `Z` or signed offset after the time.
fn parse_offset(text: &str) -> Option<i64> {
    let time = text.find('T').map(|index| &text[index..])?;
    if !time.ends_with('Z')
        && !time.rfind('+').is_some_and(|index| index > 0)
        && !time.rfind('-').is_some_and(|index| index > 0)
    {
        return None;
    }
    parse_ms(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn report() -> Value {
        json!({
            "status": "SUCCESS",
            "num_turns": 0,
            "command": { "name": "usage", "data": { "groups": [
                { "name": "Gemini Models", "buckets": [
                    { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.5, "reset_time": "2026-12-12T12:00:00Z" },
                    { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.75, "reset_time": "2026-12-05T13:00:00Z" },
                    { "id": "disabled", "name": "Disabled quota", "remaining_fraction": 0.0, "disabled": true },
                    { "id": "amount", "name": "Credits", "remaining_amount": 42 }
                ] },
                { "name": "Claude and GPT models", "buckets": [
                    { "id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "2026-12-12T12:00:00Z" }
                ] }
            ] } }
        })
    }

    #[test]
    fn a_native_report_becomes_usage_windows() {
        let now = 1_800_000_000_000;
        let windows = parse_report(report().to_string().as_bytes(), now).expect("report");
        assert_eq!(
            windows,
            vec![
                json!({ "label": "Gemini Models · Weekly limit", "usedPercent": 50.0, "observedAt": "2027-01-15T08:00:00.000Z", "resetsAt": "2026-12-12T12:00:00.000Z" }),
                json!({ "label": "Gemini Models · 5h limit", "usedPercent": 25.0, "observedAt": "2027-01-15T08:00:00.000Z", "resetsAt": "2026-12-05T13:00:00.000Z" }),
                json!({ "label": "Claude and GPT models · Weekly limit", "usedPercent": 0.0, "observedAt": "2027-01-15T08:00:00.000Z", "resetsAt": "2026-12-12T12:00:00.000Z" })
            ]
        );
    }

    #[test]
    fn malformed_or_offsetless_reports_are_refused() {
        let mut wrong = report();
        wrong["num_turns"] = json!(1);
        assert!(parse_report(wrong.to_string().as_bytes(), 0).is_err());
        let mut offsetless = report();
        offsetless["command"]["data"]["groups"][0]["buckets"][0]["reset_time"] =
            json!("2026-12-12T12:00:00");
        assert!(parse_report(offsetless.to_string().as_bytes(), 0).is_err());
        let mut fraction = report();
        fraction["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = json!(-1);
        assert!(parse_report(fraction.to_string().as_bytes(), 0).is_err());
    }

    #[tokio::test]
    async fn a_synthetic_cli_report_is_fetched_without_a_model() {
        let directory = tempfile::tempdir().expect("directory");
        let executable = directory.path().join("agy");
        std::fs::write(
            &executable,
            format!("#!/bin/sh\ncat <<'EOF'\n{}\nEOF\n", report()),
        )
        .expect("script");
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
            .expect("mode");
        let environment = HashMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let windows = fetch(&executable, &environment, 1_800_000_000_000)
            .await
            .expect("windows");
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0]["usedPercent"], json!(50.0));
    }
}
