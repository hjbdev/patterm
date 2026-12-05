//! What code mode may call without asking: the owner's saved policy for a
//! tool, else its default.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use patterm_protocol::conversation::Permission;
use patterm_protocol::harness_host::PermissionReply;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::oneshot;

use super::code_mode::Deadline;
use super::registry::{Effect, Tool};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::time::now_iso;

/// Patterm's own tools, among the MCP servers code mode reaches.
pub const PATTERM_SERVER: &str = "patterm";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Allow,
    Ask,
    Deny,
}

impl Policy {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "allow" => Some(Self::Allow),
            "ask" => Some(Self::Ask),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    /// A Patterm tool's default: destructive tools ask, others run.
    pub fn default_for(tool: &Tool) -> Self {
        if tool.effect == Effect::Destructive {
            Self::Ask
        } else {
            Self::Allow
        }
    }
}

/// The saved policies for Patterm's tools, read once per `help` or
/// `execute`.
pub struct Policies(HashMap<String, Policy>);

impl Policies {
    pub async fn load(db: &Database) -> AppResult<Self> {
        #[derive(sqlx::FromRow)]
        struct Saved {
            tool_name: String,
            policy: String,
        }
        let rows = sqlx::query_as::<_, Saved>(
            "select tool_name, policy from mcp_tool_permissions where server_key = ?",
        )
        .bind(PATTERM_SERVER)
        .fetch_all(db.read())
        .await?;
        Ok(Self(
            rows.into_iter()
                .filter_map(|row| Policy::parse(&row.policy).map(|policy| (row.tool_name, policy)))
                .collect(),
        ))
    }

    pub fn effective(&self, tool: &Tool) -> Policy {
        self.0
            .get(tool.name)
            .copied()
            .unwrap_or_else(|| Policy::default_for(tool))
    }
}

/// Whether code mode may run `tool` now, or why not. A tool that asks
/// waits for the calling agent's user to approve it in the conversation,
/// with `deadline` paused meanwhile; without an agent, the owner allows it
/// in settings first.
pub async fn authorize(
    app: &App,
    tool: &Tool,
    args: &Value,
    process_id: Option<&str>,
    deadline: &Deadline,
) -> AppResult<Result<(), String>> {
    let saved: Option<String> = sqlx::query_scalar(
        "select policy from mcp_tool_permissions where server_key = ? and tool_name = ?",
    )
    .bind(PATTERM_SERVER)
    .bind(tool.name)
    .fetch_optional(app.db.read())
    .await?;
    let policy = saved
        .as_deref()
        .and_then(Policy::parse)
        .unwrap_or_else(|| Policy::default_for(tool));
    match policy {
        Policy::Allow => Ok(Ok(())),
        Policy::Deny => Ok(Err(format!(
            "Tool {PATTERM_SERVER}.{} is blocked by your MCP tool permission settings.",
            tool.name
        ))),
        Policy::Ask => match process_id {
            None => Ok(Err(format!(
                "Tool {PATTERM_SERVER}.{} requires approval. Allow it in Settings → MCP servers first.",
                tool.name
            ))),
            Some(process_id) => {
                let _paused = deadline.pause();
                Ok(app.approvals.ask(app, process_id, tool, args).await)
            }
        },
    }
}

/// Request IDs of Patterm's own approvals, as the TypeScript server named
/// them, so a reply finds its way here rather than to the harness.
pub const APPROVAL_ID_PREFIX: &str = "patterm_mcp_perm_";

/// Code-mode calls waiting for the user's approval, shown as permissions in
/// the calling agent's conversation (TypeScript `McpPermissionGate`).
#[derive(Default)]
pub struct Approvals {
    pending: Mutex<HashMap<String, Pending>>,
}

struct Pending {
    process_id: String,
    /// `mcp_tool_permissions.server_key`: `patterm`, or an external
    /// server's ID.
    server_key: String,
    tool_name: String,
    permission: Permission,
    decide: oneshot::Sender<Decision>,
}

enum Decision {
    Allow,
    Deny(Option<String>),
    Cancelled,
}

/// Removes a waiting approval when the call stops waiting, answered or not.
struct Waiting<'a> {
    app: &'a App,
    approvals: &'a Approvals,
    id: String,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Some(pending) = self.approvals.take(&self.id) {
            changed(self.app.clone(), pending.process_id);
        }
    }
}

impl Approvals {
    pub fn handles(request_id: &str) -> bool {
        request_id.starts_with(APPROVAL_ID_PREFIX)
    }

    async fn ask(
        &self,
        app: &App,
        process_id: &str,
        tool: &Tool,
        args: &Value,
    ) -> Result<(), String> {
        let hint = match tool.effect {
            Effect::Destructive => format!("Destructive tool on {PATTERM_SERVER}"),
            Effect::Write => format!("Write tool on {PATTERM_SERVER}"),
            Effect::Read => format!("Tool on {PATTERM_SERVER}"),
        };
        let ask = Ask {
            server_key: PATTERM_SERVER,
            server_name: PATTERM_SERVER,
            tool_name: tool.name,
            description: tool.description,
            hint,
        };
        self.wait(app, process_id, &ask, args).await
    }

    /// Asks the user to approve one call to an external server's tool
    /// whose policy is ask, pausing the program's deadline meanwhile.
    pub async fn ask_external(
        &self,
        app: &App,
        process_id: &str,
        ask: &Ask<'_>,
        args: &Value,
        deadline: &Deadline,
    ) -> Result<(), String> {
        let _paused = deadline.pause();
        self.wait(app, process_id, ask, args).await
    }

    async fn wait(
        &self,
        app: &App,
        process_id: &str,
        ask: &Ask<'_>,
        args: &Value,
    ) -> Result<(), String> {
        let id = format!("{APPROVAL_ID_PREFIX}{}", uuid::Uuid::new_v4());
        let (decide, decision) = oneshot::channel();
        lock(&self.pending).insert(
            id.clone(),
            Pending {
                process_id: process_id.to_owned(),
                server_key: ask.server_key.to_owned(),
                tool_name: ask.tool_name.to_owned(),
                permission: card(&id, ask, args),
                decide,
            },
        );
        let _waiting = Waiting {
            app,
            approvals: self,
            id,
        };
        changed(app.clone(), process_id.to_owned());
        let label = format!("{}.{}", ask.server_name, ask.tool_name);
        match decision.await {
            Ok(Decision::Allow) => Ok(()),
            Ok(Decision::Deny(Some(reason))) => Err(format!("User denied {label}: {reason}")),
            Ok(Decision::Deny(None)) => Err(format!("User denied {label}.")),
            Ok(Decision::Cancelled) | Err(_) => Err(format!("Approval for {label} was cancelled.")),
        }
    }

    /// The approvals an agent's conversation shows.
    pub fn pending_for(&self, process_id: &str) -> Vec<Permission> {
        let mut pending: Vec<(String, Permission)> = lock(&self.pending)
            .iter()
            .filter(|(_, pending)| pending.process_id == process_id)
            .map(|(id, pending)| (id.clone(), pending.permission.clone()))
            .collect();
        pending.sort_by(|a, b| a.0.cmp(&b.0));
        pending
            .into_iter()
            .map(|(_, permission)| permission)
            .collect()
    }

    /// Answers an approval. False when it no longer waits, or belongs to
    /// another agent.
    pub async fn reply(
        &self,
        app: &App,
        process_id: &str,
        request_id: &str,
        reply: &PermissionReply,
    ) -> AppResult<bool> {
        let pending = {
            let mut waiting = lock(&self.pending);
            match waiting.get(request_id) {
                Some(pending) if pending.process_id == process_id => waiting.remove(request_id),
                _ => None,
            }
        };
        let Some(pending) = pending else {
            return Ok(false);
        };
        let decision = match reply {
            PermissionReply::Reject { message } => Decision::Deny(
                message
                    .as_deref()
                    .map(str::trim)
                    .filter(|message| !message.is_empty())
                    .map(str::to_owned),
            ),
            PermissionReply::Always => {
                allow_always(&app.db, &pending.server_key, &pending.tool_name).await?;
                Decision::Allow
            }
            PermissionReply::Once => Decision::Allow,
        };
        let _ = pending.decide.send(decision);
        changed(app.clone(), pending.process_id);
        Ok(true)
    }

    /// The agent stopped: its calls stop waiting.
    pub fn cancel_for(&self, app: &App, process_id: &str) {
        let cancelled: Vec<Pending> = {
            let mut waiting = lock(&self.pending);
            let ids: Vec<String> = waiting
                .iter()
                .filter(|(_, pending)| pending.process_id == process_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter().filter_map(|id| waiting.remove(id)).collect()
        };
        if cancelled.is_empty() {
            return;
        }
        for pending in cancelled {
            let _ = pending.decide.send(Decision::Cancelled);
        }
        changed(app.clone(), process_id.to_owned());
    }

    fn take(&self, id: &str) -> Option<Pending> {
        lock(&self.pending).remove(id)
    }
}

/// Tells the agent service its approvals changed.
fn changed(app: App, process_id: String) {
    tokio::spawn(async move {
        app.agents.approvals_changed(&app, &process_id).await;
    });
}

async fn allow_always(db: &Database, server_key: &str, tool_name: &str) -> AppResult<()> {
    sqlx::query(
        "insert into mcp_tool_permissions (server_key, tool_name, policy, updated_at)
         values (?, ?, 'allow', ?)
         on conflict (server_key, tool_name) do update set policy = excluded.policy,
           updated_at = excluded.updated_at",
    )
    .bind(server_key)
    .bind(tool_name)
    .bind(now_iso())
    .execute(db.write())
    .await?;
    Ok(())
}

/// One tool call waiting on the user, for its permission card.
pub struct Ask<'a> {
    pub server_key: &'a str,
    pub server_name: &'a str,
    pub tool_name: &'a str,
    pub description: &'a str,
    /// "Destructive tool on …", "Write tool on …" or "Tool on …".
    pub hint: String,
}

/// The approval as a permission card, worded as the TypeScript server did.
fn card(id: &str, ask: &Ask<'_>, args: &Value) -> Permission {
    let first_sentence = first_sentence(ask.description.trim());
    let detail = if first_sentence.is_empty() {
        ask.hint.clone()
    } else {
        format!("{} — {first_sentence}", ask.hint)
    };
    Permission {
        id: id.to_owned(),
        action: format!("{}.{}", ask.server_name, ask.tool_name),
        tool_kind: Some("mcp".to_owned()),
        resources: arg_summary(args),
        once: Some(true),
        always: Some(true),
        always_label: Some("Always allow".to_owned()),
        once_label: Some("Allow once".to_owned()),
        reject_label: Some("Deny".to_owned()),
        detail: Some(detail),
        command: None,
        cwd: None,
        patch: None,
        plan: None,
        feedback: Some(true),
    }
}

/// Up to the first ". " followed by whitespace, as TypeScript's
/// `split(/(?<=\.)\s/)[0]`.
fn first_sentence(text: &str) -> &str {
    let bytes = text.as_bytes();
    for (index, character) in text.char_indices() {
        if character.is_whitespace() && index > 0 && bytes[index - 1] == b'.' {
            return &text[..index];
        }
    }
    text
}

fn arg_summary(args: &Value) -> Vec<String> {
    let Value::Object(args) = args else {
        return Vec::new();
    };
    args.iter()
        .take(6)
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let preview = if compact.encode_utf16().count() > 100 {
                let cut: String = compact.chars().take(99).collect();
                format!("{cut}…")
            } else {
                compact
            };
            format!("{key}: {preview}")
        })
        .collect()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
