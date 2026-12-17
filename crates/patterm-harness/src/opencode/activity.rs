//! What a session is doing, from the stream's execution and request events
//! and repaired by each snapshot's native reads.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::transport::Cli;
use super::{OpenCodeError, OpenCodeEvent, OpenCodeStatus, Outbox, Shared, subagent_session, text};
use crate::lock;

// A session the daemon lists as active just after the stream reported its
// end has ended, unless a prompt was accepted since.
const ENDED_TRUST: Duration = Duration::from_secs(1);
const ANSWERED_LIMIT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Execution {
    Started,
    Ended,
    Failed,
    /// The daemon is stopping and resumes the turn when it starts again.
    Shutdown,
}

/// Execution lifecycle, once per busy period. `session.idle` and
/// `session.error` are the deprecated forms.
pub(super) fn execution_event(kind: &str, data: &Map<String, Value>) -> Option<Execution> {
    match kind {
        "session.execution.started" => Some(Execution::Started),
        "session.execution.succeeded" | "session.idle" => Some(Execution::Ended),
        "session.execution.interrupted" => Some(
            if data.get("reason").and_then(Value::as_str) == Some("shutdown") {
                Execution::Shutdown
            } else {
                Execution::Ended
            },
        ),
        "session.execution.failed" | "session.error" => Some(Execution::Failed),
        _ => None,
    }
}

pub(super) fn is_request(kind: &str) -> bool {
    kind.starts_with("form.") || kind.starts_with("permission.")
}

/// One activity event, applied in arrival order.
pub(super) enum Job {
    /// This session's own execution started or ended, with a failure's text.
    Root(Execution, String),
    /// A request event of this session's own, or its `session.diff`, which
    /// only has the snapshot read again.
    Request {
        kind: String,
        data: Map<String, Value>,
    },
    /// A request or execution event from another session. It counts only if
    /// that session descends from this one, which may take a lookup.
    Child {
        session: String,
        kind: String,
        data: Map<String, Value>,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Own {
    #[default]
    Unknown,
    Running,
    Idle,
    Failed,
}

#[derive(Default)]
pub(super) struct Activity {
    execution: Own,
    detail: String,
    // Pending request -> the session that asked.
    requests: HashMap<String, String>,
    forms: HashSet<String>,
    // Requests the daemon reported answered, which it still lists for a
    // moment afterwards.
    answered: VecDeque<String>,
    // Background subagents still running.
    children: HashSet<String>,
    pub(super) version: u64,
    ended_at: Option<Instant>,
    admitted_at: Option<Instant>,
    emitted: Option<OpenCodeStatus>,
    // When a held-back end is shown, unless work resumes first.
    settling: Option<Instant>,
    // Events waiting to apply.
    pub(super) queued: usize,
}

/// What one snapshot's native reads say.
pub(super) struct Native<'a> {
    pub session: &'a str,
    /// The daemon's active-session listing.
    pub active: &'a Value,
    /// Message rows, newest first.
    pub rows: &'a [Value],
    /// Pending request -> the session that asked.
    pub requests: Vec<(String, String)>,
    pub forms: HashSet<String>,
    /// Verified child sessions found by listing, not only tool rows.
    pub children: &'a [String],
}

enum Outcome {
    /// Later work has recorded no end yet.
    Pending,
    Succeeded,
    Failed(String),
}

impl Activity {
    /// A prompt or command that starts work was accepted. The daemon puts
    /// the session in its active map before it replies.
    pub(super) fn admitted(&mut self) {
        self.admitted_at = Some(Instant::now());
    }

    fn apply_root(
        &mut self,
        session: &str,
        execution: Execution,
        failure: String,
        out: &mut Outbox,
        settle: Duration,
    ) {
        if execution == Execution::Started {
            let successor =
                self.emitted == Some(OpenCodeStatus::Working) || self.settling.is_some();
            self.execution = Own::Running;
            self.detail.clear();
            self.publish(out, settle);
            if successor {
                out.emit(OpenCodeEvent::TurnBoundary);
            }
            return;
        }
        // A request cannot outlive the execution waiting on it; an
        // interrupted permission ends without a reply event.
        self.drop_requests(session);
        if execution == Execution::Shutdown {
            // The turn has not finished. The reconnect re-reads what
            // happened.
            self.version += 1;
            self.settling = None;
            out.emit(OpenCodeEvent::Stale);
            return;
        }
        self.ended_at = Some(Instant::now());
        self.execution = if execution == Execution::Failed {
            Own::Failed
        } else {
            Own::Idle
        };
        self.detail = failure;
        self.publish(out, settle);
    }

    // A subagent's request pauses this session, and a background subagent
    // keeps it working after its own turn ends. Its end alone never settles
    // this session.
    fn apply_child(
        &mut self,
        child: &str,
        kind: &str,
        data: &Map<String, Value>,
        out: &mut Outbox,
        settle: Duration,
    ) {
        let request = is_request(kind);
        let changed = if request {
            self.apply_request(kind, data, child)
        } else {
            match execution_event(kind, data) {
                Some(Execution::Started) => self.children.insert(child.to_owned()),
                // The daemon resumes the subagent after it restarts.
                Some(Execution::Shutdown) => return,
                _ => {
                    let ended = self.children.remove(child);
                    self.drop_requests(child) || ended
                }
            }
        };
        if changed {
            self.publish(out, settle);
            if !request {
                out.emit(OpenCodeEvent::Stale);
            }
        }
    }

    // Tracks one asked or settled permission or form. Returns whether the
    // pending set changed.
    fn apply_request(&mut self, kind: &str, data: &Map<String, Value>, owner: &str) -> bool {
        let field = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
        let asked = match kind {
            "permission.asked" => field(data.get("id")),
            "form.created" => field(data.get("form").and_then(|form| form.get("id"))),
            _ => None,
        };
        if let Some(asked) = asked {
            if self.requests.get(&asked).is_some_and(|held| held == owner) {
                return false;
            }
            if kind == "form.created" {
                self.forms.insert(asked.clone());
            }
            self.requests.insert(asked, owner.to_owned());
            return true;
        }
        let settled = match kind {
            "permission.replied" => field(data.get("requestID")),
            "form.replied" | "form.cancelled" => field(data.get("id")),
            _ => None,
        };
        let Some(settled) = settled else {
            return false;
        };
        self.forms.remove(&settled);
        let changed = self.requests.remove(&settled).is_some();
        // The daemon reports the answer just before it drops the request.
        if !self.answered.contains(&settled) {
            self.answered.push_back(settled);
            if self.answered.len() > ANSWERED_LIMIT {
                self.answered.pop_front();
            }
        }
        changed
    }

    fn drop_requests(&mut self, owner: &str) -> bool {
        let before = self.requests.len();
        self.requests.retain(|id, session| {
            let keep = session != owner;
            if !keep {
                self.forms.remove(id);
            }
            keep
        });
        self.requests.len() != before
    }

    // A request waiting on the user comes first, then this session's own
    // work or a background subagent still running, then a failure until the
    // next execution, then idle. None while this session's own state is
    // unknown.
    fn status(&self) -> Option<OpenCodeStatus> {
        if !self.requests.is_empty() {
            return Some(awaiting(&self.requests, &self.forms));
        }
        if self.execution == Own::Running || !self.children.is_empty() {
            return Some(OpenCodeStatus::Working);
        }
        match self.execution {
            Own::Failed => Some(OpenCodeStatus::Failed(
                Some(self.detail.clone()).filter(|detail| !detail.is_empty()),
            )),
            Own::Idle => Some(OpenCodeStatus::Idle),
            _ => None,
        }
    }

    // Sends the status the stream state implies. An end is held back briefly
    // and dropped if work resumes, so a successor execution or a parent
    // woken by its subagent does not flash idle and announce a finished
    // turn.
    fn publish(&mut self, out: &mut Outbox, settle: Duration) {
        self.version += 1;
        match self.status() {
            // This session's own state is not known yet; let the snapshot
            // decide.
            None => {
                self.settling = None;
                out.emit(OpenCodeEvent::Stale);
            }
            Some(OpenCodeStatus::Idle | OpenCodeStatus::Failed(_)) => {
                self.settling = Some(Instant::now() + settle);
            }
            Some(status) => {
                self.settling = None;
                self.send(status, out);
            }
        }
    }

    fn settle(&mut self, out: &mut Outbox) {
        self.settling = None;
        if let Some(status) = self.status() {
            self.send(status, out);
        }
    }

    fn send(&mut self, status: OpenCodeStatus, out: &mut Outbox) {
        self.emitted = Some(status.clone());
        out.emit(OpenCodeEvent::Status(status));
    }

    /// The snapshot's status agrees with the stream. A read never reports an
    /// end the stream is still holding back, and when the stream moved on
    /// during the read, the stream is newer. Otherwise the native state
    /// decides and becomes the stream's baseline, which also repairs events
    /// missed while disconnected. `version` and `read_at` are from before the
    /// reads. None leaves callers showing what they show.
    pub(super) fn reconcile(
        &mut self,
        version: u64,
        read_at: Instant,
        native: Native<'_>,
    ) -> Result<Option<OpenCodeStatus>, OpenCodeError> {
        let running = running(native.active, native.session)?;
        let requests: HashMap<String, String> = native
            .requests
            .into_iter()
            .filter(|(id, _)| !self.answered.contains(id))
            .collect();
        let Some(running) = running else {
            return Ok((!requests.is_empty()).then(|| awaiting(&requests, &native.forms)));
        };
        // While an end is held back or events wait behind a lookup, the
        // queue may yet resume the work, and the last streamed status can be
        // older than a snapshot reconciled since. The streamed end then
        // announces the turn.
        if self.settling.is_some() || self.queued > 0 {
            return Ok(None);
        }
        if self.version != version
            && let Some(status) = self.status()
        {
            return Ok(Some(status));
        }
        let ended = self.execution != Own::Running
            && self.ended_at.is_some_and(|ended| {
                self.admitted_at.is_none_or(|admitted| ended > admitted)
                    && read_at.saturating_duration_since(ended) < ENDED_TRUST
            });
        let outcome = latest_outcome(native.rows);
        // An execution that failed stays failed until the next one starts.
        let failed = match &outcome {
            None => self.execution == Own::Failed,
            Some(outcome) => matches!(outcome, Outcome::Failed(_)),
        };
        let detail = match outcome {
            _ if !failed => String::new(),
            _ if self.execution == Own::Failed && !self.detail.is_empty() => {
                std::mem::take(&mut self.detail)
            }
            Some(Outcome::Failed(detail)) => detail,
            _ => String::new(),
        };
        let live = &native.active["data"];
        self.children = subagent_children(native.rows, native.session)
            .chain(native.children.iter().map(String::as_str))
            .chain(self.children.iter().map(String::as_str))
            .filter(|child| live[*child]["type"] == "running")
            .map(str::to_owned)
            .collect();
        self.execution = if running && !ended {
            Own::Running
        } else if failed {
            Own::Failed
        } else {
            Own::Idle
        };
        self.detail = detail;
        self.requests = requests;
        self.forms = native.forms;
        Ok(self.status())
    }
}

impl Shared {
    // Runs against the session's stream-derived state, unless the
    // subscription the caller belongs to has ended or been replaced.
    fn watching<T>(
        &self,
        session: &str,
        generation: u64,
        run: impl FnOnce(&mut Activity, &mut Outbox) -> T,
    ) -> Option<T> {
        let mut state = lock(&self.state);
        let session = state.sessions.get_mut(session)?;
        let watch = session
            .watch
            .as_mut()
            .filter(|watch| watch.generation == generation)?;
        Some(run(&mut watch.activity, &mut session.out))
    }
}

/// Applies one subscription's activity events in arrival order, behind
/// subagent events still waiting on a parent lookup, and shows a held-back
/// end once the queue is empty and its hold has passed. Ends with the
/// subscription.
pub(super) async fn work(
    shared: Arc<Shared>,
    cli: Cli,
    session: String,
    generation: u64,
    mut jobs: mpsc::UnboundedReceiver<Job>,
) {
    let settle = shared.config.settle;
    loop {
        let held = shared
            .watching(&session, generation, |activity, _| activity.settling)
            .flatten();
        let job = match held {
            Some(deadline) => tokio::select! {
                // Events still waiting may resume the work; they go first.
                biased;
                job = jobs.recv() => job,
                () = tokio::time::sleep_until(deadline) => {
                    shared.watching(&session, generation, |activity, out| activity.settle(out));
                    continue;
                }
            },
            None => jobs.recv().await,
        };
        let Some(job) = job else {
            return;
        };
        let descends = match &job {
            Job::Child { session: child, .. } => shared
                .descends_from(&cli, child, &session)
                .await
                .unwrap_or(false),
            _ => true,
        };
        let applied = shared.watching(&session, generation, |activity, out| {
            match job {
                Job::Root(execution, failure) => {
                    activity.apply_root(&session, execution, failure, out, settle);
                }
                Job::Request { kind, data } => {
                    if activity.apply_request(&kind, &data, &session) {
                        activity.publish(out, settle);
                    }
                    // Requests also re-read the snapshot for the dock.
                    out.emit(OpenCodeEvent::Stale);
                }
                Job::Child {
                    session: child,
                    kind,
                    data,
                } if descends => {
                    activity.apply_child(&child, &kind, &data, out, settle);
                    if is_request(&kind) {
                        out.emit(OpenCodeEvent::Stale);
                    }
                }
                Job::Child { .. } => {}
            }
            activity.queued -= 1;
        });
        if applied.is_none() {
            return;
        }
    }
}

// A form with no permission beside it is a question.
fn awaiting(requests: &HashMap<String, String>, forms: &HashSet<String>) -> OpenCodeStatus {
    if requests.keys().any(|id| !forms.contains(id)) {
        OpenCodeStatus::Permission
    } else {
        OpenCodeStatus::Question
    }
}

/// OpenCode reports idle sessions by omitting them from the server-scoped
/// active snapshot. None means whether the session runs is unknown: this
/// build has no active-session route, or lists a state Patterm does not
/// know. A malformed payload stays an error.
pub(super) fn running(active: &Value, session: &str) -> Result<Option<bool>, OpenCodeError> {
    if active.is_null() {
        return Ok(None);
    }
    let Some(listed) = active.get("data").and_then(Value::as_object) else {
        return Err(OpenCodeError::refused(
            "OpenCode returned an invalid active-session response",
        ));
    };
    Ok(match listed.get(session) {
        None => Some(false),
        Some(entry) if entry["type"] == "running" => Some(true),
        Some(_) => None,
    })
}

// The newest recorded end of this session's own work, from rows newest
// first. Each execution appends an `idle` row with its outcome. None when
// the window holds no outcome at all, as on daemons that do not record them.
fn latest_outcome(rows: &[Value]) -> Option<Outcome> {
    let index = rows.iter().position(|row| row["type"] == "idle")?;
    let (newer, rest) = rows.split_at(index);
    if newer.iter().any(|row| {
        ["user", "assistant", "compaction"]
            .iter()
            .any(|kind| row["type"] == *kind)
    }) {
        return Some(Outcome::Pending);
    }
    let (outcome, older) = rest.split_first()?;
    if outcome["outcome"] != "failed" {
        return Some(Outcome::Succeeded);
    }
    // Newer daemons record the error on the outcome; older ones only on the
    // failed turn's reply.
    let turn = older
        .iter()
        .find(|row| row["type"] == "assistant" || row["type"] == "user");
    let message = outcome["error"]["message"].as_str().or_else(|| {
        turn.filter(|turn| turn["type"] == "assistant")
            .and_then(|turn| turn["error"]["message"].as_str())
    });
    Some(Outcome::Failed(
        message.unwrap_or_default().trim().to_owned(),
    ))
}

/// Subagent sessions named by subagent tools in the window.
pub(super) fn subagent_children<'a>(
    rows: &'a [Value],
    own: &'a str,
) -> impl Iterator<Item = &'a str> {
    rows.iter()
        .filter(|message| message["type"] == "assistant")
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|part| part["type"] == "tool")
        .filter_map(move |part| {
            subagent_session(text(part, "name"), &part["state"]["metadata"], own)
        })
}
