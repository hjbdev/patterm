//! Claude's `/goal`. Its stream announces the command only as a local
//! command; the checks are written to the session transcript as
//! `goal_status` attachments. The transcript only grows, so each read scans
//! the bytes added since the last one, and only lines that mention a goal
//! are parsed. Changes become notice rows placed among the others by time.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use serde_json::Value;

use super::ClaudeSession;
use crate::projection::{Goal, GoalStatus, Message, NoticeLevel};

const CHUNK_BYTES: usize = 1024 * 1024;
const MARKER_LIMIT: usize = 30;

#[derive(Debug, Clone)]
pub(super) struct Marker {
    id: String,
    at: String,
    text: String,
    level: NoticeLevel,
}

pub(super) struct GoalReader {
    session: ClaudeSession,
    file: Option<PathBuf>,
    #[cfg(unix)]
    ino: u64,
    offset: u64,
    carry: Vec<u8>,
    log: GoalLog,
}

#[derive(Default)]
struct GoalLog {
    known: bool,
    goal: Option<Goal>,
    markers: Vec<Marker>,
    sequence: u64,
}

impl GoalReader {
    pub(super) fn new(session: ClaudeSession) -> Self {
        Self {
            session,
            file: None,
            #[cfg(unix)]
            ino: 0,
            offset: 0,
            carry: Vec::new(),
            log: GoalLog::default(),
        }
    }

    /// The goal and its markers so far. An unreadable transcript keeps the
    /// last state read.
    pub(super) fn read(&mut self) -> (Option<Goal>, Vec<Marker>) {
        if self.file.is_none() {
            self.file = self.locate();
        }
        if let Err(error) = self.advance() {
            tracing::debug!(%error, "could not read Claude's session transcript for its goal");
        }
        (self.log.goal.clone(), self.log.markers.clone())
    }

    // Claude names the project directory after the cwd with every other
    // character replaced by '-', and shortens long paths, so fall back to
    // finding the session directory by its unique id.
    fn locate(&self) -> Option<PathBuf> {
        let root = self.session.config_dir.join("projects");
        let name = format!("{}.jsonl", self.session.session_id);
        let mangled: String = self
            .session
            .cwd
            .to_string_lossy()
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character
                } else {
                    '-'
                }
            })
            .collect();
        let direct = root.join(mangled).join(&name);
        if direct.exists() {
            return Some(direct);
        }
        std::fs::read_dir(&root)
            .ok()?
            .flatten()
            .map(|entry| entry.path().join(&name))
            .find(|candidate| candidate.exists())
    }

    fn advance(&mut self) -> std::io::Result<()> {
        let Some(path) = &self.file else {
            return Ok(());
        };
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        let size = metadata.len();
        #[cfg(unix)]
        let replaced = {
            use std::os::unix::fs::MetadataExt;
            let replaced = self.ino != 0 && metadata.ino() != self.ino;
            self.ino = metadata.ino();
            replaced
        };
        #[cfg(not(unix))]
        let replaced = false;
        // A shorter or replaced file is read again from the start.
        if size < self.offset || replaced {
            self.offset = 0;
            self.carry.clear();
            self.log = GoalLog::default();
        }
        if size == self.offset {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buffer = vec![0; CHUNK_BYTES];
        while self.offset < size {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            self.offset += read as u64;
            self.carry.extend_from_slice(&buffer[..read]);
            // A line still being written waits for the next read.
            let Some(end) = self.carry.iter().rposition(|byte| *byte == b'\n') else {
                continue;
            };
            let rest = self.carry.split_off(end + 1);
            let lines = std::mem::replace(&mut self.carry, rest);
            for line in String::from_utf8_lossy(&lines).split('\n') {
                if line.contains("\"goal_status\"") || line.contains("\"command\":\"goal\"") {
                    self.apply(line);
                }
            }
        }
        Ok(())
    }

    fn apply(&mut self, line: &str) {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let at = row
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let attachment = row.get("attachment").unwrap_or(&Value::Null);
        if attachment.get("type").and_then(Value::as_str) == Some("goal_status")
            && let Some(condition) = attachment.get("condition").and_then(Value::as_str)
        {
            let flag = |key: &str| attachment.get(key) == Some(&Value::Bool(true));
            let previous = self.log.goal.as_ref();
            let rounds = attachment
                .get("iterations")
                .and_then(Value::as_u64)
                .and_then(|rounds| u32::try_from(rounds).ok())
                .or_else(|| {
                    previous
                        .filter(|goal| goal.objective == condition)
                        .and_then(|goal| goal.rounds)
                });
            let reason = attachment
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned);
            // The sentinel marks a goal being set; later rows are its checks.
            // It adds no marker, since Claude's own reply already says so.
            let sentinel = flag("sentinel");
            let status = if sentinel {
                GoalStatus::Active
            } else if flag("failed") {
                GoalStatus::Failed
            } else if flag("met") {
                GoalStatus::Complete
            } else {
                GoalStatus::Active
            };
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a check's duration"
            )]
            let time_used_seconds = attachment
                .get("durationMs")
                .and_then(Value::as_f64)
                .map(|millis| (millis / 1000.0).round() as u64);
            let goal = Goal {
                objective: condition.to_owned(),
                status,
                rounds,
                max_rounds: None,
                reason: if sentinel { None } else { reason },
                tokens_used: None,
                token_budget: None,
                time_used_seconds,
                updated_at: at.clone(),
            };
            self.log.observe(Some(goal), at, sentinel);
            return;
        }
        // A met goal clears itself; a later /goal clear only confirms it.
        let run = row.get("commandRun").unwrap_or(&Value::Null);
        let clear = run
            .get("args")
            .and_then(Value::as_str)
            .is_some_and(|args| args.trim().eq_ignore_ascii_case("clear"));
        if row.get("type").and_then(Value::as_str) == Some("system")
            && run.get("command").and_then(Value::as_str) == Some("goal")
            && clear
            && self
                .log
                .goal
                .as_ref()
                .is_none_or(|goal| goal.status != GoalStatus::Complete)
        {
            self.log.observe(None, at, false);
        }
    }
}

impl GoalLog {
    // `quiet` records state that is not a change anyone saw happen.
    fn observe(&mut self, goal: Option<Goal>, at: Option<String>, quiet: bool) {
        let known = std::mem::replace(&mut self.known, true);
        let previous = std::mem::replace(&mut self.goal, goal);
        self.sequence += 1;
        if quiet || (!known && self.goal.is_none()) {
            return;
        }
        let Some((text, level)) = transition(previous.as_ref(), self.goal.as_ref()) else {
            return;
        };
        self.sequence += 1;
        self.markers.push(Marker {
            id: format!("patterm_goal_{}", self.sequence),
            at: at.unwrap_or_else(crate::projection::now_iso),
            text,
            level,
        });
        if self.markers.len() > MARKER_LIMIT {
            self.markers.remove(0);
        }
    }
}

// The row a change from `previous` to `next` adds, or none when nothing a
// reader would notice changed.
fn transition(previous: Option<&Goal>, next: Option<&Goal>) -> Option<(String, NoticeLevel)> {
    let info = |text: String| Some((text, NoticeLevel::Info));
    let Some(next) = next else {
        return previous.and_then(|_| info("Goal cleared".into()));
    };
    let because = next
        .reason
        .as_ref()
        .map(|reason| format!(": {reason}"))
        .unwrap_or_default();
    let Some(previous) = previous.filter(|previous| previous.objective == next.objective) else {
        return info(format!("Goal set: {}", next.objective));
    };
    if previous.status == next.status {
        // A new verdict while the goal stays active is a check that found it
        // unmet.
        return (next.status == GoalStatus::Active
            && next.reason.is_some()
            && next.reason != previous.reason)
            .then(|| (format!("Not yet{because}"), NoticeLevel::Info));
    }
    match next.status {
        GoalStatus::Complete => info(format!("Goal met{because}")),
        GoalStatus::Failed => Some((format!("Goal failed{because}"), NoticeLevel::Error)),
        GoalStatus::Paused => info(format!("Goal paused{because}")),
        GoalStatus::Blocked => info(format!("Goal blocked{because}")),
        GoalStatus::Limited => info(format!("Goal stopped at a limit{because}")),
        GoalStatus::Active => info("Goal resumed".into()),
    }
}

/// Places goal markers among the rows by time. Rows without a time keep
/// their place; a marker newer than every row goes last.
pub(super) fn with_markers(rows: &[Message], markers: &[Marker]) -> Vec<Message> {
    let mut pending: Vec<&Marker> = markers.iter().collect();
    pending.sort_by(|left, right| millis(&left.at).total_cmp(&millis(&right.at)));
    let mut pending = pending.into_iter().peekable();
    let mut result = Vec::with_capacity(rows.len() + markers.len());
    for row in rows {
        let time = row.created_at.as_deref().map_or(f64::NAN, millis);
        while time.is_finite()
            && let Some(marker) = pending.next_if(|marker| millis(&marker.at) < time)
        {
            result.push(marker_row(marker));
        }
        result.push(row.clone());
    }
    result.extend(pending.map(marker_row));
    result
}

fn marker_row(marker: &Marker) -> Message {
    Message {
        title: Some("goal".into()),
        created_at: Some(marker.at.clone()),
        completed_at: Some(marker.at.clone()),
        ..Message::notice(marker.id.clone(), marker.level, marker.text.clone())
    }
}

/// Milliseconds since the epoch of an ISO 8601 UTC time such as
/// `2026-01-02T03:04:05.678Z`, or NaN, as `Date.parse` gives for the times
/// Claude and Patterm write.
fn millis(text: &str) -> f64 {
    parse_millis(text).unwrap_or(f64::NAN)
}

fn parse_millis(text: &str) -> Option<f64> {
    let text = text.strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let mut date = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (clock, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock = clock.split(':').map(str::parse::<i64>);
    let (hour, minute, second) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    let fraction: f64 = format!("0.{fraction}").parse().ok()?;
    // Days from the civil date (Howard Hinnant's algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    #[expect(clippy::cast_precision_loss, reason = "times within f64's exact range")]
    Some(seconds as f64 * 1000.0 + (fraction * 1000.0).round())
}
