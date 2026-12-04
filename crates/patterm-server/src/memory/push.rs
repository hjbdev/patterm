//! Keeps the assistant's and bots' saved memory current in their own
//! conversations, so they never spend a tool call per message checking it.
//! A port of `MemoryPushService.ts`, plus the Claude prompt hook's settings
//! from `ClaudeStreamService.ts`.
//!
//! Before each prompt the harness gets what changed since the
//! conversation's last update, through its native hidden context: Claude's
//! `UserPromptSubmit` hook file, Codex's injected items, OpenCode's memory
//! entry. After a failed update it gets the whole current state. What each
//! process received is kept in memory only: after a restart it gets the
//! whole memory once more, which is always safe.

use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::db;
use serde_json::{Value, json};

use super::{MemoryCaller, Role, pushed};
use crate::database::APP_READ;

/// What a harness adds to an agent's context before a prompt.
#[derive(Clone, Debug)]
pub struct MemoryUpdate {
    /// What changed since the last update the agent accepted, the whole
    /// memory when `full`, or `None` when nothing did.
    pub changes: Option<String>,
    pub full: bool,
    /// The whole current memory, for an agent whose context lost earlier
    /// updates in compaction (Claude's hook leaves it again then). Present
    /// whenever `changes` is; the same text when `full`.
    pub snapshot: Option<String>,
}

#[derive(Clone, Copy)]
struct Delivered {
    enabled: bool,
    revision: i64,
}

/// What each process last received, and one update at a time per process.
#[derive(Default)]
pub struct MemoryPush {
    delivered: Mutex<HashMap<String, Delivered>>,
    chains: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl MemoryPush {
    /// Brings `process_id`'s memory up to date with `send`, before its
    /// prompt goes. Only the assistant and bots get updates; for anyone
    /// else `send` isn't called. Updates for one process run in call order.
    /// A failed update is logged and the next prompt sends the whole current
    /// state; it never holds the prompt back, so this returns nothing.
    pub async fn deliver<F, Fut, E>(&self, process_id: &str, send: F)
    where
        F: FnOnce(MemoryUpdate) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Display,
    {
        let chain = Arc::clone(
            self.chains
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(process_id.to_owned())
                .or_default(),
        );
        let turn = chain.lock().await;
        if let Err(error) = self.update(process_id, send).await {
            // A failed update may have changed the agent's context partly,
            // so what it holds is unknown: send the whole state next time.
            self.delivered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(process_id);
            tracing::warn!(process_id, %error, "memory.push_failed");
        }
        drop(turn);
        let mut chains = self.chains.lock().unwrap_or_else(PoisonError::into_inner);
        // The map's entry and this call's are the only holders when nothing
        // else is queued.
        if Arc::strong_count(&chain) == 2 {
            chains.remove(process_id);
        }
    }

    /// Forgets what a process received, such as when it exits.
    pub fn forget(&self, process_id: &str) {
        self.delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(process_id);
    }

    async fn update<F, Fut, E>(&self, process_id: &str, send: F) -> Result<(), String>
    where
        F: FnOnce(MemoryUpdate) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Display,
    {
        let Some(caller) = push_caller(process_id).await.map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let last = self
            .delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(process_id)
            .copied();
        // A switch change, either way, sends the whole new state.
        let since = last.filter(|last| last.enabled).map(|last| last.revision);
        let current = pushed(&caller, since).await.map_err(|e| e.to_string())?;
        let changes = if last.is_some_and(|last| !last.enabled) && !current.enabled {
            None
        } else {
            Some(current.text.clone()).filter(|text| !text.is_empty())
        };
        let full = changes.is_some() && current.full;
        let snapshot = match &changes {
            None => None,
            Some(changes) if full => Some(changes.clone()),
            Some(_) => Some(pushed(&caller, None).await.map_err(|e| e.to_string())?.text),
        };
        send(MemoryUpdate {
            changes,
            full,
            snapshot,
        })
        .await
        .map_err(|e| e.to_string())?;
        self.delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                process_id.to_owned(),
                Delivered {
                    enabled: current.enabled,
                    revision: current.revision,
                },
            );
        Ok(())
    }
}

/// The assistant or bot session running in `process_id`, if any.
async fn push_caller(process_id: &str) -> laravel::Result<Option<MemoryCaller>> {
    let row = db::connection(APP_READ)?
        .query(
            "select id, session_role, bot_id, harness from sessions
             where process_id = ? and session_role in ('assistant', 'bot') and exited_at is null
             order by started_at desc limit 1",
        )
        .bind(process_id.to_owned())
        .select_one_as::<(String, String, Option<String>, Option<String>)>()
        .await?;
    let Some((session_id, role, bot_id, harness)) = row else {
        return Ok(None);
    };
    if role == "assistant" {
        return Ok(Some(MemoryCaller {
            role: Role::Assistant,
            bot: None,
            project_id: None,
            session_id: Some(session_id),
            name: None,
            harness,
        }));
    }
    let Some(bot_id) = bot_id else {
        return Ok(None);
    };
    Ok(Some(MemoryCaller {
        role: Role::Bot,
        bot: Some(bot_id.clone()),
        project_id: None,
        session_id: Some(session_id),
        name: Some(bot_id),
        harness,
    }))
}

/// Whether Patterm can keep memory current in this harness's Integrated
/// conversations. Claude's hook runs in a POSIX shell.
pub fn supported(harness: Option<&str>) -> bool {
    matches!(harness, Some("opencode" | "codex")) || (harness == Some("claude") && cfg!(unix))
}

/// The Claude `--settings` that add a `UserPromptSubmit` hook printing the
/// memory the driver left at `hook_path`, at most once: renaming the file
/// takes it, so a later prompt never repeats it.
pub fn claude_hook_settings(hook_path: &Path) -> Value {
    let path = hook_path.to_string_lossy();
    let quoted = format!("'{}'", path.replace('\'', "'\\''"));
    let command = format!(
        "cat >/dev/null; f={quoted}; if mv \"$f\" \"$f.$$\" 2>/dev/null; then cat \"$f.$$\"; rm -f \"$f.$$\"; fi"
    );
    json!({ "hooks": { "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": command }] }] } })
}
