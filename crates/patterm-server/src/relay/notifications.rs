//! Paired hosts' notifications, as this host's browsers see them.
//!
//! A browser reads and changes notifications here; rows from a connected,
//! visible paired host are merged in and their IDs qualified with its name.
//! Reads and resolves go to the host that owns each record, and a paired
//! host's changes reach this host's browsers as `notifications-changed`.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use patterm_protocol::notifications::{
    NotificationChange, NotificationListQuery, NotificationPage, NotificationRead,
    NotificationRecord, NotificationResolve, NotificationState, NotificationUnread,
    NotificationsUpdated,
};
use serde_json::{Map, Value, json};

use super::ids::View;
use super::{Names, READ_TIMEOUT, RELAY_TIMEOUT, names, serve, view};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::pairing::Peers;

/// The largest page one host is asked for while pages are combined.
const PAGE: u32 = 200;
/// TypeScript's default and bound for `limit`.
const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;

struct Target {
    /// `None` is this host; a peer's view and host ID otherwise.
    peer: Option<(View, String)>,
    query: NotificationListQuery,
}

/// This host's unread rows and every visible connected host's.
pub async fn unread(app: &App) -> AppResult<Vec<NotificationUnread>> {
    let peers = &app.peers;
    let mut rows = crate::notifications::unread(&app.db).await?;
    let names = names(app).await?;
    let visible = visible(peers, &names);
    let states = futures_util::future::join_all(
        visible
            .iter()
            .map(|(_, host_id)| peers.request(host_id, "notifications.state", None, READ_TIMEOUT)),
    )
    .await;
    for ((name, host_id), value) in visible.into_iter().zip(states) {
        let Ok(value) = value else {
            continue;
        };
        let Ok(state) = serde_json::from_value::<NotificationState>(value) else {
            continue;
        };
        let view = view(&app.db, name, host_id, &names.me).await?;
        rows.extend(
            state
                .unread
                .into_iter()
                .map(|row| qualify_unread(&view, row)),
        );
    }
    Ok(rows)
}

/// This host's page and visible connected hosts' pages, newest first.
pub async fn list(
    app: &App,
    query: &NotificationListQuery,
) -> AppResult<NotificationPage> {
    let peers = &app.peers;
    let names = names(app).await?;
    let visible = visible(peers, &names);
    let (include_local, targets) = targets(app, &names, &visible, query).await?;
    if targets.is_empty() {
        return if include_local {
            crate::notifications::list(&app.db, query).await
        } else {
            Ok(NotificationPage {
                items: Vec::new(),
                total: 0,
                next_cursor: None,
            })
        };
    }
    let cursor = query.cursor.as_deref().and_then(decode_cursor);
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let offset = query.offset.unwrap_or(0);
    let needed = if cursor.is_some() {
        limit.saturating_add(1)
    } else {
        offset.saturating_add(limit).saturating_add(1)
    };

    let mut pages = Vec::new();
    if include_local {
        pages.push(
            pages_for(
                app,
                &Target {
                    peer: None,
                    query: query.clone(),
                },
                cursor.map(|(updated_at, id)| format!("{updated_at}|{id}")),
                needed,
            )
            .await?,
        );
    }
    for target in &targets {
        let cursor = cursor.map(|(updated_at, id)| {
            peer_cursor(
                &names,
                target.peer.as_ref().map(|(view, _)| view),
                updated_at,
                id,
            )
        });
        pages.push(pages_for(app, target, cursor, needed).await?);
    }

    let mut combined = Vec::new();
    let mut total = 0i64;
    let mut any_host_has_more = false;
    for page in pages.into_iter().flatten() {
        total += page.total;
        if page.next_cursor.is_some() {
            any_host_has_more = true;
        }
        for item in page.items {
            if let Some((updated_at, id)) = cursor
                && !(item.updated_at.as_str() < updated_at
                    || (item.updated_at.as_str() == updated_at && item.id.as_str() < id))
            {
                continue;
            }
            combined.push(item);
        }
    }
    combined.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    let start = if cursor.is_some() { 0 } else { offset as usize };
    let combined_len = combined.len();
    let items: Vec<NotificationRecord> = combined
        .into_iter()
        .skip(start)
        .take(limit as usize)
        .collect();
    let has_more = combined_len > start + limit as usize
        || (items.len() == limit as usize && any_host_has_more);
    let next_cursor = has_more
        .then(|| items.last())
        .flatten()
        .map(|last| format!("{}|{}", last.updated_at, last.id));
    Ok(NotificationPage {
        items,
        total,
        next_cursor,
    })
}

/// A read on the host that owns each record.
pub async fn read(app: &App, input: &NotificationRead) -> AppResult<u64> {
    let peers = &app.peers;
    let names = names(app).await?;
    if input.all.unwrap_or(false) {
        let mut updated = crate::notifications::mark_read(app, read_selection(input, &[])).await?;
        for (_, host_id) in visible(peers, &names) {
            updated += peer_read(peers, host_id, json!({ "all": true })).await;
        }
        return Ok(updated);
    }
    if let Some(id) = input.process_id.as_deref() {
        if let Some((_, host_id, raw)) = split(&names, id) {
            return Ok(peer_read(peers, host_id, json!({ "process_id": raw })).await);
        }
        return crate::notifications::mark_read(
            app,
            read_selection(input, input.ids.as_deref().unwrap_or_default()),
        )
        .await;
    }
    if let Some(id) = input.session_id.as_deref()
        && let Some((_, host_id, raw)) = split(&names, id)
    {
        return Ok(peer_read(peers, host_id, json!({ "session_id": raw })).await);
    }
    let Some(ids) = input.ids.as_deref() else {
        return crate::notifications::mark_read(app, read_selection(input, &[])).await;
    };
    let (local, by_host) = group(&names, ids);
    let mut updated = if local.is_empty() {
        0
    } else {
        crate::notifications::mark_read(app, read_selection(input, &local)).await?
    };
    for (host_id, ids) in by_host {
        updated += peer_read(peers, host_id, json!({ "ids": ids })).await;
    }
    Ok(updated)
}

/// A resolve on the host that owns each record.
pub async fn resolve(app: &App, input: &NotificationResolve) -> AppResult<u64> {
    let peers = &app.peers;
    let names = names(app).await?;
    if let Some(id) = input.process_id.as_deref() {
        if let Some((_, host_id, raw)) = split(&names, id) {
            return Ok(peer_resolve(peers, host_id, json!({ "process_id": raw })).await);
        }
        return crate::notifications::resolve(
            app,
            resolve_selection(input, input.ids.as_deref().unwrap_or_default()),
        )
        .await;
    }
    let Some(ids) = input.ids.as_deref() else {
        return crate::notifications::resolve(app, resolve_selection(input, &[])).await;
    };
    let (local, by_host) = group(&names, ids);
    let mut updated = if local.is_empty() {
        0
    } else {
        crate::notifications::resolve(app, resolve_selection(input, &local)).await?
    };
    for (host_id, ids) in by_host {
        updated += peer_resolve(peers, host_id, json!({ "ids": ids })).await;
    }
    Ok(updated)
}

fn read_selection<'a>(
    read: &'a NotificationRead,
    ids: &'a [String],
) -> crate::notifications::Selection<'a> {
    crate::notifications::Selection {
        ids,
        process_id: read.process_id.as_deref(),
        session_id: read.session_id.as_deref(),
        all: read.all.unwrap_or(false),
        ..crate::notifications::Selection::default()
    }
}

fn resolve_selection<'a>(
    resolve: &'a NotificationResolve,
    ids: &'a [String],
) -> crate::notifications::Selection<'a> {
    crate::notifications::Selection {
        ids,
        process_id: resolve.process_id.as_deref(),
        ..crate::notifications::Selection::default()
    }
}

/// A visible peer's records; a failure is skipped as TypeScript did, so one
/// unreachable host does not fail the whole view.
async fn peer_read(peers: &Peers, host_id: &str, params: Value) -> u64 {
    match peers
        .request(host_id, "notifications.read", Some(params), RELAY_TIMEOUT)
        .await
    {
        Ok(value) => serde_json::from_value::<NotificationsUpdated>(value)
            .map(|updated| updated.updated)
            .unwrap_or_default(),
        Err(error) => {
            tracing::debug!(
                host = host_id,
                ?error,
                "a paired host did not take a notification read"
            );
            0
        }
    }
}

async fn peer_resolve(peers: &Peers, host_id: &str, params: Value) -> u64 {
    match peers
        .request(
            host_id,
            "notifications.resolve",
            Some(params),
            RELAY_TIMEOUT,
        )
        .await
    {
        Ok(value) => serde_json::from_value::<NotificationsUpdated>(value)
            .map(|updated| updated.updated)
            .unwrap_or_default(),
        Err(error) => {
            tracing::debug!(
                host = host_id,
                ?error,
                "a paired host did not take a notification resolve"
            );
            0
        }
    }
}

/// A paired host's notification changed here: its IDs are qualified and
/// this host's browsers hear the same change.
pub async fn changed(
    app: &App,
    host_id: &str,
    generation: u64,
    payload: Option<Value>,
) -> AppResult<()> {
    let peers = &app.peers;
    if peers.generation(host_id) != Some(generation) {
        return Ok(());
    }
    let Some(payload) = payload else {
        return Ok(());
    };
    let Ok(change) = serde_json::from_value::<NotificationChange>(payload) else {
        return Ok(());
    };
    let names = names(app).await?;
    let Some((name, _, show)) = names
        .peers
        .iter()
        .find(|(_, candidate, _)| candidate == host_id)
    else {
        return Ok(());
    };
    if !show {
        return Ok(());
    }
    let view = view(&app.db, name, host_id, &names.me).await?;
    let change = match change {
        NotificationChange::Raised { notification } => NotificationChange::Raised {
            notification: qualify_record(&view, notification),
        },
        NotificationChange::Updated { notification } => NotificationChange::Updated {
            notification: qualify_record(&view, notification),
        },
        NotificationChange::Read { ids } => NotificationChange::Read {
            ids: ids.into_iter().map(|id| view.qualify_id(&id)).collect(),
        },
        NotificationChange::Resolved { ids } => NotificationChange::Resolved {
            ids: ids.into_iter().map(|id| view.qualify_id(&id)).collect(),
        },
        NotificationChange::Counts => NotificationChange::Counts,
        NotificationChange::Reset => NotificationChange::Reset,
    };
    if let Some(sockets) = peers.relay().sockets() {
        sockets.broadcast(
            &patterm_protocol::socket::ServerEvent::NotificationsChanged(Box::new(change)),
        );
    }
    Ok(())
}

/// This host's notification records changed: connected hosts hear it.
pub async fn forward(app: &App, event: &crate::notifications::NotificationsChanged) {
    let Ok(payload) = serde_json::to_value(&event.change) else {
        return;
    };
    for host_id in app.peers.connected_hosts() {
        app.peers
            .emit(&host_id, "notifications.changed", Some(payload.clone()));
    }
}

/// Paired visibility or a link changed: open lists read again. A local-only
/// notice, never sent to another host.
pub fn reset(peers: &Peers) {
    if let Some(sockets) = peers.relay().sockets() {
        sockets.broadcast(
            &patterm_protocol::socket::ServerEvent::NotificationsChanged(Box::new(
                NotificationChange::Reset,
            )),
        );
    }
}

async fn targets(
    app: &App,
    names: &Names,
    visible: &[(&str, &str)],
    query: &NotificationListQuery,
) -> AppResult<(bool, Vec<Target>)> {
    let mut include_local = true;
    let mut targets = Vec::new();
    if let Some(id) = query.process_id.as_deref() {
        if let Some((name, host_id, raw)) = split(names, id) {
            include_local = false;
            if visible.iter().any(|(_, host)| *host == host_id) {
                let view = view(&app.db, name, host_id, &names.me).await?;
                let mut query = query.clone();
                query.process_id = Some(raw.to_owned());
                query.project_id = query
                    .project_id
                    .map(|project| unqualify_project(names, &view, &project))
                    .transpose()?
                    .flatten();
                targets.push(Target {
                    peer: Some((view, host_id.to_owned())),
                    query,
                });
            }
        }
        return Ok((include_local, targets));
    }
    if let Some(id) = query.project_id.as_deref() {
        if let Some((name, host_id, raw)) = split(names, id) {
            include_local = false;
            if visible.iter().any(|(_, host)| *host == host_id) {
                let view = view(&app.db, name, host_id, &names.me).await?;
                let mut query = query.clone();
                query.project_id = Some(raw.to_owned());
                targets.push(Target {
                    peer: Some((view, host_id.to_owned())),
                    query,
                });
            }
        } else {
            for (name, host_id) in visible {
                let view = view(&app.db, name, host_id, &names.me).await?;
                if let Some(remote) = view
                    .links
                    .iter()
                    .find(|(local, _)| local == id)
                    .map(|(_, remote)| remote.clone())
                {
                    let mut query = query.clone();
                    query.project_id = Some(remote);
                    targets.push(Target {
                        peer: Some((view, (*host_id).to_owned())),
                        query,
                    });
                }
            }
        }
        return Ok((include_local, targets));
    }
    for (name, host_id) in visible {
        let view = view(&app.db, name, host_id, &names.me).await?;
        targets.push(Target {
            peer: Some((view, (*host_id).to_owned())),
            query: query.clone(),
        });
    }
    Ok((include_local, targets))
}

/// Pages one host until `needed` rows or its end, in the shape TypeScript
/// used so multi-host offsets stay lossless.
async fn pages_for(
    app: &App,
    target: &Target,
    initial: Option<String>,
    needed: u32,
) -> AppResult<Option<NotificationPage>> {
    let mut items = Vec::new();
    let mut total = 0i64;
    let mut next_cursor = None;
    let mut page_cursor = initial;
    let mut got_page = false;
    while (items.len() as u32) < needed {
        let limit = needed.saturating_sub(items.len() as u32).min(PAGE);
        let Some(page) = page(app, target, page_cursor.clone(), limit).await? else {
            return Ok(got_page.then_some(NotificationPage {
                items,
                total,
                next_cursor,
            }));
        };
        if !got_page {
            total = page.total;
            got_page = true;
        }
        let had_items = !page.items.is_empty();
        items.extend(page.items);
        next_cursor = page.next_cursor;
        if !had_items || next_cursor.is_none() {
            break;
        }
        page_cursor = next_cursor.clone();
    }
    Ok(Some(NotificationPage {
        items,
        total,
        next_cursor,
    }))
}

async fn page(
    app: &App,
    target: &Target,
    cursor: Option<String>,
    limit: u32,
) -> AppResult<Option<NotificationPage>> {
    let mut query = target.query.clone();
    query.limit = Some(limit);
    query.offset = Some(0);
    query.cursor = cursor;
    let Some((view, host_id)) = &target.peer else {
        return Ok(Some(crate::notifications::list(&app.db, &query).await?));
    };
    let value = match app
        .peers
        .request(
            host_id,
            "notifications.list",
            Some(serde_json::to_value(&query)?),
            READ_TIMEOUT,
        )
        .await
    {
        Ok(value) => value,
        Err(error) => {
            tracing::debug!(
                host = host_id,
                ?error,
                "a paired host did not reply with its notifications"
            );
            return Ok(None);
        }
    };
    let Ok(page) = serde_json::from_value::<NotificationPage>(value) else {
        return Ok(None);
    };
    Ok(Some(NotificationPage {
        items: page
            .items
            .into_iter()
            .map(|item| qualify_record(view, item))
            .collect(),
        total: page.total,
        next_cursor: page.next_cursor,
    }))
}

fn visible<'n>(peers: &Peers, names: &'n Names) -> Vec<(&'n str, &'n str)> {
    names
        .peers
        .iter()
        .filter(|(_, host_id, show)| *show && peers.generation(host_id).is_some())
        .map(|(name, host_id, _)| (name.as_str(), host_id.as_str()))
        .collect()
}

fn split<'n, 'v>(names: &'n Names, value: &'v str) -> Option<(&'n str, &'n str, &'v str)> {
    let (prefix, rest) = value.split_once(':')?;
    let (name, host_id) = names
        .peers
        .iter()
        .find(|(name, _, _)| name == prefix)
        .map(|(name, host_id, _)| (name.as_str(), host_id.as_str()))?;
    Some((name, host_id, rest))
}

/// A project named alongside a paired host's process can't be on a second
/// host; a linked one becomes that host's project.
fn unqualify_project(names: &Names, view: &View, project: &str) -> AppResult<Option<String>> {
    if let Some((_, other, _)) = split(names, project)
        && other != view_host(names, view)
    {
        return Err(AppError::http(
            StatusCode::BAD_REQUEST,
            "A request cannot name records on two hosts.",
        ));
    }
    Ok(Some(view.unqualify_project(project)))
}

fn view_host<'n>(names: &'n Names, view: &View) -> &'n str {
    names
        .peers
        .iter()
        .find(|(name, _, _)| *name == view.peer)
        .map_or("", |(_, host_id, _)| host_id.as_str())
}

fn group<'n>(names: &'n Names, ids: &[String]) -> (Vec<String>, BTreeMap<&'n str, Vec<String>>) {
    let mut local = Vec::new();
    let mut grouped: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for id in ids {
        match split(names, id) {
            Some((_, host_id, raw)) => grouped.entry(host_id).or_default().push(raw.to_owned()),
            None => local.push(id.clone()),
        }
    }
    (local, grouped)
}

fn peer_cursor(names: &Names, view: Option<&View>, updated_at: &str, id: &str) -> String {
    let Some((_, host_id, raw)) = split(names, id) else {
        return format!("{updated_at}|");
    };
    if view.is_some_and(|view| view_host(names, view) == host_id) {
        return format!("{updated_at}|{raw}");
    }
    // Qualified peer IDs sort after `<name>:`; skip same-timestamp rows below
    // that bound without crowding older timestamps out.
    if format!("{}:", view.map_or("", |view| view.peer.as_str())).as_str() < id {
        format!("{updated_at}|~")
    } else {
        format!("{updated_at}|")
    }
}

fn decode_cursor(cursor: &str) -> Option<(&str, &str)> {
    let (updated_at, id) = cursor.split_once('|')?;
    (!updated_at.is_empty()).then_some((updated_at, id))
}

fn qualify_unread(view: &View, mut row: NotificationUnread) -> NotificationUnread {
    row.process_id = row.process_id.map(|id| view.qualify_id(&id));
    row.project_id = row.project_id.map(|id| view.qualify_project(&id));
    row
}

fn qualify_record(view: &View, record: NotificationRecord) -> NotificationRecord {
    let process_id = record.process_id.map(|id| view.qualify_id(&id));
    let project_id = record.project_id.map(|id| view.qualify_project(&id));
    let session_id = record.session_id.map(|id| view.qualify_id(&id));
    let routed_to_process_id = record.routed_to_process_id.map(|id| view.qualify_id(&id));
    let url = qualify_url(
        &record.url,
        &view.peer,
        project_id.as_deref(),
        session_id.as_deref(),
        process_id.as_deref(),
    );
    NotificationRecord {
        id: view.qualify_id(&record.id),
        project_id,
        process_id,
        session_id,
        routed_to_process_id,
        url,
        host: Some(view.peer.clone()),
        ..record
    }
}

fn qualify_url(
    url: &str,
    peer: &str,
    project_id: Option<&str>,
    session_id: Option<&str>,
    process_id: Option<&str>,
) -> String {
    let Ok(parsed) = url::Url::parse(&format!("http://patterm.local{url}")) else {
        return url.to_owned();
    };
    let path = parsed.path();
    if path == "/routines" {
        let mut query = Map::new();
        query.insert("host".to_owned(), Value::String(peer.to_owned()));
        if let Some((_, report)) = parsed.query_pairs().find(|(key, _)| key == "report") {
            query.insert("report".to_owned(), Value::String(report.into_owned()));
        }
        let run = parsed
            .query_pairs()
            .find(|(key, _)| key == "run")
            .map(|(_, run)| {
                if run.contains(':') {
                    run.into_owned()
                } else {
                    format!("{peer}:{run}")
                }
            });
        if let Some(run) = run {
            query.insert("run".to_owned(), Value::String(run));
        }
        return format!("/routines?{}", encode(&query));
    }
    if let Some(bot) = path.strip_prefix("/bots/") {
        return format!("/bots/{}", encode_segment(&prefix(bot, peer)));
    }
    if let Some(rest) = path.strip_prefix("/projects/") {
        let mut segments = rest.split('/');
        let raw_project = segments.next().unwrap_or_default();
        let project = project_id
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{peer}:{raw_project}"));
        match (segments.next(), segments.next(), segments.next()) {
            (Some("agents"), Some(raw_session), None) => {
                let session = session_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{peer}:{raw_session}"));
                return format!(
                    "/projects/{}/agents/{}",
                    encode_segment(&project),
                    encode_segment(&session)
                );
            }
            (Some("processes"), Some(raw_process), None) => {
                let process = process_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{peer}:{raw_process}"));
                return format!(
                    "/projects/{}/processes/{}",
                    encode_segment(&project),
                    encode_segment(&process)
                );
            }
            (None, None, None) => return format!("/projects/{}", encode_segment(&project)),
            _ => {}
        }
    }
    url.to_owned()
}

fn prefix(value: &str, peer: &str) -> String {
    if value.contains(':') {
        value.to_owned()
    } else {
        format!("{peer}:{value}")
    }
}

fn encode_segment(value: &str) -> String {
    super::allowlist::encode_segment(&serve::percent_decode(value))
}

fn encode(query: &Map<String, Value>) -> String {
    let mut encoded = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in query {
        if let Value::String(value) = value {
            encoded.append_pair(key, value);
        }
    }
    encoded.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::notifications::{
        NotificationAudience, NotificationDelivery, NotificationKind, NotificationSource,
        NotificationUrgency,
    };

    fn view() -> View {
        View {
            peer: "workstation".to_owned(),
            me: "laptop".to_owned(),
            links: vec![("project_local".to_owned(), "project_remote".to_owned())],
        }
    }

    fn record(url: &str) -> NotificationRecord {
        NotificationRecord {
            id: "notification_1".to_owned(),
            project_id: Some("project_remote".to_owned()),
            process_id: Some("process_7".to_owned()),
            session_id: Some("session_2".to_owned()),
            source: NotificationSource::Integrated,
            kind: NotificationKind::Attention,
            urgency: NotificationUrgency::Normal,
            delivery: NotificationDelivery::InApp,
            held: false,
            audience: NotificationAudience::User,
            routed_to_process_id: None,
            title: "title".to_owned(),
            body: "body".to_owned(),
            occurrences: 1,
            created_at: "2026-01-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
            read_at: None,
            resolved_at: None,
            url: url.to_owned(),
            project_name: None,
            process_name: None,
            host: None,
        }
    }

    #[test]
    fn a_relayed_record_is_qualified_and_keeps_its_host() {
        let record = qualify_record(&view(), record("/projects/project_remote/agents/session_2"));
        assert_eq!(record.id, "workstation:notification_1");
        assert_eq!(record.project_id.as_deref(), Some("project_local"));
        assert_eq!(record.process_id.as_deref(), Some("workstation:process_7"));
        assert_eq!(record.host.as_deref(), Some("workstation"));
        assert_eq!(
            record.url,
            "/projects/project_local/agents/workstation%3Asession_2"
        );
    }

    #[test]
    fn routine_and_bot_links_name_the_paired_host() {
        assert_eq!(
            qualify_url("/routines?report=run_1", "workstation", None, None, None),
            "/routines?host=workstation&report=run_1"
        );
        assert_eq!(
            qualify_url(
                "/routines?report=run_1",
                "workstation",
                None,
                None,
                Some("workstation:process_7")
            ),
            "/routines?host=workstation&report=run_1"
        );
        assert_eq!(
            qualify_url("/bots/assistant", "workstation", None, None, None),
            "/bots/workstation%3Aassistant"
        );
    }

    #[test]
    fn a_cursor_is_mapped_for_each_host() {
        let names = Names {
            me: "laptop".to_owned(),
            peers: vec![("workstation".to_owned(), "host_b".to_owned(), true)],
        };
        assert_eq!(
            peer_cursor(
                &names,
                Some(&view()),
                "2026-01-01T00:00:00.000Z",
                "workstation:notification_2"
            ),
            "2026-01-01T00:00:00.000Z|notification_2"
        );
        assert_eq!(
            peer_cursor(&names, None, "2026-01-01T00:00:00.000Z", "notification_2"),
            "2026-01-01T00:00:00.000Z|"
        );
    }
}
