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
use crate::goals::{GoalLog, Marker};
use crate::projection::{Goal, GoalStatus};

const CHUNK_BYTES: usize = 1024 * 1024;

pub(super) struct GoalReader {
    session: ClaudeSession,
    file: Option<PathBuf>,
    #[cfg(unix)]
    ino: u64,
    offset: u64,
    carry: Vec<u8>,
    log: GoalLog,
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
        (self.log.goal().cloned(), self.log.markers().to_vec())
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
            let previous = self.log.goal();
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
            self.log.observe_at(Some(goal), at, sentinel);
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
                .goal()
                .is_none_or(|goal| goal.status != GoalStatus::Complete)
        {
            self.log.observe_at(None, at, false);
        }
    }
}
