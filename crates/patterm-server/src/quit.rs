//! Quit: stops everything Patterm runs on this machine, then the server.
//! Closing a client never does this.

use axum::http::StatusCode;
use patterm_protocol::socket::ServerEvent;

use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::processes;

pub async fn quit(app: &App) -> AppResult<()> {
    // No run or bot starts, or is used up by a launch that fails, while
    // the hosts go; launches already under way finish first.
    tokio::join!(app.routines.quit(), app.automations.quit(), app.bots.quit());
    app.terminals.begin_stopping();
    app.harnesses.begin_stopping();
    if let Err(error) = app.supervisor.stop_all().await {
        tracing::error!(%error, "Quit could not stop every host");
        app.terminals.end_stopping();
        app.harnesses.end_stopping();
        app.routines.quit_failed();
        app.automations.quit_failed();
        app.bots.quit_failed();
        return Err(AppError::http(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Quit could not stop every managed process; check the service journal",
        ));
    }
    processes::mark_all_stopped(&app.db).await?;
    app.sandboxes.shutdown();
    app.discord.shut_down();
    app.timers.cancel_all(app).await?;
    // A client that hears this says Patterm stopped. One reconnecting before
    // the listeners close would take that back, so none is let in.
    app.lifecycle.begin_stopping();
    app.sockets.broadcast(&ServerEvent::ApplicationStopped);
    app.sockets.close_all(1001, "Patterm quit");
    app.lifecycle.request_quit();
    Ok(())
}
