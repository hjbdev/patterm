//! Integrated agents on the `/api/events` socket: conversation
//! subscriptions, and every write to an agent, which only the client
//! controlling it may send.
//!
//! Subscriptions run in the concurrent lane, four at a time per client,
//! with a fifth waiting in the ordered lane as the TypeScript server did:
//! a subscription's snapshot read never holds back terminal input, and a
//! client can't take more than four reads' worth of the host at once.

use axum::http::StatusCode;
use patterm_protocol::agents::{
    AgentCloseAnswer, AgentCommand, AgentConfigure, AgentConversation, AgentFormReply, AgentGoal,
    AgentHandoff, AgentPermissionReply, AgentQuestionReply, AgentQueueUpdate, AgentRequest,
    AgentRestart, AgentSend, AgentSent, AgentSubscribe, AgentSubscribed, AgentTask, FormChoice,
    GoalChoice, PermissionChoice, QueueAction,
};
use patterm_protocol::harness_host::{Command, FormAction, GoalAction, PermissionReply};
use serde_json::{Value, json};

use super::Agents;
use super::prompts::Resolved;
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::mcp::permissions::Approvals;
use crate::socket::{Access, Caller, Lane, Operations};

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:agent:subscribe",
        Lane::Concurrent,
        Access::Any,
        subscribe,
    );
    operations.add(
        "patterm:agent:send",
        Lane::Interruptible,
        Access::Controller,
        async |caller: Caller, request: AgentSend| -> AppResult<AgentSent> {
            caller
                .app
                .agents
                .send_input(&caller.app, request, !caller.relayed)
                .await
        },
    );
    operations.add(
        "patterm:agent:interrupt",
        Lane::Interrupt,
        Access::Controller,
        async |caller: Caller, request: AgentRequest| {
            caller
                .app
                .agents
                .command(&caller.app, &request.process_id, Command::Interrupt)
                .await
                .map(|_| ok())
        },
    );
    operations.add(
        "patterm:agent:permission",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentPermissionReply| {
            let reply = match request.reply {
                PermissionChoice::Once => PermissionReply::Once,
                PermissionChoice::Always => PermissionReply::Always,
                PermissionChoice::Reject => PermissionReply::Reject {
                    message: request.message.filter(|message| !message.trim().is_empty()),
                },
            };
            caller
                .app
                .agents
                .reply_permission(&caller.app, &request.process_id, &request.request_id, reply)
                .await
                .map(|()| ok())
        },
    );
    operations.add(
        "patterm:agent:question",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentQuestionReply| {
            caller
                .app
                .agents
                .reply_question(
                    &caller.app,
                    &request.process_id,
                    &request.request_id,
                    request.answers,
                )
                .await
                .map(|()| ok())
        },
    );
    operations.add(
        "patterm:agent:form",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentFormReply| {
            let action = match request.action {
                FormChoice::Accept => FormAction::Accept,
                FormChoice::Decline => FormAction::Decline,
                FormChoice::Cancel => FormAction::Cancel,
            };
            caller
                .app
                .agents
                .reply_form(
                    &caller.app,
                    &request.process_id,
                    &request.form_id,
                    action,
                    request.answer,
                )
                .await
                .map(|()| ok())
        },
    );
    operations.add(
        "patterm:agent:configure",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentConfigure| {
            let model = request.selector == "model";
            let result = caller
                .app
                .agents
                .command(
                    &caller.app,
                    &request.process_id,
                    Command::Configure {
                        selector: request.selector,
                        value: request.value,
                    },
                )
                .await?;
            if model {
                super::compaction::signal(
                    &caller.app,
                    &request.process_id,
                    super::compaction::Signal::Model,
                )
                .await;
            }
            Ok(result)
        },
    );
    operations.add(
        "patterm:agent:command",
        Lane::Interruptible,
        Access::Controller,
        async |caller: Caller, request: AgentCommand| {
            caller
                .app
                .agents
                .turn_command(
                    &caller.app,
                    &request.process_id,
                    Command::Command {
                        name: request.name,
                        text: request.text,
                    },
                    !caller.relayed,
                )
                .await
        },
    );
    operations.add(
        "patterm:agent:goal",
        Lane::Interruptible,
        Access::Controller,
        async |caller: Caller, request: AgentGoal| {
            // Setting or resuming a goal starts work, as a message does.
            if matches!(request.action, GoalChoice::Set | GoalChoice::Resume) {
                user_moved_on(&caller.app, &request.process_id).await;
            }
            let action = match request.action {
                GoalChoice::Set => GoalAction::Set,
                GoalChoice::Pause => GoalAction::Pause,
                GoalChoice::Resume => GoalAction::Resume,
                GoalChoice::Clear => GoalAction::Clear,
            };
            caller
                .app
                .agents
                .turn_command(
                    &caller.app,
                    &request.process_id,
                    Command::Goal {
                        action,
                        objective: request.objective,
                    },
                    !caller.relayed,
                )
                .await
        },
    );
    operations.add(
        "patterm:agent:compact",
        Lane::Interruptible,
        Access::Controller,
        async |caller: Caller, request: AgentRequest| {
            caller
                .app
                .agents
                .turn_command(&caller.app, &request.process_id, Command::Compact, false)
                .await
        },
    );
    operations.add(
        "patterm:agent:queue",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentQueueUpdate| {
            if request.action == QueueAction::Steer {
                user_moved_on(&caller.app, &request.process_id).await;
            }
            caller
                .app
                .agents
                .update_queued(
                    &caller.app,
                    &request.process_id,
                    &request.message_id,
                    request.action == QueueAction::Steer,
                )
                .await
                .map(|()| ok())
        },
    );
    operations.add(
        "patterm:agent:restart",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentRestart| {
            caller
                .app
                .restarts
                .restart(
                    &caller.app,
                    &request.process_id,
                    &request.project_id,
                    request.force,
                )
                .await
        },
    );
    operations.add(
        "patterm:agent:handoff",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentHandoff| {
            super::handoff::handoff_live(&caller.app, request).await
        },
    );
    operations.add(
        "patterm:agent:close-answer",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentCloseAnswer| {
            crate::notifications::close_requests::answer(
                &caller.app,
                &request.process_id,
                patterm_protocol::notifications::CloseRequestAnswer {
                    decision: request.decision,
                    feedback: request.feedback,
                },
            )
            .await
        },
    );
    operations.add(
        "patterm:agent:task-stop",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentTask| {
            caller
                .app
                .agents
                .command(
                    &caller.app,
                    &request.process_id,
                    Command::StopTask {
                        task_id: request.task_id,
                    },
                )
                .await
                .map(|_| ok())
        },
    );
}

async fn subscribe(caller: Caller, request: AgentSubscribe) -> AppResult<AgentSubscribed> {
    if !request.subscribed {
        caller
            .sockets
            .unsubscribe(caller.client, &request.process_id);
        return Ok(AgentSubscribed {
            sync: None,
            controlling: false,
            conversation: None,
            snapshot_error: None,
            wake_error: None,
        });
    }
    // Subscribed first: events that race the read carry later revisions.
    let controlling = caller
        .sockets
        .subscribe(caller.client, &request.process_id)?;
    drop(caller.membership);
    if request.snapshot != Some(true) && request.sync.is_none() {
        return Ok(AgentSubscribed {
            sync: None,
            controlling,
            conversation: None,
            snapshot_error: None,
            wake_error: None,
        });
    }
    let agents = &caller.app.agents;
    // The pane opening a hibernated agent's conversation wakes it, as TS's
    // controls read did; prefetches read it over HTTP and leave it asleep.
    // One that can't wake shows what it had.
    let mut wake_error = None;
    if request.snapshot == Some(true) && agents.is_hibernated(&request.process_id) {
        let start = std::time::Instant::now();
        if let Err(error) = agents.ensure_awake(&caller.app, &request.process_id).await {
            tracing::warn!(%error, process = %request.process_id, "a hibernated agent could not wake for its conversation");
            wake_error = Some(error.to_string());
        }
        tracing::debug!(
            target: "patterm::thread_load",
            process = %request.process_id,
            wake_us = start.elapsed().as_micros() as u64,
            "attempted conversation wake"
        );
    }
    match agents.conversation(&caller.app, &request.process_id).await {
        Ok(conversation) if request.sync.is_some() => {
            // A rapid switch can leave the host read in flight after unsubscribe.
            if !caller
                .sockets
                .client_subscribed(caller.client, &request.process_id)
            {
                return Ok(AgentSubscribed {
                    controlling: false,
                    sync: None,
                    conversation: None,
                    snapshot_error: None,
                    wake_error,
                });
            }
            let mut reply = agents.receipts.bundle(
                conversation,
                request.sync.as_deref().unwrap_or_default(),
                controlling,
                request.text_deltas == Some(true),
            )?;
            reply.wake_error = wake_error;
            Ok(reply)
        }
        Ok(conversation) => Ok(AgentSubscribed {
            sync: None,
            controlling,
            conversation: Some(conversation),
            snapshot_error: None,
            wake_error,
        }),
        Err(error) => Ok(AgentSubscribed {
            sync: None,
            controlling,
            conversation: None,
            snapshot_error: Some(error.to_string()),
            wake_error,
        }),
    }
}

impl Agents {
    /// The conversation with Patterm's held prompts in its queue.
    /// Also serves a provisioning or persisted sandbox conversation before the
    /// remote harness attaches so Rune can display live progress and queued prompts.
    pub async fn conversation(&self, app: &App, process_id: &str) -> AppResult<AgentConversation> {
        if self.session_of(process_id).is_none()
            && let Some(workspace) =
                crate::sandboxes::store::get_workspace_for_process(&app.db, process_id).await?
        {
            let queue = self.held_queue(&app.db, process_id).await?;
            let status = match workspace.state {
                patterm_protocol::sandboxes::SandboxState::Provisioning
                | patterm_protocol::sandboxes::SandboxState::Cancelling
                | patterm_protocol::sandboxes::SandboxState::Destroying => {
                    patterm_protocol::conversation::DeliveryStatus::Working
                }
                patterm_protocol::sandboxes::SandboxState::Failed => {
                    patterm_protocol::conversation::DeliveryStatus::Error
                }
                _ => patterm_protocol::conversation::DeliveryStatus::Idle,
            };
            let snapshot = patterm_protocol::conversation::Snapshot {
                revision: 0,
                status,
                messages: Vec::new(),
                status_detail: workspace
                    .error
                    .clone()
                    .or_else(|| workspace.status_message.clone()),
                permissions: Vec::new(),
                questions: Vec::new(),
                forms: Vec::new(),
                usage: None,
                history_cursor: None,
                tasks: Vec::new(),
                queue,
                goal: None,
                controls: Default::default(),
                last_turn_boundary_at: None,
                mcp_failures: Vec::new(),
                history_unavailable: None,
                auto_managed: None,
                auto_reviewing: None,
                auto_approved: Vec::new(),
            };
            let harness = workspace.harness.as_str().to_owned();
            let capabilities = Some(patterm_protocol::harnesses::AgentCapabilities::of(
                workspace.harness,
            ));
            let epoch = format!(
                "sandbox:{}:{}",
                workspace.state.as_str(),
                workspace.phase.as_str()
            );
            return Ok(AgentConversation {
                process_id: process_id.to_owned(),
                epoch,
                harness,
                capabilities,
                placement: Some(patterm_protocol::sandboxes::SessionPlacement::Sandbox),
                sandbox: Some(workspace),
                snapshot,
            });
        }
        let start = std::time::Instant::now();
        let subscribed = self.conversation_snapshot(app, process_id).await?;
        let read = start.elapsed();
        // A hibernated agent's saved snapshot would repeat old windows; its
        // future live snapshots record them.
        if !self.is_hibernated(process_id)
            && let Some(session_id) = self.session_of(process_id)
        {
            self.record_snapshot_limits(app, &session_id, &subscribed.snapshot)
                .await;
        }
        let mut snapshot = subscribed.snapshot;
        self.with_approvals(app, process_id, &mut snapshot).await;
        if let Some(session_id) = self.session_of(process_id) {
            self.apply_auto_broker(app, process_id, &session_id, &mut snapshot)
                .await;
        }
        let prepared = start.elapsed();
        self.append_held_queue(app, process_id, &mut snapshot)
            .await?;
        let harness = self.harness_of(process_id).unwrap_or_default();
        let capabilities = patterm_protocol::harnesses::HarnessId::parse(&harness)
            .map(patterm_protocol::harnesses::AgentCapabilities::of);
        let sandbox = crate::sandboxes::store::get_workspace_for_process(&app.db, process_id)
            .await
            .ok()
            .flatten();
        let placement = sandbox
            .as_ref()
            .map(|_| patterm_protocol::sandboxes::SessionPlacement::Sandbox);
        let elapsed = start.elapsed();
        tracing::debug!(
            target: "patterm::thread_load",
            process = process_id,
            harness = %harness,
            rows = snapshot.messages.len(),
            limits_and_approvals_us = (prepared - read).as_micros() as u64,
            queue_and_capabilities_us = (elapsed - prepared).as_micros() as u64,
            total_us = elapsed.as_micros() as u64,
            "assembled conversation"
        );
        Ok(AgentConversation {
            process_id: process_id.to_owned(),
            epoch: subscribed.epoch,
            harness,
            capabilities,
            placement,
            sandbox,
            snapshot,
        })
    }

    /// A browser's prompt. File references and uploads are checked against
    /// the agent's working directory and the upload store first.
    /// `opens_mentions` is false for one relayed from a paired host.
    pub async fn send_input(
        &self,
        app: &App,
        request: AgentSend,
        opens_mentions: bool,
    ) -> AppResult<AgentSent> {
        let (references, attachments) = super::files::resolve(
            app,
            &request.process_id,
            &request.references,
            &request.attachments,
        )
        .await?;
        let sent = self
            .submit(
                app,
                &request.process_id,
                Resolved {
                    text: request.text,
                    message_id: Some(request.message_id),
                    references,
                    attachments,
                    from_owner: opens_mentions,
                    ..Resolved::default()
                },
                request.enqueue,
            )
            .await?;
        // The user moved the agent on, even when the message waits.
        crate::notifications::close_requests::clear(app, &request.process_id).await?;
        user_moved_on(app, &request.process_id).await;
        Ok(sent)
    }

    /// Sends a user message from the bot chat composer (`patterm:bot:send`),
    /// resolving uploaded attachments and marking the turn as user-initiated.
    /// With a `message_id`, a repeat is answered from the prompt ledger
    /// instead of reaching the bot again.
    pub async fn send_bot_input(
        &self,
        app: &App,
        process_id: &str,
        text: String,
        attachments: Vec<patterm_protocol::agents::AgentAttachment>,
        message_id: Option<String>,
    ) -> AppResult<AgentSent> {
        let (_, attachments) = super::files::resolve(app, process_id, &[], &attachments).await?;
        let sent = self
            .send(
                app,
                process_id,
                Resolved {
                    text,
                    message_id,
                    attachments,
                    bot_turn_origin: Some(crate::bots::presence::TurnOrigin::User),
                    ..Resolved::default()
                },
            )
            .await?;
        crate::notifications::close_requests::clear(app, process_id).await?;
        user_moved_on(app, process_id).await;
        Ok(sent)
    }

    pub async fn reply_permission(
        &self,
        app: &App,
        process_id: &str,
        request_id: &str,
        reply: PermissionReply,
    ) -> AppResult<()> {
        app.auto_permissions
            .broker
            .record_user_reply(&app.db, process_id, request_id, &reply)
            .await;
        if Approvals::handles(request_id) {
            if !app
                .approvals
                .reply(app, process_id, request_id, &reply)
                .await?
            {
                return Err(AppError::http(
                    StatusCode::CONFLICT,
                    "This MCP tool permission request is no longer pending",
                ));
            }
            return Ok(());
        }
        self.command(
            app,
            process_id,
            Command::Permission {
                request_id: request_id.to_owned(),
                reply,
            },
        )
        .await
        .map(drop)
    }

    pub async fn reply_question(
        &self,
        app: &App,
        process_id: &str,
        request_id: &str,
        answers: Vec<Vec<String>>,
    ) -> AppResult<()> {
        self.command(
            app,
            process_id,
            Command::Question {
                request_id: request_id.to_owned(),
                answers,
            },
        )
        .await
        .map(drop)
    }

    pub async fn reply_form(
        &self,
        app: &App,
        process_id: &str,
        form_id: &str,
        action: FormAction,
        content: serde_json::Map<String, Value>,
    ) -> AppResult<()> {
        self.command(
            app,
            process_id,
            Command::Form {
                request_id: form_id.to_owned(),
                action,
                content,
            },
        )
        .await
        .map(drop)
    }
}

/// The user sent the agent work: a label the agent set on itself clears,
/// and a snoozed agent wakes. Best effort, as the work goes either way.
pub(crate) async fn user_moved_on(app: &App, process_id: &str) {
    if let Err(error) = crate::auto_summaries::user_input(app, process_id).await {
        tracing::warn!(process = process_id, %error, "an agent could not be enrolled for summaries");
    }
    if let Err(error) = crate::status_labels::user_input(app, process_id).await {
        tracing::warn!(process = process_id, %error, "an agent's status label could not be cleared");
    }
    if let Err(error) = crate::snooze::user_input(app, process_id).await {
        tracing::warn!(process = process_id, %error, "a snoozed agent could not be woken");
    }
}

fn ok() -> Value {
    json!({ "ok": true })
}
