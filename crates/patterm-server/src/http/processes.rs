//! Shells and commands: `POST /api/processes`, and per process
//! `PUT /api/processes/{id}`, `PUT .../name`, `POST .../restart`,
//! `POST .../stop` and `POST .../close`; for agents,
//! `PUT .../status-label`, and `POST` and `DELETE .../snooze` and
//! `DELETE .../snooze/reminder`.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::processes::{
    ClosedProcesses, CreateProcess, CreatedProcess, RenameProcess, StoppedProcess, UpdateProcess,
    UpdatedProcess,
};
use patterm_protocol::snooze::{AgentSnoozed, ReminderDismissed, SnoozeAgent};
use patterm_protocol::status_labels::{PinnedStatusLabel, SetStatusLabel};

use super::ApiJson;
use crate::processes;
use crate::status_labels::{self, Source};
use crate::terminals::Terminals;

pub fn routes(route: &mut Router) {
    route.post("/processes", create);
    route.put("/processes/{process}", update);
    route.put("/processes/{process}/name", rename);
    route.post("/processes/{process}/restart", restart);
    route.post("/processes/{process}/stop", stop);
    route.post("/processes/{process}/close", close);
    route.put("/processes/{process}/status-label", set_status_label);
    route.post("/processes/{process}/snooze", snooze);
    route.delete("/processes/{process}/snooze", unsnooze);
    route.delete("/processes/{process}/snooze/reminder", dismiss_reminder);
}

/// Pins a label on an agent, by ID or name, or clears it with `null`.
async fn set_status_label(
    Params(id): Params<String>,
    ApiJson(input): ApiJson<SetStatusLabel>,
) -> laravel::Result<Json<PinnedStatusLabel>> {
    Ok(Json(
        status_labels::set(&id, input.label.as_deref(), Source::User).await?,
    ))
}

/// Snoozes a running agent until its next message.
async fn snooze(
    Params(id): Params<String>,
    ApiJson(input): ApiJson<SnoozeAgent>,
) -> laravel::Result<Json<AgentSnoozed>> {
    crate::snooze::snooze_agent(&id, input.reminder.as_deref()).await?;
    Ok(Json(AgentSnoozed { snoozed: true }))
}

/// Wakes it now and drops its reminder.
async fn unsnooze(Params(id): Params<String>) -> laravel::Result<Json<AgentSnoozed>> {
    crate::snooze::unsnooze_agent(&id).await?;
    Ok(Json(AgentSnoozed { snoozed: false }))
}

async fn dismiss_reminder(Params(id): Params<String>) -> laravel::Result<Json<ReminderDismissed>> {
    Ok(Json(ReminderDismissed {
        dismissed: crate::snooze::dismiss_reminder(&id).await?,
    }))
}

async fn create(
    terminals: Inject<Terminals>,
    ApiJson(input): ApiJson<CreateProcess>,
) -> laravel::Result<Json<CreatedProcess>> {
    Ok(Json(processes::create(&terminals, input).await?))
}

async fn update(
    terminals: Inject<Terminals>,
    Params(id): Params<String>,
    ApiJson(input): ApiJson<UpdateProcess>,
) -> laravel::Result<Json<UpdatedProcess>> {
    Ok(Json(processes::update(&terminals, &id, input).await?))
}

async fn rename(
    Params(id): Params<String>,
    ApiJson(input): ApiJson<RenameProcess>,
) -> laravel::Result<Json<RenameProcess>> {
    processes::rename(&id, &input.name).await?;
    Ok(Json(input))
}

async fn restart(
    terminals: Inject<Terminals>,
    Params(id): Params<String>,
) -> laravel::Result<Json<CreatedProcess>> {
    Ok(Json(processes::restart(&terminals, &id).await?))
}

async fn stop(
    terminals: Inject<Terminals>,
    Params(id): Params<String>,
) -> laravel::Result<Json<StoppedProcess>> {
    Ok(Json(processes::stop(&terminals, &id).await?))
}

async fn close(
    terminals: Inject<Terminals>,
    Params(id): Params<String>,
) -> laravel::Result<Json<ClosedProcesses>> {
    Ok(Json(processes::close(&terminals, &id).await?))
}
