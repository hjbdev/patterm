//! Agents talking to each other: `send_message` (the TypeScript
//! `SendMessageAction`) and `report_to_parent`.
//!
//! A `host:process` target goes to an agent on a paired host through
//! `cross_host::send`. Messages to the assistant and to bots route through
//! Focus-mode inboxes and routine reports when applicable.

use patterm_protocol::bots::{BotMessageChannel, BotMessageRole};
use patterm_protocol::notifications::{NotificationKind, NotificationSource};
use patterm_protocol::routines::RoutineReportStatus;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::agent_messages::{self, Typed};
use crate::app::App;
use crate::bots::inbox::{self, Input, Kind};
use crate::bots::messages::NewMessage;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::callers::bot_purview;
use crate::mcp::permissions::ActionAsk;
use crate::mcp::{Availability, Call, Caller, Registry};
use crate::mentions::{self, Reach};
use crate::notifications::{self, Dedupe, Raise, Selection};
use crate::timeline::{Actor, ActorKind, TimelineEvent};

/// The assistant is the built-in bot.
const ASSISTANT_BOT_ID: &str = "assistant";
const REPLY_HINT: &str = "\n\n(Reply with send_message target_process_id \"assistant\".)";
const UNCERTAIN_DETAIL: &str = "The agent may or may not have received this message. Do not resend it blindly; check with get_conversation_output.";

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "send_message",
            "cli.coordination",
            "Send a message to another visible process, the user's global assistant, a bot that works in your project, or an agent the user mentions from another project.",
        )
        .usage(&[
            "target_process_id is a process ID, \"parent\" for your parent agent, \"assistant\" for the user's global assistant, or host:process for an agent on a paired host, as list_processes shows it.",
            "Once the user names an agent of another project in a message to you, you can message it, and it can reply to you. No other tool but get_conversation_output works on it.",
            "Messages to the assistant or a bot are limited to 8 KB and a few per minute. One to another host waits while that host is offline.",
            "For another host, status says delivered, queued, uncertain, or bounced; a bounce also reaches you as a message. On this host, delivery appears only when the message is queued or uncertain.",
            "Message a running child only with new task information or to cancel at the user's request, never to check on it or hurry it.",
            "Send follow-ups and re-reviews to the child that reported instead of spawning a replacement, then wait with timer_fire_when_reported_any. Only reports made after your message count.",
        ])
        .changes(&[])
        .handle(send_message);

    registry
        .tool(
            "report_to_parent",
            "cli.coordination",
            "Send your result to your parent agent and mark the delegated work as reported.",
        )
        .usage(&[
            "Call it once per delegated request, when it is done, blocked or failed, or has no findings, and again after each follow-up.",
            "Include the URLs of any PRs or issues you opened.",
            "If the user opened you or you were spawned detached, it fails and changes nothing. Reply to the user in your conversation instead, and use notify_user if you need their attention. Routine and automation runs report with it too.",
        ])
        // The report is a timeline event, which no client view shows; report
        // timers announce their own firing.
        .changes(&[])
        .handle(report_to_parent);

    registry
        .tool(
            "stay_quiet",
            "cli.coordination",
            "End your turn without a reply or a \"turn finished\" notice. Use it when an incoming report, message, digest or timer needs no update from you. Other agents' notifications, questions and failures still reach the user.",
        )
        .changes(&[])
        .usage(&[
            "Use it only on wakeups the user didn't send, then end your turn without prose. Never use it to ignore a direct message from the user or to suppress important failures or decisions.",
        ])
        .idempotent()
        .open_world(false)
        .unavailable(not_local)
        .handle(stay_quiet);

    registry
        .tool(
            "send_chat_message",
            "cli.coordination",
            "Send a message to the user in Patterm's bot chat UI.",
        )
        .usage(&[
            "Only bots and the global assistant can call this. Your ordinary reply text stays in your work session; the main chat view doesn't show it.",
            "On background wakeups with nothing to tell the user, call stay_quiet instead.",
            "Do not use it to answer Discord messages when discord_reply was requested for that turn.",
        ])
        .open_world(false)
        .unavailable(not_bot_caller)
        .handle(send_chat_message);
}

fn not_bot_caller(caller: Option<&Caller>, _availability: &Availability) -> Option<String> {
    match caller {
        None => None,
        Some(caller) if caller.session_id.is_empty() && caller.session_role != "remote" => None,
        Some(caller) if caller.is_bot() || caller.is_assistant() => None,
        Some(_) => Some("Only bots and the global assistant can call send_chat_message".to_owned()),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendChatMessage {
    #[schemars(length(min = 1))]
    text: String,
}

async fn send_chat_message(call: Call, args: SendChatMessage) -> AppResult<Value> {
    let sender = &call.caller;
    if sender.session_role == "remote" || (!sender.is_bot() && !sender.is_assistant()) {
        return Err(AppError::refused(
            "send_chat_message: only local bots and the global assistant can call this",
        ));
    }
    let text = args.text.trim();
    if text.is_empty() {
        return Err(AppError::refused("send_chat_message: text is empty"));
    }
    let bot_id = if sender.is_assistant() {
        ASSISTANT_BOT_ID.to_owned()
    } else if let Some(bot_id) = sender.bot_id.clone() {
        bot_id
    } else if let Some(process_id) = sender.process_id.as_deref() {
        bot_of(&call.app.db, process_id)
            .await?
            .ok_or_else(|| AppError::refused("send_chat_message: caller is not a bot session"))?
    } else {
        return Err(AppError::refused(
            "send_chat_message: caller is not a bot session",
        ));
    };
    let turn_started_at: Option<String> = match sender.process_id.as_deref() {
        Some(process_id) => {
            sqlx::query_scalar("select turn_started_at from processes where id = ?")
                .bind(process_id)
                .fetch_optional(call.app.db.read())
                .await?
                .flatten()
        }
        None => None,
    };
    let message = crate::bots::messages::append(
        &call.app,
        NewMessage {
            bot_id: &bot_id,
            role: BotMessageRole::Bot,
            channel: BotMessageChannel::Patterm,
            text,
            metadata: Map::new(),
            session_id: (!sender.session_id.is_empty()).then_some(sender.session_id.as_str()),
            turn_started_at: turn_started_at.as_deref(),
        },
    )
    .await?;
    if let Some(process_id) = sender.process_id.as_deref() {
        call.app.bots.clear_turn_nudge(process_id);
        TimelineEvent {
            event_type: "bot.message_sent",
            project_id: Some(&sender.project_id),
            session_id: Some(&sender.session_id),
            process_id: Some(process_id),
            actor: &sender_actor(sender),
            metadata: json!({
                "channel": "patterm",
                "message_id": &message.id,
            }),
        }
        .append(&call.app.db)
        .await?;
        notifications::resolve(
            &call.app,
            Selection {
                process_id: Some(process_id),
                kinds: &[NotificationKind::TurnFinished],
                ..Selection::default()
            },
        )
        .await?;
        notifications::raise(
            &call.app,
            Raise {
                process_id: Some(process_id),
                body: Some(text),
                body_limit: Some(120),
                dedupe: Dedupe::Key(format!("bot:message:{}", message.id)),
                ..Raise::new(
                    NotificationSource::Integrated,
                    NotificationKind::TurnFinished,
                )
            },
        )
        .await?;
    }
    Ok(json!({ "ok": true, "message_id": message.id }))
}

fn not_local(caller: Option<&Caller>, _availability: &Availability) -> Option<String> {
    // The shared OpenCode helper lists without an identity yet; its calls
    // resolve the real session. Only a paired host's agent is known remote.
    caller
        .is_some_and(|caller| caller.session_role == "remote")
        .then(|| "Only local agents can call stay_quiet".to_owned())
}

#[derive(Deserialize, JsonSchema)]
struct StayQuiet {
    /// Optional brief note on why no user update is needed.
    #[schemars(length(max = 200))]
    reason: Option<String>,
}

async fn stay_quiet(call: Call, args: StayQuiet) -> AppResult<Value> {
    let sender = &call.caller;
    let Some(process_id) = sender.process_id.as_deref() else {
        return Err(AppError::refused(
            "stay_quiet: only local agents can call this",
        ));
    };
    if sender.session_role == "remote" {
        return Err(AppError::refused(
            "stay_quiet: only local agents can call this",
        ));
    }
    let reason = match args.reason {
        Some(reason) => {
            let reason = crate::util::js_trim(&reason);
            if reason.is_empty() || reason.encode_utf16().count() > 200 {
                return Err(AppError::refused(
                    "stay_quiet: reason must be 1–200 characters",
                ));
            }
            Some(reason.to_owned())
        }
        None => None,
    };
    TimelineEvent {
        // The stored name predates the tool; turn tracking reads it.
        event_type: "bot.stayed_quiet",
        project_id: Some(&sender.project_id),
        session_id: Some(&sender.session_id),
        process_id: Some(process_id),
        actor: &Actor {
            kind: ActorKind::Agent,
            id: Some(sender.session_id.clone()),
        },
        metadata: reason.map_or_else(|| json!({}), |reason| json!({ "reason": reason })),
    }
    .append(&call.app.db)
    .await?;
    call.app.bots.clear_turn_nudge(process_id);
    notifications::quiet(&call.app, process_id).await?;
    Ok(json!({ "ok": true, "quiet": true }))
}

// Field comments are `//`: the TypeScript send_message schema had no field
// descriptions.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendMessage {
    #[schemars(length(min = 1))]
    target_process_id: String,
    message: String,
}

async fn send_message(call: Call, args: SendMessage) -> AppResult<Value> {
    let sender = &call.caller;
    if let Some(remote) =
        crate::cross_host::parse_address(&call.app.db, &args.target_process_id).await?
    {
        if sender.has_workspace_scope() {
            return Err(AppError::refused(
                "send_message: only agents in a linked project can message agents on other hosts",
            ));
        }
        let sent = crate::cross_host::send(
            &call.app,
            &crate::cross_host::MessageSender::of(sender),
            &remote,
            &args.message,
        )
        .await?;
        let mut result =
            json!({ "ok": sent.status == crate::cross_host::MessageStatus::Delivered });
        if let (Some(result), Value::Object(sent)) =
            (result.as_object_mut(), serde_json::to_value(sent)?)
        {
            result.extend(sent);
        }
        return Ok(result);
    }
    let assistant = live_assistant(&call.app.db).await?;
    let sender_is_assistant = sender.is_assistant();
    // A local process may carry this host's own prefix. Strip it before the
    // aliases and bot lookup; a paired host's address was handled above.
    let target = crate::cross_host::local_process_id(&call.app.db, &args.target_process_id).await?;
    let target = target.as_str();
    let mut mentioned = false;
    let target_id = if target == "assistant" {
        let Some(assistant) = assistant.clone() else {
            return Err(AppError::refused(
                "send_message: the assistant is not running",
            ));
        };
        assistant
    } else {
        let named = if target == "parent" {
            sender
                .parent_process_id
                .clone()
                .ok_or_else(|| AppError::refused("send_message: caller has no parent process"))?
        } else {
            target.to_owned()
        };
        // A bot is named by any of its processes, so a mention survives its
        // restarts.
        let bot = if sender_is_assistant {
            None
        } else {
            bot_of(&call.app.db, &named).await?
        };
        if let Some(bot) = bot {
            if reaches(&call.app.db, sender, &bot).await? {
                return to_bot(&call.app, sender, &bot, &args.message).await;
            }
            if target == "parent" {
                return Err(AppError::refused(
                    "send_message: process is outside the current caller scope",
                ));
            }
        }
        if target == "parent" {
            named
        } else {
            let (thread, outside) = sender
                .thread_for(&call.app.db, target, Reach::Message)
                .await?;
            mentioned = outside;
            thread
        }
    };
    if assistant.as_deref() == Some(target_id.as_str()) {
        if sender_is_assistant {
            return Err(AppError::refused(
                "send_message: the assistant cannot message itself",
            ));
        }
        return to_bot(&call.app, sender, ASSISTANT_BOT_ID, &args.message).await;
    }

    if (sender.is_assistant() || sender.is_bot())
        && let Some(process_id) = sender.process_id.as_deref()
        && call
            .app
            .bots
            .has_external_context(&call.app.db, sender.bot_id.as_deref(), process_id)
            .await
    {
        #[derive(sqlx::FromRow)]
        struct TargetMeta {
            kind: String,
            name: Option<String>,
            cwd: Option<String>,
            project_name: Option<String>,
            has_session: i64,
        }
        let target_meta = sqlx::query_as::<_, TargetMeta>(
            "select p.kind, p.name, p.cwd, pr.name as project_name,
                    exists(select 1 from sessions where sessions.process_id = p.id) as has_session
             from processes p
             left join projects pr on pr.id = p.project_id
             where p.id = ? or p.pty_process_id = ?
             order by p.status = 'running' desc limit 1",
        )
        .bind(&target_id)
        .bind(&target_id)
        .fetch_optional(call.app.db.read())
        .await?;
        let (target_kind, target_name, target_cwd, project_name, is_agent) = match target_meta {
            Some(meta) => {
                let is_agent = meta.kind == "agent" || meta.has_session != 0;
                (
                    Some(meta.kind),
                    meta.name,
                    meta.cwd,
                    meta.project_name,
                    is_agent,
                )
            }
            None => (None, None, None, None, false),
        };
        let label = target_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&target_id);
        let (tool_kind, action, once_label, detail) = if is_agent {
            let action = match project_name.as_deref() {
                Some(project) => format!("Message agent {label} in {project}"),
                None => format!("Message agent {label}"),
            };
            (
                "send_message",
                action,
                "Send message",
                format!("Target agent: {target_id}"),
            )
        } else {
            let kind = target_kind.as_deref().unwrap_or("process");
            let action = match project_name.as_deref() {
                Some(project) => format!("Send terminal input to {label} in {project}"),
                None => format!("Send terminal input to {label}"),
            };
            (
                "send_input",
                action,
                "Send input",
                format!("Target {kind}: {target_id} (submits input directly to PTY)"),
            )
        };
        let resources = vec![target_id.clone()];
        let ask = ActionAsk {
            tool_name: "send_message",
            tool_kind,
            action: &action,
            once_label,
            destructive: !is_agent,
            detail: Some(&detail),
            command: Some(args.message.as_str()),
            cwd: target_cwd.as_deref(),
            resources: &resources,
            args: json!({
                "target_process_id": target_id,
                "target_kind": target_kind,
                "is_terminal_input": !is_agent,
                "target_name": target_name,
                "project_name": project_name,
                "message": args.message,
            }),
        };
        call.app
            .approvals
            .ask_action(&call.app, process_id, &ask)
            .await
            .map_err(AppError::refused)?;
    }

    // Reports the target makes from now on answer the sender's report
    // timers. Noted before dispatch: a fast reply may land before the
    // acknowledgement, and an uncertain delivery may still have started work.
    if let Some(from) = &sender.process_id {
        call.app.timers.note_instruction(from, &target_id);
    }
    let clears_notice = parent_of(&call.app.db, &target_id).await? == sender.process_id;
    let from = sender.process_id.as_deref().unwrap_or("unknown");
    let hint = if sender_is_assistant {
        REPLY_HINT.to_owned()
    } else if mentioned {
        format!(
            "\n\n(From an agent in another project. Reply with send_message target_process_id \"{from}\".)"
        )
    } else {
        String::new()
    };
    let text = format!("[message from {from}]\n{}{hint}", args.message);
    // Before dispatch, so a fast reply isn't refused.
    let opened = mentioned
        && mentions::set_messaged(&call.app.db, &sender.session_id, &target_id, true).await?;
    let typed = agent_messages::type_into(&call.app, &target_id, &text, !clears_notice).await;
    if typed.is_err() && opened {
        mentions::set_messaged(&call.app.db, &sender.session_id, &target_id, false).await?;
    }
    match typed? {
        // It may or may not have arrived: never resent, and it doesn't
        // count as answering the agent.
        Typed::Uncertain => Ok(json!({
            "ok": false,
            "delivery": "uncertain",
            "event_id": crate::bots::relay::record_message_sent(&call.app.db, sender, &target_id, &args.message, true).await?,
            "detail": UNCERTAIN_DETAIL,
        })),
        typed => {
            // A parent's reply ends its child's blocked episode, so the
            // child's next request reaches the parent again.
            if clears_notice {
                notifications::user_input(&call.app, &target_id).await?;
            }
            match typed {
                // Held durably; the agent reads it when its turn ends.
                Typed::Queued(detail) => Ok(json!({
                    "ok": true,
                    "delivery": "queued",
                    "event_id": crate::bots::relay::record_message_sent(&call.app.db, sender, &target_id, &args.message, false).await?,
                    "detail": detail,
                })),
                _ if sender_is_assistant => Ok(json!({
                    "ok": true,
                    "event_id": crate::bots::relay::record_message_sent(&call.app.db, sender, &target_id, &args.message, false).await?,
                })),
                _ => Ok(json!("ok")),
            }
        }
    }
}

/// Messages to a bot go through the bot relay, which holds first under
/// Focus and only then takes report timers.
async fn to_bot(app: &App, sender: &Caller, bot_id: &str, message: &str) -> AppResult<Value> {
    if message.len() > crate::bots::relay::BOT_MESSAGE_MAX_BYTES {
        let who = if bot_id == ASSISTANT_BOT_ID {
            "the assistant"
        } else {
            "a bot"
        };
        return Err(AppError::refused(format!(
            "send_message: messages to {who} are limited to 8 KB; put details in a scratchpad and link it"
        )));
    }
    let delivered = app
        .bots_relay
        .deliver_agent_message(app, sender, bot_id, message)
        .await?;
    let assistant = bot_id == ASSISTANT_BOT_ID;
    match delivered.outcome {
        crate::bots::relay::Outcome::Delivered => Ok(json!({
            "ok": true,
            "event_id": delivered.event_id,
        })),
        crate::bots::relay::Outcome::Queued(detail) => Ok(json!({
            "ok": true,
            "delivery": "queued",
            "event_id": delivered.event_id,
            "detail": detail,
        })),
        crate::bots::relay::Outcome::Uncertain => Ok(json!({
            "ok": false,
            "delivery": "uncertain",
            "event_id": delivered.event_id,
            "detail": if assistant {
                "The assistant may or may not have received this message. Do not resend it unless the assistant asks."
            } else {
                "The bot may or may not have received this message. Do not resend it unless the bot asks."
            },
        })),
    }
}

/// The bot a process ran, live or not.
async fn bot_of(db: &Database, process_id: &str) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "select case when session_role = 'assistant' then ? else bot_id end from sessions
         where process_id = ? and (session_role = 'assistant'
           or (session_role = 'bot' and bot_id is not null))
         order by started_at desc limit 1",
    )
    .bind(ASSISTANT_BOT_ID)
    .bind(process_id)
    .fetch_optional(db.read())
    .await?)
}

/// Any agent may message the assistant, and agents in a bot's purview may
/// message that bot.
async fn reaches(db: &Database, sender: &Caller, bot_id: &str) -> AppResult<bool> {
    if sender.process_id.is_none() {
        return Ok(false);
    }
    Ok(bot_id == ASSISTANT_BOT_ID || bot_purview(db, bot_id).await?.allows(&sender.project_id))
}

async fn live_assistant(db: &Database) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "select sessions.process_id from sessions
         join processes on processes.id = sessions.process_id
         where sessions.session_role = 'assistant' and sessions.exited_at is null
           and processes.status = 'running'
         order by sessions.started_at desc limit 1",
    )
    .fetch_optional(db.read())
    .await?)
}

async fn parent_of(db: &Database, process_id: &str) -> AppResult<Option<String>> {
    let parent: Option<Option<String>> =
        sqlx::query_scalar("select parent_process_id from processes where id = ?")
            .bind(process_id)
            .fetch_optional(db.read())
            .await?;
    Ok(parent.flatten())
}

fn sender_actor(sender: &Caller) -> Actor {
    Actor {
        kind: ActorKind::Agent,
        id: Some(sender.session_id.clone()),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReportToParent {
    #[schemars(length(min = 1))]
    body: String,
    #[serde(default)]
    status: RoutineReportStatus,
    title: Option<String>,
}

/// The report is the `agent.reported` timeline event: report timers and
/// the turn tracking read it. Report timers it satisfies ride along with
/// it, so the parent wakes once.
async fn report_to_parent(call: Call, args: ReportToParent) -> AppResult<Value> {
    let sender = &call.caller;
    let process_id = sender
        .process_id
        .as_deref()
        .ok_or_else(|| AppError::refused("report_to_parent: caller has no process"))?;
    // An automation or routine run reports to the scheduler that started it.
    if let Some(reported) = call
        .app
        .automations
        .report(
            &call.app,
            process_id,
            args.status,
            args.title.as_deref(),
            &args.body,
        )
        .await?
    {
        notifications::reported(&call.app, process_id).await?;
        return Ok(serde_json::to_value(reported)?);
    }
    let routine_report = call
        .app
        .routines
        .report(
            &call.app,
            process_id,
            args.status,
            args.title.as_deref(),
            &args.body,
        )
        .await?;
    if let Some(reported) = routine_report {
        notifications::reported(&call.app, process_id).await?;
        return Ok(serde_json::to_value(reported)?);
    }
    let Some(parent) = sender.parent_process_id.as_deref() else {
        return Err(AppError::refused(
            "report_to_parent: you have no parent agent (opened by the user or spawned detached), so nothing was reported. Reply to the user in your conversation instead, or call notify_user if you need their attention.",
        ));
    };
    let status = args.status.as_str();
    let event_id = TimelineEvent {
        event_type: "agent.reported",
        project_id: Some(&sender.project_id),
        session_id: Some(&sender.session_id),
        process_id: Some(process_id),
        actor: &sender_actor(sender),
        metadata: json!({
            "parent_process_id": parent,
            "status": status,
            "title": args.title,
            "body": args.body,
        }),
    }
    .append(&call.app.db)
    .await?;
    notifications::reported(&call.app, process_id).await?;
    let title = args
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let heading = match title {
        Some(title) => format!("[report from {process_id}: {status}]\n{title}"),
        None => format!("[report from {process_id}: {status}]"),
    };
    // A parent bot in Focus mode holds the report before any report timer is
    // taken: a held report is not delivery credit and owns no callbacks.
    if let Some(bot_id) = bot_of(&call.app.db, parent).await? {
        let scope = inbox::scope_for_project(&call.app.db, Some(&sender.project_id)).await?;
        if let Some(scope) = scope {
            let held = inbox::hold_for(
                &call.app.db,
                &bot_id,
                Input {
                    kind: Kind::Report,
                    source_process_id: Some(process_id.to_owned()),
                    source_scope: scope,
                    source_scopes: Vec::new(),
                    title: format!(
                        "Report from {process_id}: {status}{}",
                        title.map(|title| format!(" — {title}")).unwrap_or_default()
                    ),
                    body: args.body.clone(),
                    dedupe_key: Some(format!("report:{event_id}")),
                },
            )
            .await?;
            if held {
                call.app.bots_relay.launched(&call.app, &bot_id);
                return Ok(json!({
                    "ok": true,
                    "event_id": event_id,
                    "delivery": "queued",
                    "detail": "Your parent is in Focus mode. The report is saved and reaches it when focus ends; do not resend it.",
                }));
            }
        } else if inbox::holds_now(&call.app.db, &bot_id).await? {
            return Ok(json!({
                "ok": true,
                "event_id": event_id,
                "delivery": "dropped",
                "detail": "Your parent is in Focus mode, but this project is no longer in its purview. The report is saved for watchers.",
            }));
        }
    }
    let timers = &call.app.timers;
    let taken = timers
        .take_report_callbacks(&call.app, parent, None)
        .await?;
    let text = std::iter::once(format!("{heading}\n{}", args.body))
        .chain(taken.texts.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n\n");
    let typed = match agent_messages::type_into(&call.app, parent, &text, false).await {
        Ok(typed) => typed,
        Err(error) => {
            timers.restore_taken(&call.app, taken).await?;
            return Err(error);
        }
    };
    Ok(match typed {
        Typed::Queued(detail) => {
            json!({ "ok": true, "event_id": event_id, "delivery": "queued", "detail": detail })
        }
        // The report is recorded; the timers wait for a delivery that
        // surely arrived.
        Typed::Uncertain => {
            timers.restore_taken(&call.app, taken).await?;
            json!({
                "ok": true,
                "event_id": event_id,
                "delivery": "uncertain",
                "detail": "Your report is saved, but your parent may or may not have received it. Do not resend it blindly.",
            })
        }
        Typed::Dropped => {
            timers.restore_taken(&call.app, taken).await?;
            json!({
                "ok": true,
                "event_id": event_id,
                "delivery": "dropped",
                "detail": "Your report is saved for watchers, but your parent is no longer accepting messages from this project.",
            })
        }
        Typed::Sent => json!({ "ok": true, "event_id": event_id }),
    })
}
