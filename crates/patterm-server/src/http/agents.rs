//! Reads of an Integrated agent's conversation. Writes go over the
//! `/api/events` socket, where only the controlling client may send them.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::agents::{
    AgentConversation, AgentDelivery, DeliveryQuery, OlderQuery, TaskOutputQuery,
};
use patterm_protocol::conversation::OlderPage;
use patterm_protocol::harness_host::Command;
use serde_json::Value;

use super::ApiQuery;
use crate::agents::Agents;

pub fn routes(route: &mut Router) {
    route.get("/agents/{process}/conversation", conversation);
    route.get("/agents/{process}/older", older);
    route.get("/agents/{process}/delivery", delivery);
    route.get("/agents/{process}/tasks/{task}/output", task_output);
}

async fn conversation(
    agents: Inject<Agents>,
    Params(process_id): Params<String>,
) -> laravel::Result<Json<AgentConversation>> {
    Ok(Json(agents.conversation(&process_id).await?))
}

async fn older(
    agents: Inject<Agents>,
    Params(process_id): Params<String>,
    ApiQuery(query): ApiQuery<OlderQuery>,
) -> laravel::Result<Json<OlderPage>> {
    Ok(Json(agents.older(&process_id, &query.cursor).await?))
}

async fn delivery(
    agents: Inject<Agents>,
    Params(process_id): Params<String>,
    ApiQuery(query): ApiQuery<DeliveryQuery>,
) -> laravel::Result<Json<AgentDelivery>> {
    let agents: std::sync::Arc<Agents> = agents.into();
    let state = agents.delivery(&process_id, &query.message_id).await?;
    Ok(Json(AgentDelivery { state }))
}

async fn task_output(
    agents: Inject<Agents>,
    Params((process_id, task_id)): Params<(String, String)>,
    ApiQuery(query): ApiQuery<TaskOutputQuery>,
) -> laravel::Result<Json<Value>> {
    Ok(Json(
        agents
            .command(
                &process_id,
                Command::TaskOutput {
                    task_id,
                    since: query.since,
                    cursor: query.cursor,
                },
            )
            .await?,
    ))
}
