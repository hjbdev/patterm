//! Says when a conversation history import fails (Settings › Conversations › Import notices).
//!
//! The server pushes nothing for imports, so this reads their status now and then while the
//! window shows. Only failures are worth interrupting for: agents' own files import all day.

use std::collections::HashSet;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::AppState;
use super::shell::Feedback;
use super::types::ConnState;
use crate::net::NetCommand;

const IDLE_SECS: f64 = 15.0;
/// While an import waits or runs.
const ACTIVE_SECS: f64 = 2.0;
const READ: &str = "imports:";
/// The most of a server's error a notice shows.
const DETAIL_CHARS: usize = 160;

#[derive(Default)]
pub struct ImportNotices {
    /// Finished jobs already accounted for; `None` until the first read, which only notes what
    /// finished before anyone was watching.
    seen: Option<HashSet<String>>,
    reading: bool,
    generation: u32,
    active: bool,
    next_at: Option<f64>,
}

#[derive(Deserialize)]
struct Status {
    queue: Queue,
}

#[derive(Deserialize)]
struct Queue {
    #[serde(default)]
    running: Option<Value>,
    #[serde(default)]
    queued: Vec<Value>,
    #[serde(default)]
    recent: Vec<Job>,
}

#[derive(Deserialize)]
struct Job {
    id: String,
    status: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    provider: Option<String>,
}

impl AppState {
    pub(super) fn import_notices_poll(&mut self, now: f64, tx: &mut rune::Tx) {
        if !self.settings.appearance.history_import_toasts {
            // Turned back on, it starts from what has finished by then.
            self.import_notices.seen = None;
            self.import_notices.next_at = None;
            return;
        }
        let Some(net) = &self.net else { return };
        let notices = &mut self.import_notices;
        if self.conn != ConnState::Live
            || !self.settings.appearance_loaded
            || notices.reading
            || !tx.window_visible()
        {
            return;
        }
        let every = if notices.active {
            ACTIVE_SECS
        } else {
            IDLE_SECS
        };
        let at = *notices.next_at.get_or_insert(if notices.seen.is_some() {
            now + every
        } else {
            now
        });
        if now < at {
            tx.wake_after(Duration::from_secs_f64(at - now));
            return;
        }
        notices.next_at = None;
        notices.reading = true;
        notices.generation = notices.generation.wrapping_add(1);
        net.send(NetCommand::HttpGet {
            id: format!("{READ}{}", notices.generation),
            path: "/api/history/import-status".into(),
        });
    }

    /// A reply owed by the old connection never arrives, or no longer counts.
    pub(super) fn import_notices_on_disconnect(&mut self) {
        let notices = &mut self.import_notices;
        notices.generation = notices.generation.wrapping_add(1);
        notices.reading = false;
        notices.active = false;
        notices.next_at = None;
    }

    /// Takes the status reply; `false` when `id` is someone else's.
    pub(super) fn import_notices_on_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<&Value>,
    ) -> bool {
        let Some(generation) = id.strip_prefix(READ) else {
            return false;
        };
        let notices = &mut self.import_notices;
        if generation.parse() != Ok(notices.generation) || !notices.reading {
            return true;
        }
        notices.reading = false;
        let status = result.filter(|_| ok).and_then(|value| Status::deserialize(value).ok());
        let Some(Status { queue }) = status else {
            // Try again at the idle pace; a server without history isn't an import failure.
            notices.active = false;
            notices.seen.get_or_insert_default();
            return true;
        };
        notices.active = queue.running.is_some() || !queue.queued.is_empty();
        let finished = queue.recent.iter().map(|job| job.id.clone()).collect();
        let Some(seen) = notices.seen.replace(finished) else {
            return true;
        };
        if !self.settings.appearance.history_import_toasts {
            return true;
        }
        let failed: Vec<&Job> = queue
            .recent
            .iter()
            .filter(|job| {
                matches!(job.status.as_str(), "failed" | "stale") && !seen.contains(&job.id)
            })
            .collect();
        if let Some(notice) = failure(&failed) {
            self.shell.feedback = Some((Feedback::ImportFailed(notice), None));
        }
        true
    }
}

fn failure(failed: &[&Job]) -> Option<String> {
    let job = match failed {
        [] => return None,
        [job] => job,
        jobs => return Some(format!("{} history imports failed", jobs.len())),
    };
    let detail = job.error.as_deref().or(job.provider.as_deref()).unwrap_or_default();
    let line = detail.lines().next().unwrap_or_default().trim();
    let title = if job.status == "stale" {
        "History import stopped responding"
    } else {
        "History import failed"
    };
    if line.is_empty() {
        return Some(title.to_owned());
    }
    let mut short: String = line.chars().take(DETAIL_CHARS).collect();
    if line.chars().nth(DETAIL_CHARS).is_some() {
        short.push('…');
    }
    Some(format!("{title}: {short}"))
}
