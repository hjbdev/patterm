//! The owner's paired-host actions behind `/api/hosts`, the pairing request
//! another host sends, and the management-plane methods and events: the
//! TypeScript `HostActions` and `ProjectLinkActions`.

use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::hosts::{
    HostOverview, HostProjects, LinkProject, LinkSuggestion, LinkableProject, PairHost,
    PairingCode, PeerHost, ProjectLink,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::hosts;
use super::{
    CLOSE_UNPAIRED, PEER_PAIR_PATH, PROTOCOL_VERSION, PeerCaller, PeerError, Peers, projects,
};
use crate::app::App;
use crate::error::{AppError, AppResult};

const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
/// Management reads wait as long as the other reads.
const MANAGE_TIMEOUT: Duration = Duration::from_secs(20);

fn invalid(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn not_paired() -> AppError {
    AppError::http(StatusCode::NOT_FOUND, "That host is not paired.")
}

/// `GET /api/hosts`.
pub async fn overview(app: &App) -> AppResult<HostOverview> {
    let blocked = super::pairing_blocked(app).await?;
    let mut listed = Vec::new();
    for peer in hosts::peers(&app.db).await? {
        listed.push(PeerHost {
            link: app.peers.status(&peer.host_id, &peer.created_at),
            projects: projects::links(&app.db, Some(&peer.host_id)).await?,
            host_id: peer.host_id,
            name: peer.name,
            direction: peer.direction,
            url: peer.url,
            grant_id: peer.grant_id,
            show_agents: peer.show_agents,
            created_at: peer.created_at,
            last_connected_at: peer.last_connected_at,
            last_error: peer.last_error,
        });
    }
    Ok(HostOverview {
        identity: hosts::identity(&app.db).await?,
        accepts_pairing: blocked.is_none(),
        pairing_blocked: blocked,
        password_set: app.access.password_set(),
        peers: listed,
    })
}

/// Renames this host and tells its connected peers.
pub async fn rename(app: &App, name: &str) -> AppResult<HostOverview> {
    let fence = app.peers.fence().await;
    let renamed = hosts::rename(&app.db, name).await?;
    if let Some(name) = &renamed {
        crate::relay::names_changed(&app.peers);
        for peer in hosts::peers(&app.db).await? {
            app.peers
                .emit(&peer.host_id, "peer.renamed", Some(json!({ "name": name })));
        }
    }
    drop(fence);
    if renamed.is_some() {
        super::changed(app).await;
    }
    overview(app).await
}

pub async fn create_pairing_code(app: &App) -> AppResult<PairingCode> {
    if let Some(blocked) = super::pairing_blocked(app).await? {
        return Err(AppError::http(StatusCode::CONFLICT, blocked));
    }
    Ok(app.peers.codes().create())
}

pub fn cancel_pairing_code(peers: &Peers) {
    peers.codes().cancel();
}

/// Tailnet hosts are reached over HTTPS. Plain HTTP is only for this
/// machine, such as a second server in a test. The origin, as stored.
pub fn host_url(value: &str) -> AppResult<String> {
    let value = crate::util::js_trim(value);
    let url = (value.encode_utf16().count() <= 2000)
        .then(|| url::Url::parse(value).ok())
        .flatten()
        .ok_or_else(|| {
            invalid("Enter the other host’s address, such as https://workstation.example.ts.net")
        })?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && loopback);
    if !scheme_ok || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(
            "Use an https:// address. Plain http:// is only allowed for this machine.",
        ));
    }
    Ok(url.origin().ascii_serialization())
}

#[derive(Deserialize)]
struct PairReply {
    protocol_version: f64,
    host_id: String,
    name: String,
    credential: String,
}

/// Asks another host to accept this one with the code it shows, and keeps
/// the credential it issues.
pub async fn pair(app: &App, input: PairHost) -> AppResult<HostOverview> {
    let url = host_url(&input.url)?;
    let code = crate::util::js_trim(&input.code);
    if code.is_empty() || code.encode_utf16().count() > 40 {
        return Err(invalid("Enter the pairing code the other host shows."));
    }
    if let Some(blocked) = super::pairing_blocked(app).await? {
        return Err(AppError::http(StatusCode::CONFLICT, blocked));
    }
    let me = hosts::identity(&app.db).await?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PAIR_TIMEOUT)
        .build()
        .map_err(|error| AppError::http(StatusCode::BAD_GATEWAY, error.to_string()))?;
    let response = client
        .post(format!("{url}{PEER_PAIR_PATH}"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "protocol_version": PROTOCOL_VERSION,
                "code": code,
                "host_id": me.host_id,
                "name": me.name,
            })
            .to_string(),
        )
        .send()
        .await
        .map_err(|error| {
            AppError::http(
                StatusCode::BAD_GATEWAY,
                format!("Could not reach {url}: {}", error.without_url()),
            )
        })?;
    let status = response.status();
    let body: Option<Value> = response
        .bytes()
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if !status.is_success() {
        let message = body
            .as_ref()
            .and_then(|body| body["error"].as_str())
            .map_or_else(
                || format!("{url} refused to pair (HTTP {}).", status.as_u16()),
                str::to_owned,
            );
        return Err(AppError::http(StatusCode::CONFLICT, message));
    }
    let remote = body
        .and_then(|body| serde_json::from_value::<PairReply>(body).ok())
        .filter(|remote| {
            hosts::valid_host_id(&remote.host_id)
                && remote.credential.starts_with("ptp_")
                && remote.credential.len() <= 200
        })
        .ok_or_else(|| {
            AppError::http(
                StatusCode::BAD_GATEWAY,
                format!("{url} answered with an invalid pairing reply."),
            )
        })?;
    if remote.protocol_version != PROTOCOL_VERSION as f64 {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "{url} uses an incompatible Patterm version. Update both hosts, then pair again."
            ),
        ));
    }
    {
        let _fence = app.peers.fence().await;
        hosts::save_paired_host(
            &app.db,
            &app.secrets,
            hosts::Remote {
                host_id: &remote.host_id,
                name: &remote.name,
                url: &url,
                credential: &remote.credential,
            },
        )
        .await?;
        crate::relay::names_changed(&app.peers);
        // A re-pair replaces the credential the current link was made with.
        app.peers
            .retire(&remote.host_id, super::CLOSE_REPLACED, "Re-paired");
    }
    app.peers.refresh(app).await;
    app.peers.wake_dialer(&remote.host_id);
    overview(app).await
}

/// The body of another host's pairing request.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairRequest {
    pub protocol_version: Value,
    pub code: String,
    pub host_id: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct PairAccepted {
    pub protocol_version: i64,
    pub host_id: String,
    pub name: String,
    pub credential: String,
}

/// Answers another host's pairing request, as `POST /api/peer/pair`. The
/// version is checked first, so a host on another version keeps its code.
pub async fn accept_pairing(app: &App, body: Value) -> AppResult<PairAccepted> {
    if let Some(version) = body.get("protocol_version").and_then(Value::as_f64) {
        if version.fract() == 0.0 && version < PROTOCOL_VERSION as f64 {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "This host runs a newer Patterm (peer v3). Upgrade the other host, then pair again.",
            ));
        }
        if version != PROTOCOL_VERSION as f64 {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "This host uses an incompatible Patterm version. Update both hosts, then pair again.",
            ));
        }
    }
    let request: PairRequest =
        serde_json::from_value(body).map_err(|_| invalid("Invalid pairing request."))?;
    if request.protocol_version.as_f64() != Some(PROTOCOL_VERSION as f64)
        || request.code.is_empty()
        || request.code.encode_utf16().count() > 40
        || !hosts::valid_host_id(&request.host_id)
    {
        return Err(invalid("Invalid pairing request."));
    }
    if super::pairing_blocked(app).await?.is_some() {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            "This host is not accepting pairing.",
        ));
    }
    let _fence = app.peers.fence().await;
    let me = hosts::identity(&app.db).await?;
    let checked = app.peers.codes().check(&request.code)?;
    let mut tx = app.db.begin().await?;
    let name = hosts::checked_pairing_host_in(&mut tx, &request.host_id, &request.name).await?;
    // The password may have been removed while the request was checked.
    if super::pairing_blocked(app).await?.is_some() {
        return Err(AppError::http(
            StatusCode::FORBIDDEN,
            "This host is not accepting pairing.",
        ));
    }
    app.peers.codes().consume(&checked)?;
    let credential = hosts::issue_grant_in(&mut tx, &request.host_id, &name).await?;
    tx.commit().await?;
    crate::relay::names_changed(&app.peers);
    // Pairing again replaces the host's earlier credential and its link.
    app.peers
        .retire(&request.host_id, super::CLOSE_REPLACED, "Re-paired");
    drop(_fence);
    super::changed(app).await;
    Ok(PairAccepted {
        protocol_version: PROTOCOL_VERSION,
        host_id: me.host_id,
        name: me.name,
        credential,
    })
}

/// Forgets the host here and, when it's connected, there too. A host that
/// is offline keeps its entry and can no longer connect.
pub async fn unpair(app: &App, host_id: &str) -> AppResult<HostOverview> {
    forget(app, host_id, "Unpaired", None).await?;
    overview(app).await
}

/// Removes a host under the fence, closes its link and settles the
/// messages still waiting for it. With `generation`, only while that link
/// generation is current: a late `peer.unpaired` from a retired link must
/// not revoke the pairing that replaced it. Without it the owner unpaired
/// here, and the open link is told `peer.unpaired` before it closes.
async fn forget(app: &App, host_id: &str, reason: &str, generation: Option<u64>) -> AppResult<()> {
    let name = hosts::peer(&app.db, host_id)
        .await?
        .map_or_else(|| "That host".to_owned(), |peer| peer.name);
    let unpaired = {
        let _fence = match generation {
            Some(generation) => match app.peers.commit(host_id, generation).await {
                Some(fence) => fence,
                None => return Ok(()),
            },
            None => app.peers.fence().await,
        };
        // Revoking, deleting the links and settling the queue commit
        // together, so no message is queued for a pairing that is gone.
        let mut tx = app.db.begin().await?;
        hosts::remove_peer_in(&mut tx, host_id).await?;
        let unpaired = crate::cross_host::settle_unpaired_in(&mut tx, host_id, &name).await?;
        tx.commit().await?;
        crate::relay::names_changed(&app.peers);
        if generation.is_some() {
            app.peers.retire(host_id, CLOSE_UNPAIRED, reason);
        } else {
            app.peers.retire_unpaired(host_id, reason);
        }
        // After the link closes, so no reply on it can keep a window again.
        crate::relay::unpaired(&app.peers, host_id);
        unpaired
    };
    crate::cross_host::tell_unpaired(app, unpaired).await;
    app.peers.refresh(app).await;
    workbench_changed(app).await;
    Ok(())
}

pub async fn set_show_agents(app: &App, host_id: &str, show: bool) -> AppResult<HostOverview> {
    if !hosts::set_show_agents(&app.db, host_id, show).await? {
        return Err(not_paired());
    }
    crate::relay::names_changed(&app.peers);
    workbench_changed(app).await;
    overview(app).await
}

/// Both hosts' projects, their links, and links worth suggesting.
pub async fn host_projects(app: &App, host_id: &str) -> AppResult<HostProjects> {
    let peer = require_peer(&app.db, host_id).await?;
    let local = projects::projects(&app.db).await?;
    let remote = remote_projects(&app.peers, &peer).await?;
    projects::refresh_remote_names(&app.db, host_id, &remote).await?;
    let links = projects::links(&app.db, Some(host_id)).await?;
    let mut suggestions = Vec::new();
    for project in &local {
        let Some(remote_url) = project.git_remote.as_deref() else {
            continue;
        };
        if links.iter().any(|link| link.project_id == project.id) {
            continue;
        }
        let matches: Vec<&LinkableProject> = remote
            .iter()
            .filter(|candidate| {
                !links
                    .iter()
                    .any(|link| link.remote_project_id == candidate.id)
                    && candidate.git_remote.as_deref() == Some(remote_url)
            })
            .collect();
        if let [only] = matches.as_slice() {
            suggestions.push(LinkSuggestion {
                project_id: project.id.clone(),
                remote_project_id: only.id.clone(),
            });
        }
    }
    Ok(HostProjects {
        host_id: host_id.to_owned(),
        local,
        remote,
        links,
        suggestions,
    })
}

/// Links a local project to one on the host. The other host records its
/// half first, so a refusal there changes nothing here.
pub async fn link(app: &App, host_id: &str, input: LinkProject) -> AppResult<Vec<ProjectLink>> {
    let peer = require_peer(&app.db, host_id).await?;
    let remote = remote_projects(&app.peers, &peer)
        .await?
        .into_iter()
        .find(|project| project.id == input.remote_project_id)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("That project no longer exists on {}.", peer.name),
            )
        })?;
    let local = projects::projects(&app.db)
        .await?
        .into_iter()
        .find(|project| project.id == input.project_id)
        .ok_or_else(|| AppError::http(StatusCode::NOT_FOUND, "That project does not exist."))?;
    let (_, generation) = app
        .peers
        .request_on(
            host_id,
            "projects.link",
            Some(json!({
                "project_id": remote.id,
                "remote_project_id": local.id,
                "remote_project_name": local.name,
            })),
            MANAGE_TIMEOUT,
        )
        .await
        .map_err(|error| error.for_owner(&peer.name))?;
    {
        // An unpair or re-pair since the other host answered retired the
        // generation; recording the link now would outlive the pairing.
        let _fence = app
            .peers
            .commit(host_id, generation)
            .await
            .ok_or_else(|| PeerError::Closed.for_owner(&peer.name))?;
        projects::link(&app.db, host_id, &local.id, &remote.id, &remote.name).await?;
    }
    workbench_changed(app).await;
    projects::links(&app.db, Some(host_id)).await
}

/// Unlinks here, and on the other host when it's connected.
pub async fn unlink(app: &App, host_id: &str, project_id: &str) -> AppResult<Vec<ProjectLink>> {
    let links = projects::links(&app.db, Some(host_id)).await?;
    let Some(link) = links.iter().find(|link| link.project_id == project_id) else {
        return Ok(links);
    };
    if app.peers.connected(host_id) {
        let _ = app
            .peers
            .request(
                host_id,
                "projects.unlink",
                Some(json!({
                    "project_id": link.remote_project_id,
                    "remote_project_id": link.project_id,
                })),
                MANAGE_TIMEOUT,
            )
            .await;
    }
    // Only the link that was read: a replacement made while the other host
    // answered is left alone.
    let removed = {
        let _fence = app.peers.fence().await;
        projects::unlink_from(&app.db, host_id, project_id, &link.remote_project_id).await?
    };
    if removed {
        workbench_changed(app).await;
    }
    projects::links(&app.db, Some(host_id)).await
}

/// The fence, while the generation `caller` arrived on is current.
async fn committing<'a>(
    peers: &'a Peers,
    caller: &PeerCaller,
) -> AppResult<tokio::sync::MutexGuard<'a, ()>> {
    peers
        .commit(&caller.host_id, caller.generation)
        .await
        .ok_or_else(|| {
            AppError::http(
                StatusCode::SERVICE_UNAVAILABLE,
                "The link closed; try again.",
            )
        })
}

async fn require_peer(db: &crate::database::Database, host_id: &str) -> AppResult<hosts::Peer> {
    hosts::peer(db, host_id).await?.ok_or_else(not_paired)
}

async fn remote_projects(peers: &Peers, peer: &hosts::Peer) -> AppResult<Vec<LinkableProject>> {
    let listed = peers
        .request(&peer.host_id, "projects.list", None, MANAGE_TIMEOUT)
        .await
        .map_err(|error| error.for_owner(&peer.name))?;
    let projects: Vec<LinkableProject> = serde_json::from_value(listed).map_err(|_| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            format!("The request failed on {}.", peer.name),
        )
    })?;
    let valid = projects.len() <= 1000
        && projects.iter().all(|project| {
            (1..=200).contains(&project.id.len())
                && (1..=200).contains(&project.name.encode_utf16().count())
                && project.path.encode_utf16().count() <= 4096
                && project
                    .git_remote
                    .as_ref()
                    .is_none_or(|remote| remote.encode_utf16().count() <= 1000)
        });
    if !valid {
        return Err(AppError::http(
            StatusCode::BAD_GATEWAY,
            format!("The request failed on {}.", peer.name),
        ));
    }
    Ok(projects)
}

async fn workbench_changed(app: &App) {
    use patterm_protocol::changes::ChangeTopic;
    crate::events::dispatch(
        app,
        crate::events::DataChanged {
            topics: vec![ChangeTopic::Settings, ChangeTopic::Workbench],
        },
    )
    .await;
}

/// An ID a peer names: 1–200 characters.
fn peer_id(value: &Value, field: &str) -> AppResult<String> {
    value[field]
        .as_str()
        .filter(|id| (1..=200).contains(&id.encode_utf16().count()))
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("Invalid {field}.")))
}

fn only_fields(value: &Value, fields: &[&str]) -> AppResult<()> {
    match value.as_object() {
        Some(object) if object.keys().all(|key| fields.contains(&key.as_str())) => Ok(()),
        _ => Err(invalid("Invalid request.")),
    }
}

/// `projects.link`: the peer links one of this host's projects to its own.
pub async fn serve_link(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    only_fields(
        &params,
        &["project_id", "remote_project_id", "remote_project_name"],
    )?;
    let project_id = peer_id(&params, "project_id")?;
    let remote_id = peer_id(&params, "remote_project_id")?;
    let remote_name = peer_id(&params, "remote_project_name")?;
    let link = {
        let _fence = committing(&app.peers, caller).await?;
        projects::link(
            &app.db,
            &caller.host_id,
            &project_id,
            &remote_id,
            &remote_name,
        )
        .await?
    };
    workbench_changed(app).await;
    Ok(json!({ "project_name": link.project_name }))
}

/// `projects.unlink`.
pub async fn serve_unlink(app: &App, caller: &PeerCaller, params: Value) -> AppResult<Value> {
    only_fields(&params, &["project_id", "remote_project_id"])?;
    let project_id = peer_id(&params, "project_id")?;
    let remote_id = peer_id(&params, "remote_project_id")?;
    let _fence = committing(&app.peers, caller).await?;
    // Only the link to that remote project: one statement decides and
    // deletes.
    let removed = projects::unlink_from(&app.db, &caller.host_id, &project_id, &remote_id).await?;
    drop(_fence);
    if removed {
        workbench_changed(app).await;
    }
    Ok(json!({ "ok": true }))
}

/// `peer.renamed` and `peer.unpaired`: a peer renamed or unpaired itself.
pub async fn event(
    app: &App,
    host_id: &str,
    generation: u64,
    event: &str,
    payload: Option<Value>,
) -> AppResult<()> {
    match event {
        "peer.unpaired" => forget(app, host_id, "Unpaired", Some(generation)).await,
        "peer.renamed" => {
            let Some(name) = payload
                .as_ref()
                .and_then(|payload| payload["name"].as_str())
            else {
                return Ok(());
            };
            let renamed = {
                let Some(_fence) = app.peers.commit(host_id, generation).await else {
                    return Ok(());
                };
                let renamed = hosts::update_peer_name(&app.db, host_id, name).await?;
                if renamed {
                    crate::relay::renamed(
                        &app.peers,
                        host_id,
                        generation,
                        hosts::normalise_host_name(name)?,
                    );
                }
                renamed
            };
            if renamed {
                workbench_changed(app).await;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
