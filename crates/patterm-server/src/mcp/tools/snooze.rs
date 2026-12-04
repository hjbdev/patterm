//! Snoozing is the owner's choice about their own attention, so agents
//! neither see nor call these: hidden `agent_snooze`, `agent_unsnooze`,
//! `agent_snooze_reminder_dismiss`, `project_snooze` and `project_wake`.

use patterm_protocol::snooze::{AgentSnoozed, ProjectSnoozed, ProjectWoke, ReminderDismissed};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::mcp::{Call, Registry};
use crate::snooze::{self, ProjectSnoozes};

pub fn register(registry: &mut Registry) {
    // Each change says what it made stale itself.
    registry
        .tool(
            "agent_snooze",
            "process",
            "Snooze an agent until its next message, with an optional reminder.",
        )
        .hidden()
        .changes(&[])
        .handle(
            async |_call: Call, args: SnoozeInput| -> laravel::Result<AgentSnoozed> {
                snooze::snooze_agent(&args.process_id, args.reminder.as_deref()).await?;
                Ok(AgentSnoozed { snoozed: true })
            },
        );

    registry
        .tool(
            "agent_unsnooze",
            "process",
            "Wake a snoozed agent and drop its reminder.",
        )
        .hidden()
        .changes(&[])
        .handle(
            async |_call: Call, args: TargetInput| -> laravel::Result<AgentSnoozed> {
                snooze::unsnooze_agent(&args.process_id).await?;
                Ok(AgentSnoozed { snoozed: false })
            },
        );

    registry
        .tool(
            "agent_snooze_reminder_dismiss",
            "process",
            "Dismiss the reminder a woken agent shows.",
        )
        .hidden()
        .changes(&[])
        .handle(
            async |_call: Call, args: TargetInput| -> laravel::Result<ReminderDismissed> {
                Ok(ReminderDismissed {
                    dismissed: snooze::dismiss_reminder(&args.process_id).await?,
                })
            },
        );

    registry
        .tool(
            "project_snooze",
            "project",
            "Snooze a project until a time, holding its notifications.",
        )
        .hidden()
        .changes(&[])
        .handle(
            async |_call: Call, args: ProjectSnoozeInput| -> laravel::Result<ProjectSnoozed> {
                laravel::resolve::<ProjectSnoozes>()
                    .await?
                    .snooze(&args.project_id, &args.until)
                    .await
            },
        );

    registry
        .tool(
            "project_wake",
            "project",
            "Wake a snoozed project and summarise its held notifications.",
        )
        .hidden()
        .changes(&[])
        .handle(
            async |_call: Call, args: ProjectTargetInput| -> laravel::Result<ProjectWoke> {
                laravel::resolve::<ProjectSnoozes>()
                    .await?
                    .wake(&args.project_id)
                    .await
            },
        );
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SnoozeInput {
    process_id: String,
    /// Shown on the agent when it wakes.
    reminder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TargetInput {
    process_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProjectSnoozeInput {
    project_id: String,
    /// When it wakes, as an ISO date-time with an offset, in the future.
    until: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProjectTargetInput {
    project_id: String,
}
