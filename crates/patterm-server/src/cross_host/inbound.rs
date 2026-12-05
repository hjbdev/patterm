use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use futures_util::FutureExt as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Executor, Sqlite, SqliteConnection};

use super::{
    Deliver, Delivery, MESSAGE_MAX_BYTES, MessageStatus, NOT_AVAILABLE, Peers,
    REMOTE_CONTEXT_READ_TOOLS, REMOTE_READ_TOOLS, REMOTE_ROUTINE_TOOLS, RoutineAgent, RoutineCall,
};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::{Call, Caller};
use crate::pairing::{PeerCaller, hosts, projects};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};
use crate::util::lock;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Incoming {
    peer_message_id: String,
    project_id: String,
    from_process_id: String,
    to_process_id: String,
    body: String,
}

fn bad_request(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn valid_id(id: &str) -> bool {
    (1..=200).contains(&id.encode_utf16().count())
}

/// `agents.message`: delivers a message from an agent on `caller` to a
/// local agent. A repeat of one being delivered joins that delivery, so a
/// retry after a reconnect never types it twice.
pub async fn receive(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let input: Incoming =
        serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))?;
    if ![
        &input.peer_message_id,
        &input.project_id,
        &input.from_process_id,
        &input.to_process_id,
    ]
    .iter()
    .all(|id| valid_id(id))
        || input.body.is_empty()
        || input.body.len() > MESSAGE_MAX_BYTES
    {
        return Err(bad_request("Invalid message."));
    }
    let key = (caller.host_id.clone(), input.peer_message_id.clone());
    let task = {
        let mut receiving = lock(&app.peers.messaging().receiving);
        match receiving.get(&key) {
            Some((_, task)) => task.clone(),
            None => {
                let caller = caller.clone();
                let recv_app = app.clone();
                let token = app.peers.messaging().tokens.fetch_add(1, Ordering::Relaxed);
                let owned = key.clone();
                // The delivery owns its entry: it runs to the end even if
                // every waiter goes, and only it removes the entry, so a
                // queued row with no entry was interrupted.
                let handle = tokio::spawn(async move {
                    let _entry = Entry {
                        peers: recv_app.peers.clone(),
                        key: owned,
                        token,
                    };
                    receive_once(&recv_app, &caller, input).await.map_err(shown)
                });
                let task: Pin<Box<dyn Future<Output = _> + Send>> = Box::pin(async move {
                    handle
                        .await
                        .unwrap_or_else(|_| Err((500, "Server Error".to_owned())))
                });
                let task = task.shared();
                receiving.insert(key.clone(), (token, task.clone()));
                task
            }
        }
    };
    task.await.map_err(|(status, message)| {
        AppError::http(
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            message,
        )
    })
}

/// A delivery's entry in [`State::receiving`], removed when the delivery
/// ends, even by a panic, unless a later one replaced it.
struct Entry {
    peers: Peers,
    key: (String, String),
    token: u64,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut receiving = lock(&self.peers.messaging().receiving);
        if receiving
            .get(&self.key)
            .is_some_and(|(current, _)| *current == self.token)
        {
            receiving.remove(&self.key);
        }
    }
}

/// The status a peer sees for a failure, as the link's replies show it.
fn shown(error: AppError) -> (u16, String) {
    let status = error.status_code();
    if status.is_client_error() || status == StatusCode::SERVICE_UNAVAILABLE {
        (status.as_u16(), error.client_message())
    } else {
        tracing::error!(%error, "cross-host message delivery failed");
        (500, "Server Error".to_owned())
    }
}

fn reply(status: MessageStatus, error: Option<String>) -> Value {
    json!({ "status": status, "error": error })
}

async fn known_in(
    tx: &mut SqliteConnection,
    caller: &PeerCaller,
    peer_message_id: &str,
) -> AppResult<Option<Value>> {
    #[derive(sqlx::FromRow)]
    struct Known {
        host_id: String,
        status: String,
        error: Option<String>,
    }
    let Some(row) = sqlx::query_as::<_, Known>(
        "select host_id, status, error from peer_messages where id = ? and direction = 'in'",
    )
    .bind(peer_message_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    if row.host_id != caller.host_id {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "That message ID belongs to another host.",
        ));
    }
    let status = MessageStatus::parse(&row.status);
    if status != MessageStatus::Queued {
        return Ok(Some(reply(status, row.error)));
    }
    let error = "An earlier delivery of this message was interrupted.";
    sqlx::query(
        "update peer_messages set status = 'uncertain', error = ?, updated_at = ?
         where id = ? and direction = 'in' and status = 'queued'",
    )
    .bind(error)
    .bind(now_iso())
    .bind(peer_message_id)
    .execute(&mut *tx)
    .await?;
    Ok(Some(reply(
        MessageStatus::Uncertain,
        Some(error.to_owned()),
    )))
}

async fn known_on(
    db: &Database,
    caller: &PeerCaller,
    peer_message_id: &str,
) -> AppResult<Option<Value>> {
    let mut tx = db.begin().await?;
    let out = known_in(&mut tx, caller, peer_message_id).await?;
    tx.commit().await?;
    Ok(out)
}

async fn claim_in(
    tx: &mut SqliteConnection,
    caller: &PeerCaller,
    input: &Incoming,
    status: MessageStatus,
    error: Option<&str>,
    project_id: Option<&str>,
) -> AppResult<()> {
    let stamp = now_iso();
    sqlx::query(
        "insert into peer_messages
           (id, direction, host_id, project_id, from_process_id, to_process_id, body,
            status, error, created_at, updated_at)
         values (?, 'in', ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&input.peer_message_id)
    .bind(&caller.host_id)
    .bind(project_id)
    .bind(&input.from_process_id)
    .bind(&input.to_process_id)
    .bind(&input.body)
    .bind(status.as_str())
    .bind(error)
    .bind(&stamp)
    .bind(&stamp)
    .execute(tx)
    .await?;
    Ok(())
}

async fn receive_once(app: &App, caller: &PeerCaller, input: Incoming) -> AppResult<Value> {
    enum Admission {
        Reply(Value),
        Deliver(String, Deliver),
    }
    let me = hosts::identity(&app.db).await?.name;
    // Authorise and claim on the writer before handing off to terminal input.
    let mut tx = app.db.begin().await?;
    let admission = if let Some(answer) = known_in(&mut tx, caller, &input.peer_message_id).await? {
        Admission::Reply(answer)
    } else if !projects::linked_on(&mut *tx, &caller.host_id, &input.project_id).await? {
        let error = format!("That project is no longer linked with {me}.");
        claim_in(
            &mut tx,
            caller,
            &input,
            MessageStatus::Bounced,
            Some(&error),
            None,
        )
        .await?;
        Admission::Reply(reply(MessageStatus::Bounced, Some(error)))
    } else {
        // Only agents receive messages. Typing one into a shell or command
        // would run it, which would let another host control this one.
        #[derive(sqlx::FromRow)]
        struct Target {
            status: String,
            kind: String,
            exited_at: Option<String>,
            session_id: Option<String>,
        }
        let target = sqlx::query_as::<_, Target>(
            "select processes.status, processes.kind, sessions.exited_at, sessions.id as session_id
             from processes left join sessions on sessions.process_id = processes.id
             where processes.id = ? and processes.project_id = ?
             order by sessions.started_at desc limit 1",
        )
        .bind(&input.to_process_id)
        .bind(&input.project_id)
        .fetch_optional(&mut *tx)
        .await?;
        let to = &input.to_process_id;
        let project = Some(input.project_id.as_str());
        if let Some(target) = target {
            if let Some(session_id) = target.session_id.filter(|_| target.kind == "agent") {
                if target.status != "running" || target.exited_at.is_some() {
                    let error = format!("{me}:{to} has exited.");
                    claim_in(
                        &mut tx,
                        caller,
                        &input,
                        MessageStatus::Bounced,
                        Some(&error),
                        project,
                    )
                    .await?;
                    Admission::Reply(reply(MessageStatus::Bounced, Some(error)))
                } else {
                    let Some(deliver) = app.peers.messaging().deliver.get().cloned() else {
                        // The sender keeps it queued and tries again.
                        return Err(AppError::http(
                            StatusCode::SERVICE_UNAVAILABLE,
                            NOT_AVAILABLE,
                        ));
                    };
                    claim_in(
                        &mut tx,
                        caller,
                        &input,
                        MessageStatus::Queued,
                        None,
                        project,
                    )
                    .await?;
                    Admission::Deliver(session_id, deliver)
                }
            } else {
                let error = format!("{me}:{to} is not an agent. Messages only reach agents.");
                claim_in(
                    &mut tx,
                    caller,
                    &input,
                    MessageStatus::Bounced,
                    Some(&error),
                    project,
                )
                .await?;
                Admission::Reply(reply(MessageStatus::Bounced, Some(error)))
            }
        } else {
            let error = format!("{me} has no process {to} in this project.");
            claim_in(
                &mut tx,
                caller,
                &input,
                MessageStatus::Bounced,
                Some(&error),
                project,
            )
            .await?;
            Admission::Reply(reply(MessageStatus::Bounced, Some(error)))
        }
    };
    tx.commit().await?;
    let (session_id, deliver) = match admission {
        Admission::Reply(answer) => return Ok(answer),
        Admission::Deliver(session_id, deliver) => (session_id, deliver),
    };
    let to = &input.to_process_id;
    let from = format!("{}:{}", caller.name, input.from_process_id);
    let text = format!(
        "[message from {from}]\n{}\n\n(Reply with send_message target_process_id \"{from}\".)",
        input.body
    );
    let delivery = match deliver(to.clone(), text).await {
        Ok(delivery) => delivery,
        Err(error) => {
            let error = format!("Delivery to {me}:{to} failed: {error}");
            if !settle_in(
                app.db.write(),
                &input.peer_message_id,
                MessageStatus::Bounced,
                Some(&error),
            )
            .await?
            {
                return Ok(known_on(&app.db, caller, &input.peer_message_id)
                    .await?
                    .unwrap_or_else(|| reply(MessageStatus::Uncertain, None)));
            }
            return Ok(reply(MessageStatus::Bounced, Some(error)));
        }
    };
    let (status, error) = match delivery {
        Delivery::Delivered => (MessageStatus::Delivered, None),
        Delivery::Uncertain => (
            MessageStatus::Uncertain,
            Some("The agent may or may not have received this message.".to_owned()),
        ),
    };
    let mut metadata = json!({
        "from_host_id": caller.host_id,
        "from_process_id": input.from_process_id,
        "to_process_id": to,
        "body": input.body,
        "peer_message_id": input.peer_message_id,
    });
    if delivery == Delivery::Uncertain {
        metadata["delivery"] = json!("uncertain");
    }
    // Only the claim that is still queued records the outcome; anything
    // else settled it first and its answer stands.
    let mut tx = app.db.begin().await?;
    let settled = if settle_in(&mut *tx, &input.peer_message_id, status, error.as_deref()).await? {
        TimelineEvent {
            event_type: "message.received",
            project_id: Some(&input.project_id),
            session_id: Some(&session_id),
            process_id: None,
            actor: &Actor {
                kind: ActorKind::RemoteAgent,
                id: Some(from.clone()),
            },
            metadata,
        }
        .append_in(&mut tx)
        .await?;
        true
    } else {
        false
    };
    tx.commit().await?;
    if !settled {
        return Ok(known_on(&app.db, caller, &input.peer_message_id)
            .await?
            .unwrap_or_else(|| reply(MessageStatus::Uncertain, None)));
    }
    Ok(reply(status, error))
}

/// Settles a claimed incoming message; false if it was no longer queued.
async fn settle_in<'e, E>(
    executor: E,
    id: &str,
    status: MessageStatus,
    error: Option<&str>,
) -> AppResult<bool>
where
    E: Executor<'e, Database = Sqlite>,
{
    Ok(sqlx::query(
        "update peer_messages set status = ?, error = ?, updated_at = ?
         where id = ? and direction = 'in' and status = 'queued'",
    )
    .bind(status.as_str())
    .bind(error)
    .bind(now_iso())
    .bind(id)
    .execute(executor)
    .await?
    .rows_affected()
        == 1)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadRequest {
    project_id: String,
    tool: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoutineRequest {
    project_id: String,
    tool: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
    agent: RoutineAgent,
}

async fn require_link(db: &Database, caller: &PeerCaller, project_id: &str) -> AppResult<()> {
    if projects::linked(db, &caller.host_id, project_id).await? {
        Ok(())
    } else {
        Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!("That project is not linked with {}.", caller.name),
        ))
    }
}

/// `agents.read`: one of [`REMOTE_READ_TOOLS`], within a linked project.
pub async fn serve_read(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let input: ReadRequest =
        serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))?;
    if !valid_id(&input.project_id) || input.tool.len() > 100 {
        return Err(bad_request("Invalid request."));
    }
    if !REMOTE_READ_TOOLS.contains(&input.tool.as_str()) {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!("{} cannot run for another host.", input.tool),
        ));
    }
    require_link(&app.db, caller, &input.project_id).await?;
    let arguments = Value::Object(input.arguments.unwrap_or_default());
    if REMOTE_CONTEXT_READ_TOOLS.contains(&input.tool.as_str()) {
        return context_read(app, &input.tool, &input.project_id, arguments).await;
    }
    let remote = Arc::new(remote_caller(&app.db, caller, &input.project_id).await?);
    let tool = app.mcp_tools.public(&input.tool, &remote)?;
    let result = tool
        .run(
            Call {
                app: app.clone(),
                caller: remote,
                tools: app.mcp_tools.clone(),
            },
            arguments,
        )
        .await?;
    Ok(serde_json::from_str(result.get())?)
}

/// A context read run as the owner, within the project.
async fn context_read(
    app: &App,
    tool: &str,
    project_id: &str,
    mut arguments: Value,
) -> AppResult<Value> {
    use crate::context::{ContextActor, operations};
    if let Value::Object(fields) = &mut arguments {
        fields.insert("project_id".to_owned(), json!(project_id));
    }
    let checked = operations::validate(tool, &arguments).ok_or_else(|| {
        AppError::http(
            StatusCode::FORBIDDEN,
            format!("{tool} cannot run for another host."),
        )
    })?;
    checked
        .map_err(|problem| AppError::refused(format!("invalid arguments for {tool}: {problem}")))?;
    let actor = ContextActor::user(&app.db, project_id).await?;
    let raw = operations::run_as_user(app, tool, &actor, arguments).await?;
    Ok(serde_json::from_str(raw.get())?)
}

/// The caller another host's agents read as: scoped to one project, with
/// no session or process here.
pub async fn remote_caller(
    db: &Database,
    caller: &PeerCaller,
    project_id: &str,
) -> AppResult<Caller> {
    let project_path: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    Ok(Caller {
        session_id: format!("remote:{}", caller.host_id),
        project_id: project_id.to_owned(),
        process_id: None,
        session_role: "remote".to_owned(),
        bot_id: None,
        harness: None,
        cwd: None,
        worktree_id: None,
        title: Some(caller.name.clone()),
        parent_process_id: None,
        project_path,
    })
}

/// `agents.routine`: a routine tool for another host's agent, within a
/// linked project.
pub async fn serve_routine(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    let input: RoutineRequest =
        serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))?;
    if !valid_id(&input.project_id) || input.tool.len() > 100 {
        return Err(bad_request("Invalid request."));
    }
    if !REMOTE_ROUTINE_TOOLS.contains(&input.tool.as_str()) {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!("{} cannot run for another host.", input.tool),
        ));
    }
    require_link(&app.db, caller, &input.project_id).await?;
    let Some(serve) = app.peers.messaging().routine.get().cloned() else {
        return Err(AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    serve(RoutineCall {
        host: caller.clone(),
        project_id: input.project_id,
        tool: input.tool,
        arguments: Value::Object(input.arguments.unwrap_or_default()),
        agent: input.agent,
    })
    .await
}
