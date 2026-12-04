//! Quit: stops everything Patterm runs on this machine, then the server.
//! Closing a client never does this.

use laravel::http::StatusCode;
use patterm_protocol::socket::ServerEvent;

use crate::harness::Harnesses;
use crate::hosts::Supervisor;
use crate::lifecycle::Lifecycle;
use crate::processes;
use crate::socket::Sockets;
use crate::terminals::Terminals;
use crate::timers::Timers;

/// Everything Quit stops.
#[derive(Clone, Copy)]
pub struct Hosts<'a> {
    pub terminals: &'a Terminals,
    pub harnesses: &'a Harnesses,
    pub supervisor: &'a Supervisor,
}

pub async fn quit(
    hosts: Hosts<'_>,
    lifecycle: &Lifecycle,
    sockets: &Sockets,
) -> laravel::Result<()> {
    hosts.terminals.begin_stopping();
    hosts.harnesses.begin_stopping();
    hosts.supervisor.stop_all().await.map_err(|error| {
        tracing::error!(%error, "Quit could not stop every host");
        hosts.terminals.end_stopping();
        hosts.harnesses.end_stopping();
        laravel::abort_with(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Quit could not stop every managed process; check the service journal",
        )
    })?;
    processes::mark_all_stopped().await?;
    laravel::resolve::<Timers>().await?.cancel_all().await?;
    // Clients that hear this stop reconnecting.
    sockets.broadcast(&ServerEvent::ApplicationStopped);
    sockets.close_all(1001, "Patterm quit");
    lifecycle.request_quit();
    Ok(())
}
