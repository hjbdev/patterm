//! Imported conversation history for agents: `history_grep`, `history_outline`,
//! `history_list`, and `history_get`.
//!
//! `history_grep` and `history_outline` replace the older `search_conversation_history`
//! tool with `rg`-style literal/regex querying, `-B`/`-A`/`-C` context windows,
//! role/kind/tool filters, handoff-chain traversal, and compact turn outlines.

use std::collections::HashSet;

use patterm_history::{FilteredGetQuery, GetQuery, GrepQuery, ListQuery, OutlineQuery, Provider};
use patterm_protocol::harnesses::HarnessId;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::history::{Running, sources};
use crate::mcp::{Call, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "history_grep",
            "cli.history",
            "Search imported conversation transcripts with rg-style literal or regex queries, context windows (-B/-A/-C), and role/kind/tool filters. Replaces search_conversation_history.",
        )
        .usage(&[
            "Scopes to one conversation_id (and optionally its handoff chain with include_chain: true) or searches across all imported conversations in the current caller project.",
            "mode defaults to 'literal' (case-insensitive substring unless case_sensitive: true); use mode: 'regex' for regular expressions.",
            "Filter noise with roles (user/assistant/system/tool), kinds (message/reasoning/tool_use/tool_result), tool_names, tool_status, or seq_from/seq_to.",
            "Use before_context / after_context / context to inspect surrounding messages around each hit, or conversations_only / count_only for summaries.",
        ])
        .reads()
        .handle(grep);
    registry
        .tool(
            "history_outline",
            "history",
            "Return a compact turn-by-turn table of contents for an imported conversation (and optionally its handoff chain).",
        )
        .usage(&[
            "Ideal for orienting on a handed-off or long conversation before calling history_grep or history_get on specific seq ranges.",
            "Set include_chain: true to include predecessor conversations in the outline.",
        ])
        .reads()
        .handle(outline);
    registry
        .tool(
            "history_list",
            "history",
            "List imported conversations, optionally scoped by project, provider, or session.",
        )
        .reads()
        .handle(list);
    registry
        .tool(
            "history_get",
            "history",
            "Read a slice of messages from an imported conversation by offset, anchor_message_id, seq_from/seq_to range, or from_end tail, with optional role/kind/tool filters and byte caps.",
        )
        .usage(&[
            "Use from_end: true to inspect the latest turns (tail -n), or seq_from/seq_to to read an exact range found via history_outline or history_grep.",
            "To read a live running agent's unimported buffer, use get_conversation_output.",
        ])
        .reads()
        .handle(get);
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum GrepModeArg {
    #[default]
    Literal,
    Regex,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GrepArgs {
    /// Text or regex pattern to search for. Optional when filtering by role/kind/tool only.
    #[schemars(length(min = 1))]
    query: Option<String>,
    /// Optional conversation ID to search inside. Omit to search across the caller's project.
    #[schemars(length(min = 1))]
    conversation_id: Option<String>,
    /// When conversation_id is set, also search predecessor conversations linked by handoffs.
    #[serde(default)]
    include_chain: bool,
    /// Matching mode: 'literal' (default) or 'regex'.
    #[serde(default)]
    mode: GrepModeArg,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    invert_match: bool,
    provider: Option<HarnessId>,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    tool_names: Vec<String>,
    #[serde(default)]
    tool_status: Vec<String>,
    seq_from: Option<i64>,
    seq_to: Option<i64>,
    /// Number of neighboring messages before each hit (like rg -B). Max 10.
    #[serde(default)]
    #[schemars(range(min = 0, max = 10))]
    before_context: usize,
    /// Number of neighboring messages after each hit (like rg -A). Max 10.
    #[serde(default)]
    #[schemars(range(min = 0, max = 10))]
    after_context: usize,
    /// Shorthand for symmetric before & after context (like rg -C). Max 10.
    #[schemars(range(min = 0, max = 10))]
    context: Option<usize>,
    /// Matching lines of context inside a hit's snippet.
    #[serde(default = "default_line_context")]
    #[schemars(range(min = 0, max = 10))]
    line_context: usize,
    #[serde(default)]
    count_only: bool,
    #[serde(default)]
    conversations_only: bool,
    #[serde(default = "default_grep_limit")]
    #[schemars(range(max = 100), extend("exclusiveMinimum" = 0))]
    limit: usize,
    #[serde(default = "default_max_bytes")]
    #[schemars(range(min = 512, max = 65536))]
    max_bytes: usize,
}

fn default_line_context() -> usize {
    2
}

fn default_grep_limit() -> usize {
    25
}

fn default_max_bytes() -> usize {
    24_000
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OutlineArgs {
    #[schemars(length(min = 1))]
    conversation_id: String,
    #[serde(default)]
    include_chain: bool,
    #[serde(default = "default_true")]
    include_tools: bool,
    #[serde(default = "default_max_turns")]
    #[schemars(range(max = 300), extend("exclusiveMinimum" = 0))]
    max_turns: usize,
}

fn default_true() -> bool {
    true
}

fn default_max_turns() -> usize {
    80
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    #[schemars(length(min = 1))]
    project_id: Option<String>,
    provider: Option<HarnessId>,
    #[schemars(length(min = 1))]
    session_id: Option<String>,
    #[serde(default)]
    resumable: bool,
    #[serde(default = "thirty")]
    #[schemars(range(max = 100), extend("exclusiveMinimum" = 0))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
}

fn thirty() -> i64 {
    30
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetArgs {
    #[schemars(length(min = 1))]
    conversation_id: String,
    #[schemars(length(min = 1))]
    anchor_message_id: Option<String>,
    seq_from: Option<i64>,
    seq_to: Option<i64>,
    #[serde(default)]
    from_end: bool,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    tool_names: Vec<String>,
    #[serde(default)]
    tool_status: Vec<String>,
    #[serde(default = "eighty")]
    #[schemars(range(max = 200), extend("exclusiveMinimum" = 0))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
    #[schemars(range(min = 256, max = 32768))]
    max_message_bytes: Option<usize>,
    #[schemars(range(min = 512, max = 131072))]
    max_bytes: Option<usize>,
}

fn eighty() -> i64 {
    80
}

async fn running(app: &App) -> AppResult<std::sync::Arc<Running>> {
    app.history
        .get()
        .map_err(|error| AppError::msg(error.to_string()))
}

fn history_provider(harness: HarnessId) -> Provider {
    match harness {
        HarnessId::Claude => Provider::Claude,
        HarnessId::Codex => Provider::Codex,
        HarnessId::OpenCode => Provider::Opencode,
        HarnessId::Agy => Provider::Agy,
    }
}

async fn check_conversation_scope(
    call: &Call,
    conversation_project_id: Option<&str>,
) -> AppResult<()> {
    let caller = &call.caller;
    let allowed = caller.has_workspace_scope()
        || match conversation_project_id {
            Some(project_id) if project_id == caller.project_id => true,
            Some(project_id) => {
                caller.is_bot() && caller.purview_allows(&call.app.db, project_id).await?
            }
            None => false,
        };
    if !allowed {
        return Err(AppError::refused(
            "conversation is outside the caller project scope",
        ));
    }
    Ok(())
}

/// Walks `sessions.handoff_from_conversation_id` backwards to collect up to 8
/// predecessor conversations linked to `start_conversation_id`.
async fn resolve_handoff_chain(
    call: &Call,
    history: &Running,
    start_conversation_id: &str,
) -> AppResult<Vec<String>> {
    let mut chain = vec![start_conversation_id.to_owned()];
    let mut seen = HashSet::new();
    seen.insert(start_conversation_id.to_owned());

    let mut current = start_conversation_id.to_owned();
    for _ in 0..8 {
        let Some(conv) = history
            .history
            .reader()
            .find_conversation(&current)
            .await
            .map_err(|error| AppError::msg(error.to_string()))?
        else {
            break;
        };
        let prev: Option<String> = if let Some(sid) = conv.session_id.as_deref() {
            sqlx::query_scalar("select handoff_from_conversation_id from sessions where id = ?")
                .bind(sid)
                .fetch_optional(call.app.db.read())
                .await?
                .flatten()
        } else if let (Some(pid), Some(native_id)) = (
            conv.project_id.as_deref(),
            conv.provider_conversation_id.as_deref(),
        ) {
            sqlx::query_scalar(
                "select handoff_from_conversation_id from sessions
                 where project_id = ? and harness = ? and resume_id = ?
                   and handoff_from_conversation_id is not null
                 order by started_at desc limit 1",
            )
            .bind(pid)
            .bind(&conv.provider)
            .bind(native_id)
            .fetch_optional(call.app.db.read())
            .await?
            .flatten()
        } else {
            None
        };
        let Some(prev_id) = prev.filter(|id| !id.is_empty() && seen.insert(id.clone())) else {
            break;
        };
        let Some(prev_conv) = history
            .history
            .reader()
            .find_conversation(&prev_id)
            .await
            .map_err(|error| AppError::msg(error.to_string()))?
        else {
            break;
        };
        if check_conversation_scope(call, prev_conv.project_id.as_deref())
            .await
            .is_err()
        {
            break;
        }
        chain.push(prev_id.clone());
        current = prev_id;
    }
    Ok(chain)
}

async fn grep(call: Call, args: GrepArgs) -> AppResult<Value> {
    let history = running(&call.app).await?;
    let mut conversation_ids = Vec::new();
    let project_id = if let Some(conv_id) = args.conversation_id.as_deref() {
        let conv = history
            .history
            .reader()
            .find_conversation(conv_id)
            .await
            .map_err(|error| AppError::msg(error.to_string()))?
            .ok_or_else(|| AppError::refused(format!("unknown conversation: {conv_id}")))?;
        check_conversation_scope(&call, conv.project_id.as_deref()).await?;
        if args.include_chain {
            conversation_ids = resolve_handoff_chain(&call, &history, conv_id).await?;
        } else {
            conversation_ids.push(conv_id.to_owned());
        }
        conv.project_id
    } else {
        Some(call.caller.project_id.clone())
    };

    let before = args.context.unwrap_or(args.before_context).min(10);
    let after = args.context.unwrap_or(args.after_context).min(10);

    let result = history
        .history
        .reader()
        .grep(&GrepQuery {
            pattern: args.query,
            regex: matches!(args.mode, GrepModeArg::Regex),
            case_sensitive: args.case_sensitive,
            invert_match: args.invert_match,
            project_id,
            conversation_ids: conversation_ids.clone(),
            provider: args.provider.map(history_provider),
            roles: args.roles,
            kinds: args.kinds,
            tool_names: args.tool_names,
            tool_status: args.tool_status,
            seq_from: args.seq_from,
            seq_to: args.seq_to,
            before,
            after,
            line_context: args.line_context,
            count_only: args.count_only,
            conversations_only: args.conversations_only,
            limit: args.limit,
            max_bytes: args.max_bytes,
        })
        .await
        .map_err(|error| AppError::refused(error.to_string()))?;

    let mut value = serde_json::to_value(result)?;
    if args.include_chain && conversation_ids.len() > 1 {
        value["searched_chain"] = json!(conversation_ids);
    }
    Ok(value)
}

async fn outline(call: Call, args: OutlineArgs) -> AppResult<Value> {
    let history = running(&call.app).await?;
    let conv = history
        .history
        .reader()
        .find_conversation(&args.conversation_id)
        .await
        .map_err(|error| AppError::msg(error.to_string()))?
        .ok_or_else(|| {
            AppError::refused(format!("unknown conversation: {}", args.conversation_id))
        })?;
    check_conversation_scope(&call, conv.project_id.as_deref()).await?;

    let conversation_ids = if args.include_chain {
        resolve_handoff_chain(&call, &history, &args.conversation_id).await?
    } else {
        vec![args.conversation_id]
    };

    let result = history
        .history
        .reader()
        .outline(&OutlineQuery {
            project_id: conv.project_id,
            conversation_ids,
            include_tools: args.include_tools,
            max_turns: args.max_turns,
        })
        .await
        .map_err(|error| AppError::msg(error.to_string()))?;
    Ok(serde_json::to_value(result)?)
}

async fn list(call: Call, args: ListArgs) -> AppResult<Value> {
    let history = running(&call.app).await?;
    let project_id = call
        .caller
        .project_for(&call.app.db, args.project_id.as_deref())
        .await?;
    let sessions = match (&project_id, args.resumable) {
        (Some(project_id), true) => sources::session_states(&call.app.db, project_id).await?,
        _ => Vec::new(),
    };
    let found = history
        .history
        .reader()
        .list(
            &ListQuery {
                project_id,
                provider: args.provider.map(history_provider),
                session_id: args.session_id,
                resumable: args.resumable,
                limit: args.limit,
                offset: args.offset,
            },
            &sessions,
        )
        .await
        .map_err(|error| AppError::msg(error.to_string()))?;
    Ok(serde_json::to_value(found)?)
}

async fn get(call: Call, args: GetArgs) -> AppResult<Value> {
    let history = running(&call.app).await?;
    let use_filtered = args.seq_from.is_some()
        || args.seq_to.is_some()
        || args.from_end
        || !args.roles.is_empty()
        || !args.kinds.is_empty()
        || !args.tool_names.is_empty()
        || !args.tool_status.is_empty()
        || args.max_message_bytes.is_some()
        || args.max_bytes.is_some();

    if use_filtered {
        let page = history
            .history
            .reader()
            .get_filtered(&FilteredGetQuery {
                conversation_id: args.conversation_id.clone(),
                anchor_message_id: args.anchor_message_id,
                seq_from: args.seq_from,
                seq_to: args.seq_to,
                from_end: args.from_end,
                roles: args.roles,
                kinds: args.kinds,
                tool_names: args.tool_names,
                tool_status: args.tool_status,
                limit: args.limit,
                offset: args.offset,
                max_message_bytes: args.max_message_bytes.unwrap_or(4_000),
                max_bytes: args.max_bytes.unwrap_or(32_000),
            })
            .await
            .map_err(|error| AppError::msg(error.to_string()))?;
        let conversation = page.conversation.as_ref().ok_or_else(|| {
            AppError::refused(format!("unknown conversation: {}", args.conversation_id))
        })?;
        check_conversation_scope(&call, conversation.project_id.as_deref()).await?;
        return Ok(serde_json::to_value(page)?);
    }

    // Classic offset / anchor_message_id path preserved verbatim.
    let page = history
        .history
        .reader()
        .get(&GetQuery {
            conversation_id: args.conversation_id.clone(),
            anchor_message_id: args.anchor_message_id,
            limit: args.limit,
            offset: args.offset,
        })
        .await
        .map_err(|error| AppError::msg(error.to_string()))?;
    let conversation = page.conversation.as_ref().ok_or_else(|| {
        AppError::refused(format!("unknown conversation: {}", args.conversation_id))
    })?;
    check_conversation_scope(&call, conversation.project_id.as_deref()).await?;
    Ok(serde_json::to_value(page)?)
}
