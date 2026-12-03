//! Quit: stops everything Patterm runs on this machine, then the server.
//! Closing a client never does this.

use laravel::http::StatusCode;

use crate::hosts::Supervisor;
use crate::lifecycle::Lifecycle;
use crate::processes;
use crate::terminals::Terminals;

pub async fn quit(
    terminals: &Terminals,
    supervisor: &Supervisor,
    lifecycle: &Lifecycle,
) -> laravel::Result<()> {
    terminals.begin_stopping();
    supervisor.stop_all().await.map_err(|error| {
        tracing::error!(%error, "Quit could not stop every host");
        laravel::abort_with(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Quit could not stop every managed process; check the service journal",
        )
    })?;
    processes::mark_all_stopped().await?;
    lifecycle.request_quit();
    Ok(())
}
