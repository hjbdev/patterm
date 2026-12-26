//! Paired hosts' records in this host's workbench.
//!
//! Each connected host's own workbench is read with `workbench.read {bots,
//! since}`, which answers `current`, the patches since the version this host
//! holds, or a versioned full snapshot. A new peer, an unknown epoch, a gap
//! or a failed apply reads the full snapshot. `workbench.changed` asks for
//! another read. The records are qualified with the host's name and merged
//! into this host's workbench, whose own diff then reaches the browsers: a
//! linked project gains the other host's processes, and another project
//! shows on its own.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::socket::ServerEvent;
use patterm_protocol::workbench::{ProjectWorkbench, RemoteProject, WorkbenchSnapshot};
use serde_json::{Value, json};

use super::REPEAT_AFTER;
use super::{READ_TIMEOUT, ids::View, names, view};
use crate::app::App;
use crate::error::AppResult;
use crate::events::{self, DataChanged};
use crate::pairing::{PeerError, Peers};

/// How long a dropped host's records stay. Redials come after about 1, 3 and
/// 8 seconds.
const DROPPED_GRACE: Duration = Duration::from_secs(15);

/// Paired hosts' workbenches and bots, by host ID.
#[derive(Default)]
pub struct Remotes {
    hosts: HashMap<String, Remote>,
    bots: HashMap<String, Vec<Value>>,
    fetching: HashSet<String>,
    refetch: HashSet<String>,
    /// The link generation each host last lost.
    dropped: HashMap<String, u64>,
}

struct Remote {
    epoch: String,
    version: u64,
    /// The host's projects as it sent them, unqualified, kept for
    /// incremental patches.
    raw_projects: Vec<Value>,
    projects: Arc<Vec<ProjectWorkbench>>,
}

enum Applied {
    Changed,
    Unchanged,
    Resync,
}

/// Reads the host's workbench and bots again, after a connect or its
/// `workbench.changed`. Reads for one host don't overlap; a request that
/// arrives during one reads again once it ends. One the host was too busy to
/// answer is made again, as nothing else would ask until its next change.
pub async fn refresh(app: &App, host_id: &str) {
    let peers = &app.peers;
    {
        let state = peers.relay();
        let mut inner = state.lock();
        let remotes = &mut inner.workbenches;
        if !remotes.fetching.insert(host_id.to_owned()) {
            remotes.refetch.insert(host_id.to_owned());
            return;
        }
    }
    loop {
        let mut changed = false;
        let mut repeat = false;
        match read(app, host_id, &mut changed).await {
            Ok(()) => {}
            Err(error) => {
                repeat = super::worth_repeating(&error);
                // Never log a remote error body or any workspace contents.
                let cause = match error {
                    PeerError::Timeout => "timeout",
                    PeerError::Busy => "busy",
                    PeerError::Closed => "closed",
                    PeerError::NotConnected => "offline",
                    PeerError::Remote { .. } => "refused",
                };
                tracing::warn!(host = host_id, cause, "paired workbench refresh failed");
            }
        }
        if changed {
            crate::workbench::Workbench::invalidate(app).await;
        }
        if repeat {
            tokio::time::sleep(REPEAT_AFTER).await;
        }
        let state = peers.relay();
        let mut inner = state.lock();
        let remotes = &mut inner.workbenches;
        let asked = remotes.refetch.remove(host_id);
        if !(asked || repeat) || !peers.connected(host_id) {
            remotes.fetching.remove(host_id);
            break;
        }
    }
}

/// One read, on the host's link generation now. What it brings applies
/// only while that generation is current, so a late reply can't put back
/// records its link's close removed. Sets `changed` if it brought anything new,
/// even when part of it failed.
async fn read(app: &App, host_id: &str, changed: &mut bool) -> Result<(), PeerError> {
    let peers = &app.peers;
    let Some(generation) = peers.generation(host_id) else {
        return Ok(());
    };
    let since = {
        let state = peers.relay();
        let inner = state.lock();
        inner.workbenches.hosts.get(host_id).map_or(
            Value::Null,
            |remote| json!({ "epoch": remote.epoch, "version": remote.version }),
        )
    };
    let (workbench, bots) = tokio::join!(
        peers.request_via(
            host_id,
            generation,
            "workbench.read",
            Some(json!({ "bots": true, "since": since })),
            READ_TIMEOUT
        ),
        peers.request_via(host_id, generation, "bots.read", None, READ_TIMEOUT),
    );
    let workbench = workbench?;
    *changed = match apply(peers, host_id, generation, &workbench) {
        Applied::Resync => {
            // Keep the last complete projection while asking for a fresh base.
            // Another local invalidation can merge it during the round trip. A
            // lasting disconnect still calls forget, and apply fences late replies.
            let full = peers
                .request_via(
                    host_id,
                    generation,
                    "workbench.read",
                    Some(json!({ "bots": true, "since": null })),
                    READ_TIMEOUT,
                )
                .await?;
            matches!(apply(peers, host_id, generation, &full), Applied::Changed)
        }
        Applied::Changed => true,
        Applied::Unchanged => false,
    };
    let bots = match bots {
        Ok(Value::Array(bots)) => bots,
        // Keep the bots it had until it can answer.
        Err(error) if super::worth_repeating(&error) => return Err(error),
        _ => Vec::new(),
    };
    let bots_changed = {
        let state = peers.relay();
        let mut inner = state.lock();
        if !inner.current(host_id, generation) {
            return Ok(());
        }
        let previous = inner
            .workbenches
            .bots
            .get(host_id)
            .cloned()
            .unwrap_or_default();
        if bots.is_empty() {
            inner.workbenches.bots.remove(host_id);
        } else {
            inner
                .workbenches
                .bots
                .insert(host_id.to_owned(), bots.clone());
        }
        previous != bots
    };
    if bots_changed {
        // Clients here read the bots again (TS `botsChanged`).
        events::dispatch(
            app,
            DataChanged {
                topics: vec![ChangeTopic::Settings],
            },
        )
        .await;
        *changed = true;
    }
    Ok(())
}

fn apply(peers: &Peers, host_id: &str, generation: u64, read: &Value) -> Applied {
    let (Some(epoch), Some(version)) = (read["epoch"].as_str(), read["version"].as_u64()) else {
        return Applied::Unchanged;
    };
    let state = peers.relay();
    let mut inner = state.lock();
    // Under the lock that a closing generation changes before `forget`
    // removes its records, so its late reply can't put them back.
    if !inner.current(host_id, generation) {
        return Applied::Unchanged;
    }
    let hosts = &mut inner.workbenches.hosts;
    if read["current"] == Value::Bool(true) {
        let Some(remote) = hosts.get_mut(host_id) else {
            return Applied::Resync;
        };
        if remote.epoch != epoch {
            return Applied::Resync;
        }
        remote.version = version;
        return Applied::Unchanged;
    }
    if let Some(projects) = read["projects"].as_array() {
        let raw_projects = projects.clone();
        let parsed = parse_projects(host_id, &raw_projects);
        hosts.insert(
            host_id.to_owned(),
            Remote {
                epoch: epoch.to_owned(),
                version,
                raw_projects,
                projects: parsed,
            },
        );
        return Applied::Changed;
    }
    let Some(patches) = read["patches"].as_array() else {
        return Applied::Unchanged;
    };
    let Some(remote) = hosts.get(host_id) else {
        return Applied::Resync;
    };
    if remote.epoch != epoch {
        return Applied::Resync;
    }
    let mut current = remote.version;
    let mut raw_projects = remote.raw_projects.clone();
    for patch in patches {
        if patch["epoch"].as_str() != Some(epoch) || patch["from"].as_u64() != Some(current) {
            return Applied::Resync;
        }
        let Some(next) = apply_projects(raw_projects, &patch["changes"]["projects"]) else {
            return Applied::Resync;
        };
        raw_projects = next;
        let Some(to) = patch["to"].as_u64() else {
            return Applied::Resync;
        };
        current = to;
    }
    if current != version {
        return Applied::Resync;
    }
    let parsed = parse_projects(host_id, &raw_projects);
    hosts.insert(
        host_id.to_owned(),
        Remote {
            epoch: epoch.to_owned(),
            version,
            raw_projects,
            projects: parsed,
        },
    );
    Applied::Changed
}

fn parse_projects(host_id: &str, raw: &[Value]) -> Arc<Vec<ProjectWorkbench>> {
    let parsed = raw
        .iter()
        .filter_map(
            |project| match serde_json::from_value::<ProjectWorkbench>(project.clone()) {
                Ok(mut parsed) => {
                    parsed.project.shares_history =
                        (parsed.project.shares_history == Some(true)).then_some(true);
                    Some(parsed)
                }
                Err(error) => {
                    tracing::debug!(host = host_id, %error, "a paired host's project could not be read");
                    None
                }
            },
        )
        .collect();
    Arc::new(parsed)
}

/// A `projects` patch applied, as the client applies it
/// (`ui/crates/patterm-sync/src/workbench.rs`). `None` when it doesn't read.
fn apply_projects(current: Vec<Value>, patch: &Value) -> Option<Vec<Value>> {
    if patch.is_null() {
        return Some(current);
    }
    let project_id = |project: &Value| project["project"]["id"].as_str().map(str::to_owned);
    let removed: HashSet<&str> = strings(&patch["remove"]).collect();
    let changes: HashMap<&str, &Value> = patch["change"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|change| Some((change["id"].as_str()?, change)))
        .collect();
    let mut projects = Vec::with_capacity(current.len());
    for mut entry in current {
        let id = project_id(&entry)?;
        if removed.contains(id.as_str()) {
            continue;
        }
        if let Some(change) = changes.get(id.as_str()) {
            if !change["project"].is_null() {
                entry["project"] = change["project"].clone();
            }
            for list in ["projectSessions", "processes", "worktrees", "timers"] {
                let items = entry[list].as_array().cloned().unwrap_or_default();
                entry[list] = Value::Array(apply_keyed(items, &change[list])?);
            }
        }
        projects.push(entry);
    }
    for added in patch["add"].as_array().into_iter().flatten() {
        let item = added["item"].clone();
        let at = match added["after"].as_str() {
            None => 0,
            Some(after) => projects
                .iter()
                .position(|project| project_id(project).as_deref() == Some(after))
                .map_or(0, |index| index + 1),
        };
        projects.insert(at, item);
    }
    if let Some(order) = patch["order"].as_array() {
        let mut by_id: HashMap<String, Value> = projects
            .into_iter()
            .filter_map(|project| Some((project_id(&project)?, project)))
            .collect();
        projects = order
            .iter()
            .filter_map(|id| by_id.remove(id.as_str()?))
            .collect();
    }
    Some(projects)
}

fn apply_keyed(items: Vec<Value>, patch: &Value) -> Option<Vec<Value>> {
    if patch.is_null() {
        return Some(items);
    }
    if let Some(replace) = patch["replace"].as_array() {
        return Some(replace.clone());
    }
    let key = |item: &Value| item["id"].as_str().map(str::to_owned);
    let removed: HashSet<&str> = strings(&patch["remove"]).collect();
    let mut next: Vec<Value> = items
        .into_iter()
        .filter(|item| key(item).is_none_or(|id| !removed.contains(id.as_str())))
        .collect();
    for upsert in patch["upsert"].as_array().into_iter().flatten() {
        let item = upsert["item"].clone();
        let id = key(&item)?;
        if let Some(index) = next
            .iter()
            .position(|existing| key(existing).as_deref() == Some(&id))
        {
            next[index] = item;
            continue;
        }
        let at = match upsert["after"].as_str() {
            None => 0,
            Some(after) => next
                .iter()
                .position(|existing| key(existing).as_deref() == Some(after))
                .map_or(0, |index| index + 1),
        };
        next.insert(at, item);
    }
    if let Some(order) = patch["order"].as_array() {
        let mut by_id: HashMap<String, Value> = next
            .into_iter()
            .filter_map(|item| Some((key(&item)?, item)))
            .collect();
        next = order
            .iter()
            .filter_map(|id| by_id.remove(id.as_str()?))
            .collect();
    }
    Some(next)
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// The host's link closed: its records and bots leave.
pub fn forget(peers: &Peers, host_id: &str) {
    let removed = {
        let state = peers.relay();
        let mut inner = state.lock();
        let remotes = &mut inner.workbenches;
        remotes.refetch.remove(host_id);
        remotes.dropped.remove(host_id);
        let bots = remotes.bots.remove(host_id).is_some();
        remotes.hosts.remove(host_id).is_some() || bots
    };
    if removed && let Some(app) = peers.relay().app() {
        tokio::spawn(async move {
            crate::workbench::Workbench::invalidate(&app).await;
        });
    }
}

/// A host's link closed. Its records stay for a while, so a brief drop
/// doesn't take its agents and terminals off the screen. The latest close
/// decides when they go.
pub fn dropped(peers: &Peers, host_id: &str, generation: u64) {
    peers
        .relay()
        .lock()
        .workbenches
        .dropped
        .insert(host_id.to_owned(), generation);
    let (peers, host_id) = (peers.clone(), host_id.to_owned());
    tokio::spawn(async move {
        tokio::time::sleep(DROPPED_GRACE).await;
        expire(&peers, &host_id, generation);
    });
}

/// Forgets a dropped host unless it has returned or dropped again since.
fn expire(peers: &Peers, host_id: &str, generation: u64) {
    let away = {
        let inner = peers.relay().lock();
        !inner.connected.contains_key(host_id)
            && inner.workbenches.dropped.get(host_id) == Some(&generation)
    };
    if away {
        forget(peers, host_id);
    }
}

/// This host's workbench with the paired hosts' records whose agents show
/// here, as each last sent them.
pub async fn merge(app: &App, mut snapshot: WorkbenchSnapshot) -> AppResult<WorkbenchSnapshot> {
    let peers = &app.peers;
    peers.relay().bind_app(app);
    let remotes: Vec<(String, Arc<Vec<ProjectWorkbench>>)> = {
        let state = peers.relay();
        let inner = state.lock();
        inner
            .workbenches
            .hosts
            .iter()
            .map(|(host_id, remote)| (host_id.clone(), Arc::clone(&remote.projects)))
            .collect()
    };
    if remotes.is_empty() {
        return Ok(snapshot);
    }
    let names = names(app).await?;
    for (name, host_id, show_agents) in &names.peers {
        if !show_agents {
            continue;
        }
        let Some((_, projects)) = remotes.iter().find(|(id, _)| id == host_id) else {
            continue;
        };
        let view = view(&app.db, name, host_id, &names.me).await?;
        for project in projects.iter() {
            let remote_id = project.project.project.id.as_str();
            let linked = view
                .links
                .iter()
                .find(|(_, remote)| remote == remote_id)
                .map(|(local, _)| local.clone());
            let qualified = qualify_project(&view, host_id, project.clone());
            let shares_history = qualified.project.shares_history;
            match linked {
                Some(local_id) => {
                    let Some(local) = snapshot
                        .projects
                        .iter_mut()
                        .find(|local| local.project.project.id == local_id)
                    else {
                        continue;
                    };
                    local.project.remotes.push(RemoteProject {
                        host: name.clone(),
                        host_id: Some(host_id.clone()),
                        project_id: qualified.project.project.id.clone(),
                        context_revision: qualified.project.context_revision,
                        shares_history,
                    });
                    local.project_sessions.extend(qualified.project_sessions);
                    local.processes.extend(qualified.processes);
                    local.worktrees.extend(qualified.worktrees);
                    local.timers.extend(qualified.timers);
                }
                None => {
                    // Another host's Personal project goes with the Personal
                    // projects, ahead of repositories.
                    let at = if qualified.project.project.kind
                        == patterm_protocol::projects::ProjectKind::Personal
                    {
                        snapshot
                            .projects
                            .iter()
                            .position(|project| {
                                project.project.project.kind
                                    != patterm_protocol::projects::ProjectKind::Personal
                            })
                            .unwrap_or(snapshot.projects.len())
                    } else {
                        snapshot.projects.len()
                    };
                    snapshot.projects.insert(at, qualified);
                }
            }
        }
    }
    Ok(snapshot)
}

fn qualify_opt(view: &View, id: &mut Option<String>) {
    if let Some(value) = id.as_deref() {
        *id = Some(view.qualify_id(value));
    }
}

/// One of the peer's projects with its IDs as this host shows them.
fn qualify_project(view: &View, host_id: &str, mut project: ProjectWorkbench) -> ProjectWorkbench {
    project.project.project.id = format!("{}:{}", view.peer, project.project.project.id);
    project.project.project.host = Some(view.peer.clone());
    project.project.remotes.clear();
    project.project.shares_history = (project.project.shares_history == Some(true)).then_some(true);
    // Only the authenticated link names the peer, never what it sent.
    project.project.host_id = Some(host_id.to_owned());
    for process in &mut project.processes {
        process.id = view.qualify_id(&process.id);
        qualify_opt(view, &mut process.parent_process_id);
        qualify_opt(view, &mut process.pty_process_id);
        qualify_opt(view, &mut process.worktree_id);
        process.host = Some(view.peer.clone());
    }
    for worktree in &mut project.worktrees {
        worktree.id = view.qualify_id(&worktree.id);
        worktree.host = Some(view.peer.clone());
    }
    for timer in &mut project.timers {
        timer.id = view.qualify_id(&timer.id);
        qualify_opt(view, &mut timer.owner_process_id);
        for id in &mut timer.watched {
            *id = view.qualify_id(id);
        }
    }
    for session in &mut project.project_sessions {
        if super::ids::is_record_id(&session.id) {
            session.id = view.qualify_id(&session.id);
        }
        qualify_opt(view, &mut session.parent_id);
        qualify_opt(view, &mut session.parent_process_id);
        qualify_opt(view, &mut session.process_id);
        qualify_opt(view, &mut session.worktree_id);
        qualify_opt(view, &mut session.bot_id);
        qualify_opt(view, &mut session.owner_bot_id);
        // Native child and tool IDs stay opaque, even when they look like
        // Patterm records; the qualified process owns their output route.
        session.host = Some(view.peer.clone());
    }
    project
}

/// `workbench.read {bots, since}`: this host's own records. `bots` keeps
/// hidden assistant and bot projects when true, and omits them otherwise.
pub async fn serve_read(app: &App, params: Value) -> AppResult<Value> {
    let with_bots = params["bots"].as_bool().unwrap_or(false);
    let since = match (
        params["since"]["epoch"].as_str(),
        params["since"]["version"].as_u64(),
    ) {
        (Some(epoch), Some(version)) => Some((epoch.to_owned(), version)),
        _ => None,
    };
    app.workbench.read_local(app, since, with_bots).await
}

/// This host's own records changed: paired hosts showing them read again.
pub fn announce(peers: &Peers) {
    for host_id in peers.connected_hosts() {
        peers.emit(&host_id, "workbench.changed", None);
    }
}

/// Shared topics, each announced on its own so an older host that only
/// knows `context` still reads it. History changes announce too so clients
/// may cache this host's history reads.
const SHARED_TOPICS: [(&str, ChangeTopic); 3] = [
    ("context", ChangeTopic::Context),
    ("history", ChangeTopic::History),
    ("feed", ChangeTopic::Feed),
];

fn shared_topic(name: &str) -> Option<ChangeTopic> {
    SHARED_TOPICS
        .iter()
        .find_map(|(topic, id)| (*topic == name).then_some(*id))
}

fn announced_topics(event: &DataChanged) -> Vec<&'static str> {
    SHARED_TOPICS
        .iter()
        .filter_map(|(name, topic)| event.topics.contains(topic).then_some(*name))
        .collect()
}

fn incoming_topics(payload: Option<&Value>) -> Vec<ChangeTopic> {
    let Some(topics) = payload
        .and_then(|payload| payload["topics"].as_array())
        .filter(|topics| !topics.is_empty())
    else {
        return Vec::new();
    };
    // A payload naming a topic this host doesn't know is ignored as a whole.
    topics
        .iter()
        .map(|topic| topic.as_str().and_then(shared_topic))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// This host's todos, scratchpads, links or history changed: tell paired
/// hosts, so their views of them refresh.
pub async fn announce_topics(app: &App, event: &DataChanged) {
    for topic in announced_topics(event) {
        for host_id in app.peers.connected_hosts() {
            app.peers
                .emit(&host_id, "data.changed", Some(json!({ "topics": [topic] })));
        }
    }
}

/// A paired host's todos, scratchpads, links or history changed: refresh
/// this host's views without announcing the change back. Unknown topics
/// reject the payload.
pub fn data_changed(peers: &Peers, payload: Option<&Value>) {
    let topics = incoming_topics(payload);
    if topics.is_empty() {
        return;
    }
    if let Some(sockets) = peers.relay().sockets() {
        sockets.broadcast(&ServerEvent::DataChanged { topics });
    }
}

/// A paired host connected: history changes announced while its link was
/// down were missed, so this host's clients refresh history without
/// announcing anything back to peers.
pub fn reconnected(app: &App) {
    app.sockets.broadcast(&ServerEvent::DataChanged {
        topics: vec![ChangeTopic::History],
    });
}

/// Paired hosts' turned-on bots, for the hosts whose agents show here,
/// as `bots.read` gave them. Their IDs are qualified with the host's name.
pub async fn remote_bots(app: &App) -> AppResult<Vec<Value>> {
    let peers = &app.peers;
    let bots: HashMap<String, Vec<Value>> = peers.relay().lock().workbenches.bots.clone();
    let names = names(app).await?;
    let mut listed = Vec::new();
    for (name, host_id, show_agents) in &names.peers {
        let Some(host_bots) = bots.get(host_id) else {
            continue;
        };
        if !show_agents {
            continue;
        }
        let view = view(&app.db, name, host_id, &names.me).await?;
        for bot in host_bots {
            let mut bot = bot.clone();
            if let Some(id) = bot["id"].as_str() {
                bot["id"] = Value::String(format!("{name}:{id}"));
            }
            if let Some(ids) = bot["purview"]["projectIds"].as_array_mut() {
                for id in ids.iter_mut() {
                    if let Some(remote) = id.as_str() {
                        *id = Value::String(view.qualify_project(remote));
                    }
                }
            }
            bot["host"] = Value::String(name.clone());
            // A paired host's instructions stay there, as `bots.read` sent
            // them only so this list could keep the other fields.
            bot["instructions"] = Value::String(String::new());
            listed.push(bot);
        }
    }
    Ok(listed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_dropped_hosts_records_stay_until_its_latest_drop_expires() {
        let peers = Peers::default();
        let connect = |generation: u64| {
            let mut inner = peers.relay().lock();
            let name = ("workstation".to_owned(), generation);
            inner.connected.insert("host_a".to_owned(), name);
            let bots = &mut inner.workbenches.bots;
            bots.insert("host_a".to_owned(), vec![json!({ "id": "bot_1" })]);
        };
        let kept = || peers.relay().lock().workbenches.bots.contains_key("host_a");
        connect(1);
        super::super::disconnected(&peers, "host_a", 1);
        assert!(kept());
        connect(2);
        expire(&peers, "host_a", 1);
        assert!(kept(), "it returned");
        super::super::disconnected(&peers, "host_a", 2);
        expire(&peers, "host_a", 1);
        assert!(kept(), "it has only just dropped again");
        expire(&peers, "host_a", 2);
        assert!(!kept());
        connect(3);
        super::super::disconnected(&peers, "host_a", 3);
        super::super::unpaired(&peers, "host_a");
        assert!(!kept(), "unpairing doesn't wait");
    }

    #[test]
    fn mixed_version_projects_keep_only_true_shares_history() {
        let mut raw = vec![
            json!({
                "project": {
                    "id": "project_new", "name": "New", "path": "/new",
                    "kind": "workspace", "contextRevision": 0
                },
                "projectSessions": [], "processes": [], "worktrees": [], "timers": []
            });
            3
        ];
        raw[0]["project"]["sharesHistory"] = json!(true);
        raw[2]["project"]["sharesHistory"] = json!(false);
        let parsed = parse_projects("host_a", &raw);
        assert_eq!(
            parsed
                .iter()
                .map(|project| project.project.shares_history)
                .collect::<Vec<_>>(),
            vec![Some(true), None, None],
            "a new peer's flag is kept; an older host's projects don't claim it"
        );
        let view = View {
            peer: "workstation".to_owned(),
            me: "laptop".to_owned(),
            links: Vec::new(),
        };
        let qualified = qualify_project(&view, "host_a", parsed[0].clone());
        assert_eq!(qualified.project.shares_history, Some(true));
        assert_eq!(
            qualified.project.project.host.as_deref(),
            Some("workstation")
        );
        assert_eq!(qualified.project.project.id, "workstation:project_new");
    }

    #[test]
    fn shared_history_topics_travel_singly_and_unknown_payloads_are_ignored() {
        let event = DataChanged {
            topics: vec![
                ChangeTopic::Context,
                ChangeTopic::History,
                ChangeTopic::Settings,
            ],
        };
        assert_eq!(
            announced_topics(&event),
            vec!["context", "history"],
            "each shared topic is announced alone so an older host still reads context"
        );
        assert_eq!(
            incoming_topics(Some(&json!({ "topics": ["history"] }))),
            vec![ChangeTopic::History]
        );
        assert_eq!(
            incoming_topics(Some(&json!({ "topics": ["context", "history"] }))),
            vec![ChangeTopic::Context, ChangeTopic::History]
        );
        assert!(
            incoming_topics(Some(&json!({ "topics": ["history", "routines"] }))).is_empty(),
            "a payload naming an unknown topic is ignored as a whole"
        );
        assert!(incoming_topics(Some(&json!({ "topics": [] }))).is_empty());
        assert!(incoming_topics(None).is_empty());
    }
}
