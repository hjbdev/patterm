//! `GET /api/commands`, with the client's context as its query, and
//! `POST /api/commands/run`.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::palette::{CommandContext, CommandList, CommandResult, RunCommand};

use super::ApiJson;
use super::ApiQuery;
use crate::hosts::Supervisor;
use crate::lifecycle::Lifecycle;
use crate::palette;
use crate::socket::Sockets;
use crate::terminals::Terminals;
use crate::workbench::Workbench;

pub fn routes(route: &mut Router) {
    route.get("/commands", list);
    route.post("/commands/run", run);
}

async fn list(
    workbench: Inject<Workbench>,
    ApiQuery(context): ApiQuery<CommandContext>,
) -> laravel::Result<Json<CommandList>> {
    Ok(Json(palette::list(&workbench, &context).await?))
}

async fn run(
    terminals: Inject<Terminals>,
    supervisor: Inject<Supervisor>,
    lifecycle: Inject<Lifecycle>,
    sockets: Inject<Sockets>,
    ApiJson(request): ApiJson<RunCommand>,
) -> laravel::Result<Json<CommandResult>> {
    Ok(Json(
        palette::run(&terminals, &supervisor, &lifecycle, &sockets, request).await?,
    ))
}
