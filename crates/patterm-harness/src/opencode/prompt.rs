//! Prompts, the native inbox and the memory instruction entries.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use hyper::Method;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::{Value, json};

use super::snapshot::{QueueDelivery, Queued};
use super::transport::component;
use super::{OpenCodeError, OpenCodeEvent, OpenCodeSession, rows};
use crate::Delivery;

// Past this the baseline entry is replaced instead of growing the changes.
const MEMORY_CHANGES_BYTES: usize = 2048;
const TRACKED_LIMIT: usize = 50;

// What Node's `pathToFileURL` escapes in a POSIX path, which is how
// OpenCode's own clients name files.
const FILE_PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'\\')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// What the user sent, resolved to text and files.
pub struct Prompt {
    pub text: String,
    pub files: Vec<PromptFile>,
    /// Patterm's id for the message. OpenCode keeps it as `msg_<id>`, so a
    /// send whose reply was lost can be found again.
    pub message_id: Option<String>,
    /// Not the user's own message, such as a child's request relayed for its
    /// parent to review. It is neither tracked nor reconciled; the caller
    /// withdraws it with [`QueueAction::Cancel`] once this returns.
    pub relayed: bool,
    pub guard: Option<AdmitGuard>,
}

/// Asked just before each attempt to send, so a prompt edited or withdrawn
/// while it waited goes out as it is now, or not at all.
pub type AdmitGuard = Box<dyn FnMut() -> Admission + Send>;

pub enum Admission {
    /// Send this text.
    Send(String),
    /// The user withdrew the message.
    Dropped,
    /// Whoever was to read a relayed message no longer waits for it.
    Revoked,
}

pub enum PromptFile {
    /// A project file or directory, which OpenCode reads or lists itself.
    Reference {
        path: PathBuf,
        name: String,
        directory: bool,
    },
    /// A managed upload. It travels inline so OpenCode does not ask for
    /// access to Patterm's store.
    Inline {
        mime: String,
        name: String,
        /// The content, base64-encoded.
        data: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptOutcome {
    /// Admitted under this native message id.
    Admitted(String),
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAction {
    /// Join the running turn at its next model step.
    Steer,
    Cancel,
}

/// An accepted prompt the transcript has not shown yet. Patterm shows it as
/// sent, but OpenCode holds it in its inbox until the next step boundary, so
/// one that leaves the inbox without arriving is flagged instead of left
/// looking delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedPrompt {
    /// The native id, `msg_…`.
    pub message_id: String,
    pub text: String,
    pub files: usize,
    pub state: TrackedState,
    pub created_at: SystemTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedState {
    /// The send's reply was lost; only positive evidence settles it.
    Uncertain,
    Pending,
    /// It left the inbox without reaching the transcript.
    Dropped,
}

/// Memory to leave for the model's next step.
pub struct MemoryUpdate {
    /// What changed since the last update, or the whole memory when `full`.
    pub changes: String,
    pub full: bool,
    /// Renders the whole current memory, for when the changes have outgrown
    /// their entry.
    pub snapshot: Box<dyn FnOnce() -> String + Send>,
}

// Where an accepted prompt is now.
#[derive(PartialEq, Eq)]
enum Whereabouts {
    Inbox,
    Message,
    Absent,
    Unknown,
}

impl OpenCodeSession {
    /// Sends a prompt. Like OpenCode's own clients, one sent mid-turn joins
    /// the turn at its next model step instead of waiting for it to end.
    ///
    /// A 4xx answer or a failure before the request ran is a definitive
    /// rejection. Anything else may have been admitted before the reply was
    /// lost, so it is looked for before
    /// [`OpenCodeError::UncertainDelivery`] is returned.
    pub async fn prompt(&self, mut prompt: Prompt) -> Result<PromptOutcome, OpenCodeError> {
        let files: Vec<Value> = prompt.files.iter().map(PromptFile::native).collect();
        self.shared.ensure_mcp(&self.cli, &self.id).await?;
        let id = prompt.message_id.as_ref().map(|id| format!("msg_{id}"));
        let mut text = prompt.text.trim().to_owned();
        let mut dropped = false;
        let mut body = || {
            match prompt.guard.as_mut().map(|guard| guard()) {
                None => {}
                Some(Admission::Send(current)) => {
                    text = current.trim().to_owned();
                    dropped = text.is_empty() && files.is_empty();
                }
                Some(Admission::Dropped) => dropped = true,
                Some(Admission::Revoked) => {
                    return Err(OpenCodeError::definitive(
                        "This request is no longer waiting for this parent",
                    ));
                }
            }
            if dropped {
                // Stops the send; the caller is told of the drop instead.
                return Err(OpenCodeError::definitive("The message was withdrawn"));
            }
            let mut body = json!({ "text": text, "delivery": "steer", "resume": true });
            if !files.is_empty() {
                body["files"] = files.clone().into();
            }
            if let Some(id) = &id {
                body["id"] = id.clone().into();
            }
            Ok(Some(body))
        };
        let sent = self
            .shared
            .send(&self.cli, Method::POST, &self.route("/prompt"), &mut body)
            .await
            .and_then(|response| {
                response["data"]["id"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        OpenCodeError::uncertain("OpenCode did not acknowledge the message")
                    })
            });
        if dropped {
            return Ok(PromptOutcome::Dropped);
        }
        let tracked = |message_id: String, state| TrackedPrompt {
            message_id,
            text: text.clone(),
            files: files.len(),
            state,
            created_at: SystemTime::now(),
        };
        let error = match sent {
            Ok(admitted) => {
                self.admitted();
                if !prompt.relayed {
                    self.track(tracked(admitted.clone(), TrackedState::Pending));
                }
                return Ok(PromptOutcome::Admitted(admitted));
            }
            Err(error) => error,
        };
        let definitive = matches!(
            error,
            OpenCodeError::Command {
                definitive: true,
                ..
            }
        );
        if error.rejected() || definitive {
            return Err(error);
        }
        if let (Some(id), false) = (id, prompt.relayed) {
            if self.reconcile_native(&id).await == Delivery::Accepted {
                self.admitted();
                self.track(tracked(id.clone(), TrackedState::Pending));
                return Ok(PromptOutcome::Admitted(id));
            }
            self.track(tracked(id, TrackedState::Uncertain));
        }
        Err(OpenCodeError::UncertainDelivery(error.to_string()))
    }

    /// Whether OpenCode holds the message Patterm sent as `message_id`. A
    /// prompt waiting in the inbox was admitted too. Absence stays unknown:
    /// a request whose reply was lost may still be running.
    pub async fn reconcile(&self, message_id: &str) -> Delivery {
        self.reconcile_native(&format!("msg_{message_id}")).await
    }

    async fn reconcile_native(&self, id: &str) -> Delivery {
        match self.whereabouts(id).await {
            // An uncertain send found waiting is tracked from now on.
            Whereabouts::Inbox => {
                self.settle(
                    id,
                    Some(TrackedState::Uncertain),
                    Some(TrackedState::Pending),
                );
            }
            Whereabouts::Message => self.forget(id),
            Whereabouts::Absent | Whereabouts::Unknown => return Delivery::Unknown,
        }
        Delivery::Accepted
    }

    /// The accepted prompts the transcript has not shown, to save whenever
    /// [`OpenCodeEvent::Tracked`] arrives and hand back in
    /// [`super::SessionSpec::tracked`] after a restart.
    pub fn tracked(&self) -> Vec<TrackedPrompt> {
        self.state(|session| session.spec.tracked.clone())
            .unwrap_or_default()
    }

    /// Queued prompts live in the native inbox: steering joins the running
    /// turn, cancelling removes the prompt before it runs. A dropped prompt
    /// is no longer in the inbox, so cancelling it only dismisses it.
    pub async fn update_queued(
        &self,
        message_id: &str,
        action: QueueAction,
    ) -> Result<(), OpenCodeError> {
        let dropped = self.state(|session| {
            session.spec.tracked.iter().any(|tracked| {
                tracked.message_id == message_id && tracked.state == TrackedState::Dropped
            })
        })?;
        let route = self.route(&format!("/inbox/{}", component(message_id)));
        match (action, dropped) {
            (QueueAction::Steer, true) => Err(OpenCodeError::refused(
                "This message never reached the agent; send it again.",
            )),
            (QueueAction::Cancel, true) => {
                self.forget(message_id);
                Ok(())
            }
            (QueueAction::Steer, false) => self
                .shared
                .api(
                    &self.cli,
                    Method::PATCH,
                    &route,
                    Some(json!({ "delivery": "steer" })),
                )
                .await
                .map(drop),
            (QueueAction::Cancel, false) => {
                // The cancellation event can trigger a snapshot before this
                // call returns; that snapshot must not mistake the user's
                // own cancel for a drop.
                self.state(|session| session.cancelling.insert(message_id.to_owned()))?;
                let cancelled = self
                    .shared
                    .api(&self.cli, Method::DELETE, &route, None)
                    .await
                    .map(|_| self.forget(message_id));
                let _ = self.state(|session| session.cancelling.remove(message_id));
                cancelled
            }
        }
    }

    /// Stops the running turn. The native interrupt is the authoritative
    /// stop, so a failure means the turn may still run. With `resume`,
    /// OpenCode goes on with steering input the stopped turn had not taken
    /// yet; queued prompts stay parked.
    pub async fn interrupt(&self, resume: bool) -> Result<(), OpenCodeError> {
        let route = self.route(if resume {
            "/interrupt?resume=true"
        } else {
            "/interrupt"
        });
        self.shared
            .api(&self.cli, Method::POST, &route, None)
            .await
            .map(drop)
    }

    /// Memory lives in two instruction entries: the whole memory as a
    /// baseline, and the changes since it. OpenCode announces an entry to
    /// the model only when its value changes, at the next step, and re-bases
    /// entries after compaction, so nothing is re-sent while memory stays
    /// the same.
    pub async fn update_memory(&self, update: MemoryUpdate) -> Result<(), OpenCodeError> {
        if update.changes.is_empty() {
            return Ok(());
        }
        let entry = |key: &str| {
            format!(
                "/api/experimental/session/{}/instructions/entries/{key}",
                component(&self.id)
            )
        };
        let changes = if update.full {
            String::new()
        } else {
            let held = self.state(|session| session.memory_changes.clone())?;
            [held.as_str(), update.changes.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        if update.full || changes.len() > MEMORY_CHANGES_BYTES {
            // Accepted changes stay until both writes land, so a failed
            // rebase is retried as a rebase and never drops them.
            let baseline = if update.full {
                update.changes
            } else {
                (update.snapshot)()
            };
            self.shared
                .api(
                    &self.cli,
                    Method::PUT,
                    &entry("patterm-memory"),
                    Some(json!({ "value": baseline })),
                )
                .await?;
            self.shared
                .api(
                    &self.cli,
                    Method::DELETE,
                    &entry("patterm-memory-changes"),
                    None,
                )
                .await?;
            return self.state(|session| session.memory_changes.clear());
        }
        self.shared
            .api(
                &self.cli,
                Method::PUT,
                &entry("patterm-memory-changes"),
                Some(json!({ "value": changes })),
            )
            .await?;
        self.state(|session| session.memory_changes = changes)
    }

    // A prompt or command that starts work was accepted.
    pub(super) fn admitted(&self) {
        let _ = self.state(|session| {
            if let Some(watch) = &mut session.watch {
                watch.activity.admitted();
            }
        });
    }

    // The inbox is read first: promotion moves a prompt from the inbox to
    // the transcript in one transaction, so one missing from the inbox and
    // then from the transcript left without arriving.
    async fn whereabouts(&self, id: &str) -> Whereabouts {
        let inbox = self.shared.get(&self.cli, &self.route("/inbox")).await.ok();
        if inbox
            .as_ref()
            .is_some_and(|inbox| rows(inbox).iter().any(|item| item["id"] == id))
        {
            return Whereabouts::Inbox;
        }
        let message = self.route(&format!("/message/{}", component(id)));
        match self.shared.get(&self.cli, &message).await {
            Ok(_) => Whereabouts::Message,
            // Only OpenCode's own answer proves absence, never a missing
            // route.
            Err(OpenCodeError::Command { message, .. })
                if inbox.is_some() && message.starts_with("Message not found") =>
            {
                Whereabouts::Absent
            }
            Err(_) => Whereabouts::Unknown,
        }
    }

    fn track(&self, prompt: TrackedPrompt) {
        let _ = self.state(|session| {
            let tracked = &mut session.spec.tracked;
            match tracked
                .iter_mut()
                .find(|held| held.message_id == prompt.message_id)
            {
                Some(held) => {
                    if prompt.state != TrackedState::Pending
                        || held.state != TrackedState::Uncertain
                    {
                        return;
                    }
                    held.state = TrackedState::Pending;
                }
                None => {
                    tracked.push(prompt);
                    tracked.sort_by_key(|held| held.created_at);
                    let excess = tracked.len().saturating_sub(TRACKED_LIMIT);
                    tracked.drain(..excess);
                }
            }
            session.out.emit(OpenCodeEvent::Tracked);
        });
    }

    fn forget(&self, message_id: &str) {
        self.settle(message_id, None, None);
    }

    // Moves a tracked prompt to another state, or forgets it, when it is in
    // `from` (any state for None). Says whether it did.
    fn settle(
        &self,
        message_id: &str,
        from: Option<TrackedState>,
        to: Option<TrackedState>,
    ) -> bool {
        self.state(|session| {
            let tracked = &mut session.spec.tracked;
            let Some(index) = tracked.iter().position(|held| {
                held.message_id == message_id && from.is_none_or(|from| held.state == from)
            }) else {
                return false;
            };
            match to {
                Some(state) => tracked[index].state = state,
                None => drop(tracked.remove(index)),
            }
            session.out.emit(OpenCodeEvent::Tracked);
            true
        })
        .unwrap_or(false)
    }

    /// Settles tracked prompts against one snapshot's reads and returns
    /// those that never arrived. A prompt absent from both reads may have
    /// been promoted between them, so it is checked by id before it counts
    /// as dropped. `inbox` is None on an older daemon without the route,
    /// which cannot show a prompt waiting.
    pub(super) async fn settle_tracked(
        &self,
        rows: &[Value],
        inbox: Option<&[Value]>,
    ) -> Vec<Queued> {
        let listed = |list: &[Value], id: &str| list.iter().any(|row| row["id"] == id);
        let cancelling = |id: &str| {
            self.state(|session| session.cancelling.contains(id))
                .unwrap_or(true)
        };
        for prompt in self.tracked() {
            let id = prompt.message_id.as_str();
            let waiting = inbox.is_some_and(|inbox| listed(inbox, id));
            match prompt.state {
                TrackedState::Dropped => {}
                _ if listed(rows, id) => self.forget(id),
                // An uncertain send counts only on positive evidence; its
                // absence proves nothing, as its request may still be
                // running.
                TrackedState::Uncertain => {
                    if waiting {
                        self.settle(
                            id,
                            Some(TrackedState::Uncertain),
                            Some(TrackedState::Pending),
                        );
                    }
                }
                TrackedState::Pending => {
                    if inbox.is_none() || waiting || cancelling(id) {
                        continue;
                    }
                    match self.whereabouts(id).await {
                        Whereabouts::Message => self.forget(id),
                        // A cancel that finished during the check already
                        // forgot the prompt.
                        Whereabouts::Absent if !cancelling(id) => {
                            self.settle(
                                id,
                                Some(TrackedState::Pending),
                                Some(TrackedState::Dropped),
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
        self.tracked()
            .into_iter()
            .filter(|prompt| prompt.state == TrackedState::Dropped)
            .map(|prompt| Queued {
                id: prompt.message_id,
                text: prompt.text,
                delivery: QueueDelivery::Undelivered,
                files: prompt.files,
                created_at: Some(prompt.created_at),
            })
            .collect()
    }
}

impl PromptFile {
    fn native(&self) -> Value {
        match self {
            // A directory URL ends in `/`, as OpenCode's own clients mark it.
            Self::Reference {
                path,
                name,
                directory,
            } => json!({
                "uri": format!("{}{}", file_url(path), if *directory { "/" } else { "" }),
                "name": name,
            }),
            Self::Inline { mime, name, data } => json!({
                "uri": format!("data:{mime};base64,{data}"),
                "name": name,
            }),
        }
    }
}

fn file_url(path: &Path) -> String {
    format!(
        "file://{}",
        utf8_percent_encode(&path.to_string_lossy(), FILE_PATH)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_escape_as_node_does() {
        assert_eq!(
            file_url(Path::new("/tmp/a b/100%#?é.txt")),
            "file:///tmp/a%20b/100%25%23%3F%C3%A9.txt"
        );
    }
}
