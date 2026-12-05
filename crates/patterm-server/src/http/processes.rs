//! Shells and commands: `POST /api/processes`, and per process
//! `PUT /api/processes/{id}`, `PUT .../name`, `POST .../restart`,
//! `POST .../stop` and `POST .../close`; for agents,
//! `PUT .../status-label`, and `POST` and `DELETE .../snooze` and
//! `DELETE .../snooze/reminder`.

use axum::Json;
use axum::extract::{Path, State};
use patterm_protocol::processes::{
    ClosedProcesses, CreateProcess, CreatedProcess, RenameProcess, StoppedProcess, UpdateProcess,
    UpdatedProcess,
};
use patterm_protocol::snooze::{AgentSnoozed, ReminderDismissed, SnoozeAgent};
use patterm_protocol::status_labels::{PinnedStatusLabel, SetStatusLabel};

use super::{ApiJson, ApiRouter};
use crate::app::App;
use crate::error::AppResult;
use crate::processes;
use crate::status_labels::{self, Source};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .post("/api/processes", create)
        .put("/api/processes/{process}", update)
        .put("/api/processes/{process}/name", rename)
        .post("/api/processes/{process}/restart", restart)
        .post("/api/processes/{process}/stop", stop)
        .post("/api/processes/{process}/close", close)
        .put("/api/processes/{process}/status-label", set_status_label)
        .post("/api/processes/{process}/snooze", snooze)
        .delete("/api/processes/{process}/snooze", unsnooze)
        .delete(
            "/api/processes/{process}/snooze/reminder",
            dismiss_reminder,
        )
}

/// Pins a label on an agent, by ID or name, or clears it with `null`.
async fn set_status_label(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<SetStatusLabel>,
) -> AppResult<Json<PinnedStatusLabel>> {
    Ok(Json(
        status_labels::set(&app, &id, input.label.as_deref(), Source::User).await?,
    ))
}

/// Snoozes a running agent until its next message.
async fn snooze(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<SnoozeAgent>,
) -> AppResult<Json<AgentSnoozed>> {
    crate::snooze::snooze_agent(&app, &id, input.reminder.as_deref()).await?;
    Ok(Json(AgentSnoozed { snoozed: true }))
}

/// Wakes it now and drops its reminder.
async fn unsnooze(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<AgentSnoozed>> {
    crate::snooze::unsnooze_agent(&app, &id).await?;
    Ok(Json(AgentSnoozed { snoozed: false }))
}

async fn dismiss_reminder(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<ReminderDismissed>> {
    Ok(Json(ReminderDismissed {
        dismissed: crate::snooze::dismiss_reminder(&app, &id).await?,
    }))
}

async fn create(
    State(app): State<App>,
    ApiJson(input): ApiJson<CreateProcess>,
) -> AppResult<Json<CreatedProcess>> {
    Ok(Json(processes::create(&app, input).await?))
}

async fn update(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateProcess>,
) -> AppResult<Json<UpdatedProcess>> {
    Ok(Json(processes::update(&app, &id, input).await?))
}

async fn rename(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<RenameProcess>,
) -> AppResult<Json<RenameProcess>> {
    processes::rename(&app, &id, &input.name).await?;
    Ok(Json(input))
}

async fn restart(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<CreatedProcess>> {
    Ok(Json(processes::restart(&app, &id).await?))
}

async fn stop(State(app): State<App>, Path(id): Path<String>) -> AppResult<Json<StoppedProcess>> {
    Ok(Json(processes::stop(&app, &id).await?))
}

async fn close(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<ClosedProcesses>> {
    Ok(Json(processes::close(&app, &id).await?))
}
