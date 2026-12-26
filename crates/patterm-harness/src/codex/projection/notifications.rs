//! App-server notifications: the agent's own items and deltas, and its
//! subagents' rows nested under the item that spawned them.

use serde_json::Value;

use super::{BufferedChild, CodexProjection, PENDING_CHILD_EVENTS, items, notices, views};
use crate::codex::CodexSnapshot;
use crate::projection::{Message, MessageKind, Role};

const PENDING_THREADS: usize = 64;

impl CodexProjection {
    pub(super) fn notification(
        &mut self,
        method: &str,
        params: &Value,
        driver: &CodexSnapshot,
        merging: bool,
    ) -> bool {
        if method == "thread/started" {
            return self.note_thread_started(&params["thread"]);
        }
        if let Some(thread) = params["threadId"].as_str()
            && thread != self.thread_id
        {
            if self.verified_parent(&driver.subagents, thread).is_some()
                && self.anchor_for(&driver.subagents, thread).is_some()
            {
                return self.child_event(thread, method, params, driver, merging);
            }
            self.buffer_child(thread, method, params, merging);
            return false;
        }
        match method {
            "thread/goal/updated" => {
                let goal = crate::codex::threads::goal(&params["goal"]);
                self.goals.observe(goal.as_ref().map(views::goal), false);
                true
            }
            "thread/goal/cleared" => {
                self.goals.observe(None, false);
                true
            }
            "item/started" | "item/completed" => {
                let Some(mut message) = self.project(&params["item"]) else {
                    return false;
                };
                items::item_times(method, params, &mut message);
                let root = self.thread_id.clone();
                let started = self.observe_message_spawn(&root, &message);
                // Only a snapshot carries the task list, so a task's row
                // asks for one.
                let task = matches!(
                    message.tool.as_ref().map(|tool| tool.name.as_str()),
                    Some("agent" | "subAgentActivity")
                ) || self.terminal(&message.id).is_some();
                self.replace(message, false, merging);
                !started.is_empty() || task
            }
            "item/fileChange/patchUpdated" => {
                if let Some(message) = items::patch_updated(params) {
                    self.replace(message, false, merging);
                }
                false
            }
            "turn/plan/updated" => {
                if let Some(message) = notices::plan(params) {
                    self.replace(message, false, merging);
                }
                false
            }
            "error" => {
                if let Some(message) = notices::error(params) {
                    self.replace(message, false, merging);
                }
                false
            }
            // The tasks and a proposed plan are read again once the turn
            // stops working.
            "turn/started" => false,
            "turn/completed" => true,
            "thread/status/changed" => match params["status"]["type"].as_str() {
                Some("active") => params["status"]["activeFlags"]
                    .as_array()
                    .is_some_and(|flags| {
                        flags
                            .iter()
                            .any(|flag| flag == "waitingOnApproval" || flag == "waitingOnUserInput")
                    }),
                Some("systemError") => true,
                Some("idle" | "notLoaded") => driver.active_turn.is_none(),
                _ => false,
            },
            _ => {
                if let Some(delta) = items::delta(method, params) {
                    match delta.tool {
                        Some(tool) if self.transcript.get(delta.id).is_none() => {
                            self.replace(
                                items::placeholder(delta.id, tool, delta.delta, None),
                                true,
                                merging,
                            );
                        }
                        _ => self.append(delta.id, delta.delta, None, merging),
                    }
                } else if let Some(message) = notices::notice(method, params) {
                    self.replace(message, false, merging);
                }
                false
            }
        }
    }

    // A thread announces its immediate native parent. A child can arrive
    // before its parent or its spawn row; it stays hidden or buffered until
    // both are verified, never guessed onto the newest spawn.
    fn note_thread_started(&mut self, thread: &Value) -> bool {
        let (Some(id), Some(parent)) = (thread["id"].as_str(), thread["parentThreadId"].as_str())
        else {
            return false;
        };
        let label = ["agentNickname", "agentRole"].iter().find_map(|key| {
            thread[*key]
                .as_str()
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(str::to_owned)
        });
        self.note_evidence(parent, id, None, label)
    }

    pub(super) fn buffer_child(
        &mut self,
        thread: &str,
        method: &str,
        params: &Value,
        merging: bool,
    ) {
        if !self.pending.contains_key(thread) && self.pending.len() >= PENDING_THREADS {
            return;
        }
        let queue = self.pending.entry(thread.to_owned()).or_default();
        if queue.len() >= PENDING_CHILD_EVENTS {
            queue.pop_front();
        }
        queue.push_back(BufferedChild {
            method: method.to_owned(),
            params: params.clone(),
            merging,
        });
    }

    pub(super) fn flush_pending(&mut self, driver: &CodexSnapshot) -> bool {
        let mut pending = false;
        loop {
            let ready: Vec<String> = self
                .pending
                .keys()
                .filter(|thread| {
                    self.verified_parent(&driver.subagents, thread).is_some()
                        && self.anchor_for(&driver.subagents, thread).is_some()
                })
                .cloned()
                .collect();
            if ready.is_empty() {
                break;
            }
            for thread in ready {
                let Some(events) = self.pending.remove(&thread) else {
                    continue;
                };
                for event in events {
                    let merging = event.merging && !self.seed_finished;
                    if self.child_event(&thread, &event.method, &event.params, driver, merging) {
                        pending = true;
                    }
                }
            }
        }
        pending
    }

    // A verified subagent's rows nest under its verified parent spawn row,
    // keyed by its own thread so equal item IDs never collide across threads.
    // Its turns are its own and never settle the agent's.
    pub(super) fn child_event(
        &mut self,
        thread: &str,
        method: &str,
        params: &Value,
        driver: &CodexSnapshot,
        merging: bool,
    ) -> bool {
        if self.verified_parent(&driver.subagents, thread).is_none() {
            return false;
        }
        let Some(anchor) = self.anchor_for(&driver.subagents, thread) else {
            return false;
        };
        if matches!(
            method,
            "turn/started" | "turn/completed" | "thread/status/changed"
        ) {
            // The driver announces its own descendants' changes.
            let known = driver
                .subagents
                .iter()
                .any(|subagent| subagent.thread_id == thread);
            return !known;
        }
        match method {
            "item/started" | "item/completed" => {
                let Some(mut message) = self.project(&params["item"]) else {
                    return false;
                };
                items::item_times(method, params, &mut message);
                let source = thread.to_owned();
                self.observe_message_spawn(&source, &message);
                message.id = self.scoped_id(&source, &message.id);
                message.parent_id = Some(anchor);
                let task = matches!(
                    message.tool.as_ref().map(|tool| tool.name.as_str()),
                    Some("agent" | "subAgentActivity")
                );
                self.child_rows.insert(&message.id);
                self.replace(message, false, merging);
                task
            }
            "item/fileChange/patchUpdated" => {
                if let Some(mut message) = items::patch_updated(params) {
                    let raw = message.id.clone();
                    message.id = self.scoped_id(thread, &raw);
                    message.parent_id = Some(anchor);
                    self.child_rows.insert(&message.id);
                    self.replace(message, false, merging);
                }
                false
            }
            _ => {
                let Some(delta) = items::delta(method, params) else {
                    return false;
                };
                let scoped = self.scoped_id(thread, delta.id);
                // A delta before its item starts would otherwise make an
                // unnested row in the main transcript.
                if self.child_rows.contains(&scoped) || self.transcript.get(&scoped).is_some() {
                    self.append(&scoped, delta.delta, Some(&anchor), merging);
                } else {
                    self.child_rows.insert(&scoped);
                    let placeholder = delta.tool.is_some();
                    let message = match delta.tool {
                        Some(tool) => items::placeholder(&scoped, tool, delta.delta, Some(&anchor)),
                        None => Message {
                            parent_id: Some(anchor),
                            ..Message::new(&scoped, Role::Assistant, MessageKind::Text, delta.delta)
                        },
                    };
                    self.replace(message, placeholder, merging);
                }
                false
            }
        }
    }
}
