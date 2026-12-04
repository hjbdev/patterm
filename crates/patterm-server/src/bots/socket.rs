//! The bot operation a browser sends over its socket: a restart writes to
//! the bot's session, so only the client controlling it may ask.

use patterm_protocol::bots::{BotRestart, BotState};

use super::Bots;
use crate::socket::{Access, Caller, Lane, Operations};

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:bot:restart",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: BotRestart| -> laravel::Result<BotState> {
            laravel::resolve::<Bots>()
                .await?
                .restart_process(&request.process_id, request.fresh)
                .await
        },
    );
}
