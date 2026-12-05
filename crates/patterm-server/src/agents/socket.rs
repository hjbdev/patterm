//! Integrated agents on the `/api/events` socket: conversation
//! subscriptions, and every write to an agent, which only the client
//! controlling it may send.
//!
//! Subscriptions run in the concurrent lane, four at a time per client,
//! with a fifth waiting in the ordered lane as the TypeScript server did:
//! a subscription's snapshot read never holds back terminal input, and a
//! client can't take more than four reads' worth of the host at once.

use std::sync::Arc;

use patterm_protocol::agents::{
    AgentCloseAnswer, AgentCommand, AgentConfigure, AgentConversation, AgentFormReply, AgentGoal,
    AgentPermissionReply, AgentQuestionReply, AgentQueueUpdate, AgentRequest, AgentRestart,
    AgentSend, AgentSent, AgentSubscribe, AgentSubscribed, AgentTask, FormChoice, GoalChoice,
    PermissionChoice, QueueAction,
};
use patterm_protocol::harness_host::{Command, FormAction, GoalAction, PermissionReply};
use serde_json::{Value, json};

use super::Agents;
use super::prompts::Resolved;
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
        async |_caller: Caller, request: AgentSend| -> laravel::Result<AgentSent> {
            agents().await?.send_input(request).await
        },
    );
    operations.add(
        "patterm:agent:interrupt",
        Lane::Interrupt,
        Access::Controller,
        async |_caller: Caller, request: AgentRequest| {
            agents()
                .await?
                .command(&request.process_id, Command::Interrupt)
                .await
                .map(|_| ok())
        },
    );
    operations.add(
        "patterm:agent:permission",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: AgentPermissionReply| {
            let reply = match request.reply {
                PermissionChoice::Once => PermissionReply::Once,
                PermissionChoice::Always => PermissionReply::Always,
                PermissionChoice::Reject => PermissionReply::Reject {
                    message: request.message.filter(|message| !message.trim().is_empty()),
                },
            };
            agents()
                .await?
                .reply_permission(&request.process_id, &request.request_id, reply)
                .await
                .map(|()| ok())
        },
    );
    operations.add(
        "patterm:agent:question",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: AgentQuestionReply| {
            agents()
                .await?
                .reply_question(&request.process_id, &request.request_id, request.answers)
                .await
                .map(|()| ok())
        },
    );
    operations.add(
        "patterm:agent:form",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: AgentFormReply| {
            let action = match request.action {
                FormChoice::Accept => FormAction::Accept,
                FormChoice::Decline => FormAction::Decline,
                FormChoice::Cancel => FormAction::Cancel,
            };
            agents()
                .await?
                .reply_form(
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
        async |_caller: Caller, request: AgentConfigure| {
            let model = request.selector == "model";
            let result = agents()
                .await?
                .command(
                    &request.process_id,
                    Command::Configure {
                        selector: request.selector,
                        value: request.value,
                    },
                )
                .await?;
            if model {
                super::compaction::signal(&request.process_id, super::compaction::Signal::Model)
                    .await;
            }
            Ok(result)
        },
    );
    operations.add(
        "patterm:agent:command",
        Lane::Interruptible,
        Access::Controller,
        async |_caller: Caller, request: AgentCommand| {
            agents()
                .await?
                .turn_command(
                    &request.process_id,
                    Command::Command {
                        name: request.name,
                        text: request.text,
                    },
                )
                .await
        },
    );
    operations.add(
        "patterm:agent:goal",
        Lane::Interruptible,
        Access::Controller,
        async |_caller: Caller, request: AgentGoal| {
            // Setting or resuming a goal starts work, as a message does.
            if matches!(request.action, GoalChoice::Set | GoalChoice::Resume) {
                user_moved_on(&request.process_id).await;
            }
            let action = match request.action {
                GoalChoice::Set => GoalAction::Set,
                GoalChoice::Pause => GoalAction::Pause,
                GoalChoice::Resume => GoalAction::Resume,
                GoalChoice::Clear => GoalAction::Clear,
            };
            agents()
                .await?
                .turn_command(
                    &request.process_id,
                    Command::Goal {
                        action,
                        objective: request.objective,
                    },
                )
                .await
        },
    );
    operations.add(
        "patterm:agent:compact",
        Lane::Interruptible,
        Access::Controller,
        async |_caller: Caller, request: AgentRequest| {
            agents()
                .await?
                .turn_command(&request.process_id, Command::Compact)
                .await
        },
    );
    operations.add(
        "patterm:agent:queue",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: AgentQueueUpdate| {
            if request.action == QueueAction::Steer {
                user_moved_on(&request.process_id).await;
            }
            agents()
                .await?
                .update_queued(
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
        async |_caller: Caller, request: AgentRestart| {
            let terminals = laravel::resolve::<crate::terminals::Terminals>().await?;
            laravel::resolve::<super::restart::Restarts>()
                .await?
                .restart(
                    &terminals,
                    &request.process_id,
                    &request.project_id,
                    request.force,
                )
                .await
        },
    );
    operations.add(
        "patterm:agent:close-answer",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: AgentCloseAnswer| {
            let messages = laravel::resolve::<crate::agent_messages::AgentMessages>().await?;
            let terminals = laravel::resolve::<crate::terminals::Terminals>().await?;
            crate::notifications::close_requests::answer(
                &messages,
                &terminals,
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
        async |_caller: Caller, request: AgentTask| {
            agents()
                .await?
                .command(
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

async fn subscribe(caller: Caller, request: AgentSubscribe) -> laravel::Result<AgentSubscribed> {
    if !request.subscribed {
        caller
            .sockets
            .unsubscribe(caller.client, &request.process_id);
        return Ok(AgentSubscribed {
            controlling: false,
            conversation: None,
            snapshot_error: None,
        });
    }
    // Subscribed first: events that race the read carry later revisions.
    let controlling = caller
        .sockets
        .subscribe(caller.client, &request.process_id)?;
    if request.snapshot != Some(true) {
        return Ok(AgentSubscribed {
            controlling,
            conversation: None,
            snapshot_error: None,
        });
    }
    let agents = agents().await?;
    // The pane opening a hibernated agent's conversation wakes it, as TS's
    // controls read did; prefetches read it over HTTP and leave it asleep.
    // One that can't wake shows what it had.
    if agents.is_hibernated(&request.process_id)
        && let Err(error) = agents.ensure_awake(&request.process_id).await
    {
        tracing::warn!(%error, process = %request.process_id, "a hibernated agent could not wake for its conversation");
    }
    match agents.conversation(&request.process_id).await {
        Ok(conversation) => Ok(AgentSubscribed {
            controlling,
            conversation: Some(conversation),
            snapshot_error: None,
        }),
        Err(error) => Ok(AgentSubscribed {
            controlling,
            conversation: None,
            snapshot_error: Some(error.to_string()),
        }),
    }
}

impl Agents {
    /// The conversation with Patterm's held prompts in its queue.
    pub async fn conversation(&self, process_id: &str) -> laravel::Result<AgentConversation> {
        let subscribed = self.conversation_snapshot(process_id).await?;
        // A hibernated agent's saved snapshot would repeat old windows; its
        // future live snapshots record them.
        if !self.is_hibernated(process_id)
            && let Some(session_id) = self.session_of(process_id)
        {
            self.record_snapshot_limits(&session_id, &subscribed.snapshot)
                .await;
        }
        let mut snapshot = subscribed.snapshot;
        self.with_approvals(process_id, &mut snapshot).await;
        let held = self.held_queue(process_id).await?;
        snapshot.queue.extend(held);
        let harness = self.harness_of(process_id).unwrap_or_default();
        let capabilities = patterm_protocol::harnesses::HarnessId::parse(&harness)
            .map(patterm_protocol::harnesses::AgentCapabilities::of);
        Ok(AgentConversation {
            process_id: process_id.to_owned(),
            epoch: subscribed.epoch,
            harness,
            capabilities,
            snapshot,
        })
    }

    /// A browser's prompt. File references and uploads are checked against
    /// the agent's working directory and the upload store first.
    pub async fn send_input(self: &Arc<Self>, request: AgentSend) -> laravel::Result<AgentSent> {
        let (references, attachments) = super::files::resolve(
            &request.process_id,
            &request.references,
            &request.attachments,
        )
        .await?;
        let sent = self
            .send(
                &request.process_id,
                Resolved {
                    text: request.text,
                    message_id: Some(request.message_id),
                    references,
                    attachments,
                    ..Resolved::default()
                },
            )
            .await?;
        // The user moved the agent on, even when the message waits.
        crate::notifications::close_requests::clear(&request.process_id).await?;
        user_moved_on(&request.process_id).await;
        Ok(sent)
    }

    pub async fn reply_permission(
        &self,
        process_id: &str,
        request_id: &str,
        reply: PermissionReply,
    ) -> laravel::Result<()> {
        if Approvals::handles(request_id) {
            let approvals = laravel::resolve::<Approvals>().await?;
            if !approvals.reply(process_id, request_id, &reply).await? {
                return Err(laravel::abort_with(
                    laravel::http::StatusCode::CONFLICT,
                    "This MCP tool permission request is no longer pending",
                ));
            }
            return Ok(());
        }
        self.command(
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
        process_id: &str,
        request_id: &str,
        answers: Vec<Vec<String>>,
    ) -> laravel::Result<()> {
        self.command(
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
        process_id: &str,
        form_id: &str,
        action: FormAction,
        content: serde_json::Map<String, Value>,
    ) -> laravel::Result<()> {
        self.command(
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
async fn user_moved_on(process_id: &str) {
    if let Err(error) = crate::auto_summaries::user_input(process_id).await {
        tracing::warn!(process = process_id, %error, "an agent could not be enrolled for summaries");
    }
    if let Err(error) = crate::status_labels::user_input(process_id).await {
        tracing::warn!(process = process_id, %error, "an agent's status label could not be cleared");
    }
    if let Err(error) = crate::snooze::user_input(process_id).await {
        tracing::warn!(process = process_id, %error, "a snoozed agent could not be woken");
    }
}

async fn agents() -> laravel::Result<Arc<Agents>> {
    Ok(laravel::resolve::<Agents>().await?.into())
}

fn ok() -> Value {
    json!({ "ok": true })
}
