//! App-server notifications: the agent's own items and deltas, and its
//! subagents' rows nested under the item that spawned them.

use serde_json::Value;

use super::{CodexProjection, items, notices, spawned, subagent_start, views};
use crate::codex::CodexSnapshot;
use crate::projection::{Message, MessageKind, Role};

impl CodexProjection {
    pub(super) fn notification(
        &mut self,
        method: &str,
        params: &Value,
        driver: &CodexSnapshot,
        merging: bool,
    ) -> bool {
        if method == "thread/started" {
            self.nest_started(&params["thread"]);
            return false;
        }
        if let Some(thread) = params["threadId"].as_str()
            && thread != self.thread_id
        {
            return self.child_notification(thread, method, params, driver, merging);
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
                let started = spawned(std::slice::from_ref(&message));
                for (thread, item) in &started {
                    self.set_child(thread.clone(), item.clone());
                }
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

    // A subagent thread may start before its spawnAgent item names it; it
    // nests under the newest spawn until the item does.
    fn nest_started(&mut self, thread: &Value) {
        let (Some(id), Some(parent)) = (thread["id"].as_str(), thread["parentThreadId"].as_str())
        else {
            return;
        };
        if parent != self.thread_id || self.child(id).is_some() {
            return;
        }
        let spawn = self.transcript.messages().iter().rev().find(|row| {
            let input = row.tool.as_ref().and_then(|tool| tool.input.as_ref());
            input.is_some_and(|input| input["tool"] == "spawnAgent")
                || subagent_start(row).is_some()
        });
        if let Some(spawn) = spawn.map(|row| row.id.clone()) {
            self.set_child(id.to_owned(), spawn);
        }
    }

    // Subagent threads add rows nested under the item that spawned them.
    // Their turns are theirs alone and never settle the agent's.
    fn child_notification(
        &mut self,
        thread: &str,
        method: &str,
        params: &Value,
        driver: &CodexSnapshot,
        merging: bool,
    ) -> bool {
        let parent = self.child(thread).map(str::to_owned);
        if matches!(
            method,
            "turn/started" | "turn/completed" | "thread/status/changed"
        ) {
            // The driver announces its own descendants' changes.
            let known = driver
                .subagents
                .iter()
                .any(|subagent| subagent.thread_id == thread);
            return parent.is_some() && !known;
        }
        let Some(parent) = parent else {
            return false;
        };
        let nested = |mut message: Message| {
            message.parent_id = Some(parent.clone());
            message
        };
        match method {
            "item/started" | "item/completed" => {
                if let Some(mut message) = self.project(&params["item"]) {
                    items::item_times(method, params, &mut message);
                    self.child_rows.insert(&message.id);
                    self.replace(nested(message), false, merging);
                }
            }
            "item/fileChange/patchUpdated" => {
                if let Some(message) = items::patch_updated(params) {
                    self.child_rows.insert(&message.id);
                    self.replace(nested(message), false, merging);
                }
            }
            _ => {
                let Some(delta) = items::delta(method, params) else {
                    return false;
                };
                // A delta before its item starts would otherwise make an
                // unnested row in the main transcript.
                if self.child_rows.contains(delta.id) || self.transcript.get(delta.id).is_some() {
                    self.append(delta.id, delta.delta, Some(&parent), merging);
                } else {
                    self.child_rows.insert(delta.id);
                    let placeholder = delta.tool.is_some();
                    let message = match delta.tool {
                        Some(tool) => {
                            items::placeholder(delta.id, tool, delta.delta, Some(&parent))
                        }
                        None => nested(Message::new(
                            delta.id,
                            Role::Assistant,
                            MessageKind::Text,
                            delta.delta,
                        )),
                    };
                    self.replace(message, placeholder, merging);
                }
            }
        }
        false
    }
}
