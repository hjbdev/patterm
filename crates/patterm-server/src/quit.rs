//! Quit: stops everything Patterm runs on this machine, then the server.
//! Closing a client never does this.

use laravel::http::StatusCode;
use patterm_protocol::socket::ServerEvent;

use crate::bots::Bots;
use crate::harness::Harnesses;
use crate::hosts::Supervisor;
use crate::lifecycle::Lifecycle;
use crate::processes;
use crate::routines::Routines;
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
    // No run or bot starts, or is used up by a launch that fails, while
    // the hosts go; launches already under way finish first.
    let routines = laravel::resolve::<Routines>().await?;
    let bots = laravel::resolve::<Bots>().await?;
    tokio::join!(routines.quit(), bots.quit());
    hosts.terminals.begin_stopping();
    hosts.harnesses.begin_stopping();
    if let Err(error) = hosts.supervisor.stop_all().await {
        tracing::error!(%error, "Quit could not stop every host");
        hosts.terminals.end_stopping();
        hosts.harnesses.end_stopping();
        routines.quit_failed();
        bots.quit_failed();
        return Err(laravel::abort_with(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Quit could not stop every managed process; check the service journal",
        ));
    }
    processes::mark_all_stopped().await?;
    laravel::resolve::<crate::bots::discord::Discord>()
        .await?
        .shut_down();
    laravel::resolve::<Timers>().await?.cancel_all().await?;
    // Clients that hear this stop reconnecting.
    sockets.broadcast(&ServerEvent::ApplicationStopped);
    sockets.close_all(1001, "Patterm quit");
    lifecycle.request_quit();
    Ok(())
}
