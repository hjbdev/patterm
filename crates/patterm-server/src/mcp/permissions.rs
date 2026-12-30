//! What code mode may call without asking: the owner's saved policy for a
//! tool, else its default.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use patterm_protocol::conversation::Permission;
use patterm_protocol::harness_host::PermissionReply;
use patterm_protocol::mcp_servers::McpToolPolicy;
use serde_json::Value;
use tokio::sync::oneshot;

use super::code_mode::Deadline;
use super::registry::{Effect, Tool};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::time::now_iso;
use crate::util::lock;

/// Patterm's own tools, among the MCP servers code mode reaches.
pub const PATTERM_SERVER: &str = "patterm";

/// Parses a stored policy string from `mcp_tool_permissions`.
pub fn parse_policy(text: &str) -> Option<McpToolPolicy> {
    match text {
        "allow" => Some(McpToolPolicy::Allow),
        "ask" => Some(McpToolPolicy::Ask),
        "deny" => Some(McpToolPolicy::Deny),
        _ => None,
    }
}

/// Serializes an [`McpToolPolicy`] for storage in `mcp_tool_permissions`.
pub fn policy_text(policy: McpToolPolicy) -> &'static str {
    match policy {
        McpToolPolicy::Allow => "allow",
        McpToolPolicy::Ask => "ask",
        McpToolPolicy::Deny => "deny",
    }
}

/// A Patterm tool's default policy: destructive tools ask, others run.
pub fn default_policy(tool: &Tool) -> McpToolPolicy {
    if tool.effect == Effect::Destructive {
        McpToolPolicy::Ask
    } else {
        McpToolPolicy::Allow
    }
}

/// Saved tool policies, by server key (a server ID, or `patterm`).
pub async fn server_policies(
    db: &Database,
    server_key: &str,
) -> AppResult<BTreeMap<String, McpToolPolicy>> {
    #[derive(sqlx::FromRow)]
    struct Saved {
        tool_name: String,
        policy: String,
    }
    let rows = sqlx::query_as::<_, Saved>(
        "select tool_name, policy from mcp_tool_permissions where server_key = ?",
    )
    .bind(server_key)
    .fetch_all(db.read())
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| parse_policy(&row.policy).map(|policy| (row.tool_name, policy)))
        .collect())
}

/// How many policies each server key has saved.
pub async fn policy_counts(db: &Database) -> AppResult<BTreeMap<String, u32>> {
    #[derive(sqlx::FromRow)]
    struct Count {
        server_key: String,
        count: i64,
    }
    let rows = sqlx::query_as::<_, Count>(
        "select server_key, count(*) as count from mcp_tool_permissions group by server_key",
    )
    .fetch_all(db.read())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.server_key, u32::try_from(row.count).unwrap_or(u32::MAX)))
        .collect())
}

/// Returns a single saved policy override for `server_key` / `tool_name`.
pub async fn tool_policy(
    db: &Database,
    server_key: &str,
    tool_name: &str,
) -> AppResult<Option<McpToolPolicy>> {
    let saved: Option<String> = sqlx::query_scalar(
        "select policy from mcp_tool_permissions where server_key = ? and tool_name = ?",
    )
    .bind(server_key)
    .bind(tool_name)
    .fetch_optional(db.read())
    .await?;
    Ok(saved.as_deref().and_then(parse_policy))
}

/// Saves a tool's policy, or clears it back to the default.
pub async fn set_tool_policy(
    db: &Database,
    server_key: &str,
    tool_name: &str,
    policy: Option<McpToolPolicy>,
) -> AppResult<()> {
    match policy {
        None => {
            sqlx::query("delete from mcp_tool_permissions where server_key = ? and tool_name = ?")
                .bind(server_key)
                .bind(tool_name)
                .execute(db.write())
                .await?;
        }
        Some(policy) => {
            sqlx::query(
                "insert into mcp_tool_permissions (server_key, tool_name, policy, updated_at)
                 values (?, ?, ?, ?)
                 on conflict(server_key, tool_name) do update
                   set policy = excluded.policy, updated_at = excluded.updated_at",
            )
            .bind(server_key)
            .bind(tool_name)
            .bind(policy_text(policy))
            .bind(now_iso())
            .execute(db.write())
            .await?;
        }
    }
    Ok(())
}

/// The saved policies for Patterm's tools, read once per `help` or
/// `execute`.
pub struct Policies(BTreeMap<String, McpToolPolicy>);

impl Policies {
    pub async fn load(db: &Database) -> AppResult<Self> {
        Ok(Self(server_policies(db, PATTERM_SERVER).await?))
    }

    pub fn effective(&self, tool: &Tool) -> McpToolPolicy {
        self.0
            .get(tool.name)
            .copied()
            .unwrap_or_else(|| default_policy(tool))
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
    let policy = tool_policy(&app.db, PATTERM_SERVER, tool.name)
        .await?
        .unwrap_or_else(|| default_policy(tool));
    match policy {
        McpToolPolicy::Allow => Ok(Ok(())),
        McpToolPolicy::Deny => Ok(Err(format!(
            "Tool {PATTERM_SERVER}.{} is blocked by your MCP tool permission settings.",
            tool.name
        ))),
        McpToolPolicy::Ask => match process_id {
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
    server_name: String,
    tool_name: String,
    destructive: bool,
    untrusted_external_context: bool,
    args: Value,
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

    /// Asks the user (or Auto mode) to approve one concrete Patterm action
    /// proposed while acting in untrusted external-event context (such as
    /// `spawn_agent`, `spawn_process`, or `send_message`). Never offers
    /// `Always allow` so external context cannot silently persist blanket
    /// approval.
    pub async fn ask_action(
        &self,
        app: &App,
        process_id: &str,
        ask: &ActionAsk<'_>,
    ) -> Result<(), String> {
        let id = format!("{APPROVAL_ID_PREFIX}{}", uuid::Uuid::new_v4());
        let (decide, decision) = oneshot::channel();
        let permission = Permission {
            id: id.clone(),
            action: ask.action.to_owned(),
            tool_kind: Some(ask.tool_kind.to_owned()),
            resources: ask.resources.to_vec(),
            once: Some(true),
            always: Some(false),
            always_label: None,
            once_label: Some(ask.once_label.to_owned()),
            reject_label: Some("Deny".to_owned()),
            detail: ask.detail.map(str::to_owned),
            command: ask.command.map(str::to_owned),
            cwd: ask.cwd.map(str::to_owned),
            patch: None,
            plan: None,
            feedback: Some(true),
            auto_reason: None,
        };
        lock(&self.pending).insert(
            id.clone(),
            Pending {
                process_id: process_id.to_owned(),
                server_key: PATTERM_SERVER.to_owned(),
                server_name: PATTERM_SERVER.to_owned(),
                tool_name: ask.tool_name.to_owned(),
                destructive: ask.destructive,
                untrusted_external_context: true,
                args: ask.args.clone(),
                permission,
                decide,
            },
        );
        let _waiting = Waiting {
            app,
            approvals: self,
            id,
        };
        changed(app.clone(), process_id.to_owned());
        match decision.await {
            Ok(Decision::Allow) => Ok(()),
            Ok(Decision::Deny(Some(reason))) => {
                Err(format!("User denied {}: {reason}", ask.action))
            }
            Ok(Decision::Deny(None)) => Err(format!("User denied {}.", ask.action)),
            Ok(Decision::Cancelled) | Err(_) => {
                Err(format!("Approval for {} was cancelled.", ask.action))
            }
        }
    }

    /// Asks the user to approve creating a Psychoscript automation that uses
    /// `shell`, `fetch`, or an `ask`-policy MCP/Patterm tool, binding the
    /// approval view to the script source, input `args`, and working directory.
    #[allow(clippy::too_many_arguments)]
    pub async fn ask_automation(
        &self,
        app: &App,
        process_id: &str,
        name: &str,
        trigger_summary: &str,
        capabilities: &[String],
        script: &str,
        args: Option<&Value>,
        cwd: Option<&str>,
    ) -> Result<(), String> {
        let id = format!("{APPROVAL_ID_PREFIX}{}", uuid::Uuid::new_v4());
        let (decide, decision) = oneshot::channel();
        let command = match args.filter(|value| !value.is_null()) {
            Some(args) => {
                let pretty =
                    serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string());
                format!("// args:\n{pretty}\n\n{script}")
            }
            None => script.to_owned(),
        };
        let permission = Permission {
            id: id.clone(),
            action: format!("Approve automation: {name}"),
            tool_kind: Some("automation_create".to_owned()),
            resources: capabilities.to_vec(),
            once: Some(true),
            always: Some(false),
            always_label: None,
            once_label: Some("Approve automation".to_owned()),
            reject_label: Some("Deny".to_owned()),
            detail: Some(trigger_summary.to_owned()),
            command: Some(command),
            cwd: cwd.map(str::to_owned),
            patch: None,
            plan: None,
            feedback: Some(true),
            auto_reason: None,
        };
        lock(&self.pending).insert(
            id.clone(),
            Pending {
                process_id: process_id.to_owned(),
                server_key: "automation".to_owned(),
                server_name: "automation".to_owned(),
                tool_name: "automation_create".to_owned(),
                destructive: true,
                untrusted_external_context: false,
                args: args.cloned().unwrap_or(Value::Null),
                permission,
                decide,
            },
        );
        let _waiting = Waiting {
            app,
            approvals: self,
            id,
        };
        changed(app.clone(), process_id.to_owned());
        match decision.await {
            Ok(Decision::Allow) => Ok(()),
            Ok(Decision::Deny(Some(reason))) => {
                Err(format!("User denied automation \"{name}\": {reason}"))
            }
            Ok(Decision::Deny(None)) => Err(format!("User denied automation \"{name}\".")),
            Ok(Decision::Cancelled) | Err(_) => {
                Err(format!("Approval for automation \"{name}\" was cancelled."))
            }
        }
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
        let destructive = ask.hint.starts_with("Destructive ");
        let untrusted_external_context = app
            .bots
            .has_external_context(&app.db, None, process_id)
            .await;
        lock(&self.pending).insert(
            id.clone(),
            Pending {
                process_id: process_id.to_owned(),
                server_key: ask.server_key.to_owned(),
                server_name: ask.server_name.to_owned(),
                tool_name: ask.tool_name.to_owned(),
                destructive,
                untrusted_external_context,
                args: args.clone(),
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

    /// Exposes un-truncated arguments and tool annotations for a pending
    /// code-mode approval so `PermissionBroker` evaluates it through the same
    /// pipeline as native harness permissions.
    pub fn inspect_pending(
        &self,
        request_id: &str,
    ) -> Option<crate::auto_permissions::policy::McpPermissionInfo> {
        let guard = lock(&self.pending);
        let pending = guard.get(request_id)?;
        Some(crate::auto_permissions::policy::McpPermissionInfo {
            server_key: pending.server_key.clone(),
            server_name: pending.server_name.clone(),
            tool_name: pending.tool_name.clone(),
            destructive: pending.destructive,
            untrusted_external_context: pending.untrusted_external_context,
            args: pending.args.clone(),
        })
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
                if pending.permission.always != Some(false) {
                    set_tool_policy(
                        &app.db,
                        &pending.server_key,
                        &pending.tool_name,
                        Some(McpToolPolicy::Allow),
                    )
                    .await?;
                }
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

/// One concrete Patterm action waiting on user or Auto mode approval.
pub struct ActionAsk<'a> {
    pub tool_name: &'a str,
    pub tool_kind: &'a str,
    pub action: &'a str,
    pub once_label: &'a str,
    pub destructive: bool,
    pub detail: Option<&'a str>,
    pub command: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub resources: &'a [String],
    pub args: Value,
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
        auto_reason: None,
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
