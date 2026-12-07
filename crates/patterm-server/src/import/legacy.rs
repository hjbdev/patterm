//! TypeScript's packed agent state, decoded for the Rust schema
//! (IMPORT.md, "Transforms").
//!
//! TypeScript kept an Integrated agent's host bookkeeping in
//! `processes.argv` (`[executable, host kind, socket, pid, config]`, plus
//! `--patterm-hibernated`) before `sessions.runtime_state` existed, and
//! resolved the two with `resolveSessionRuntimeState`. The host those
//! fields described died with the TypeScript server, so the import keeps
//! what outlives it (the host kind, the executable, hibernation) and, for
//! Codex, the settings Rust restores from `runtime_state.saved`.
//!
//! Argv may carry identities: nothing here is logged.

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

/// `SupervisedHostKind`: argv packed by a supervised host has one of these
/// at position 1.
const HOST_KINDS: [&str; 3] = ["claude-host", "app-server", "acp-host"];
const HIBERNATED: &str = "--patterm-hibernated";
/// Host fields that only meant something while the TypeScript host ran.
const DEAD_FIELDS: [&str; 4] = ["socketPath", "pid", "configPath", "adapterData"];

/// The SQL test for argv a supervised host packed.
pub const PACKED_ARGV: &str =
    "json_valid(argv) and json_extract(argv, '$[1]') in ('claude-host', 'app-server', 'acp-host')";

/// `parseArgvArray`: the string items of a JSON array, or nothing.
pub fn argv(raw: &str) -> Vec<String> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::String(item) => Some(item),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether a supervised host packed this argv.
pub fn packed(argv: &[String]) -> bool {
    argv.get(1)
        .is_some_and(|kind| HOST_KINDS.contains(&kind.as_str()))
}

/// The process's real command argv, without the host's bookkeeping: the
/// first five positions and the hibernation marker.
pub fn strip(argv: &[String]) -> String {
    let rest: Vec<&String> = argv
        .iter()
        .skip(5)
        .filter(|item| item.as_str() != HIBERNATED)
        .collect();
    serde_json::to_string(&rest).unwrap_or_else(|_| "[]".into())
}

/// The session's settings that Rust's Codex launch restores from `saved`
/// (`patterm-host`'s Codex `saved`), from the session's columns and
/// TypeScript's `adapterData`.
pub struct CodexColumns<'a> {
    pub model: Option<&'a str>,
    pub reasoning: Option<&'a str>,
    pub service_tier: Option<&'a str>,
}

/// `resolveSessionRuntimeState` over the stored JSON and the process's
/// argv, rewritten for Rust: dead host fields go, and Codex's settings move
/// to `saved`. `None` when there's nothing to keep.
pub fn runtime_state(
    stored: Option<&str>,
    argv: &[String],
    codex: &CodexColumns<'_>,
) -> Option<String> {
    let stored = stored
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        });
    let packed_kind = argv.get(1).filter(|_| packed(argv)).cloned();
    let executable = argv.first().filter(|item| !item.is_empty()).cloned();
    let hibernated = argv.iter().any(|item| item == HIBERNATED);
    let mut state = match stored {
        Some(mut state) => {
            if !state.contains_key("executable")
                && let Some(executable) = executable
            {
                state.insert("executable".into(), executable.into());
            }
            if !state.contains_key("hibernatedAt") {
                state.insert(
                    "hibernatedAt".into(),
                    if hibernated { "".into() } else { Value::Null },
                );
            }
            state
        }
        None => {
            let mut state = Map::new();
            if let Some(kind) = packed_kind {
                state.insert("hostKind".into(), kind.into());
            }
            if let Some(executable) = executable {
                state.insert("executable".into(), executable.into());
            }
            if hibernated {
                state.insert("hibernatedAt".into(), "".into());
            }
            state
        }
    };
    let adapter = state
        .get("adapterData")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for field in DEAD_FIELDS {
        state.remove(field);
    }
    if state.get("hibernatedAt").is_some_and(Value::is_null) {
        state.remove("hibernatedAt");
    }
    if state.get("hostKind").and_then(Value::as_str) == Some("app-server") {
        state.insert(
            "saved".into(),
            json!({
                "model": codex.model,
                "effort": codex.reasoning,
                "service_tier": codex.service_tier,
                "service_tier_explicit": adapter.get("serviceTierExplicit") == Some(&Value::Bool(true)),
                "plan_mode": adapter.get("collaborationMode").and_then(Value::as_str) == Some("plan"),
                "answered_plan": adapter.get("answeredPlanId").and_then(Value::as_str),
            }),
        );
    }
    (!state.is_empty()).then(|| Value::Object(state).to_string())
}

/// TypeScript's fallback ID for a held prompt with no client message ID.
pub fn held_fallback(message_id: &str) -> bool {
    message_id.starts_with("held_")
}

/// A stable native ID for a `held_<uuid>` prompt that was never sent: the
/// Claude and ACP hosts take only UUIDs. Derived from the row, so a rerun
/// of the import mints the same one; shaped as a version 4 UUID.
pub fn native_message_id(process_id: &str, message_id: &str) -> String {
    let digest = Sha256::new()
        .chain_update(b"patterm-import-held-prompt\0")
        .chain_update(process_id.as_bytes())
        .chain_update(b"\0")
        .chain_update(message_id.as_bytes())
        .finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).hyphenated().to_string()
}

/// A held prompt's payload with its own message ID renamed, if it names it.
pub fn rename_in_payload(payload: &str, from: &str, to: &str) -> Option<String> {
    let mut value: Value = serde_json::from_str(payload).ok()?;
    let id = value.get_mut("messageId")?;
    if id.as_str() != Some(from) {
        return None;
    }
    *id = to.into();
    Some(value.to_string())
}
