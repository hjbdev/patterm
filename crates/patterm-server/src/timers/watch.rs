use patterm_protocol::timers::TimerKind;
use serde_json::{Value, json};

use super::format::excerpt;
use super::store::iso_ms;
use super::{Message, Saved, Watched, WatchedRow};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;

/// The watched processes' states when a deadline fired.
pub(super) async fn current_states(db: &Database, saved: &Saved) -> AppResult<Vec<Watched>> {
    match saved.timer.kind {
        TimerKind::IdleAny | TimerKind::IdleAll => idle_states(db, &mut saved.clone()).await,
        TimerKind::ReportAny | TimerKind::ReportAll => report_states(db, saved, None).await,
        _ => Ok(Vec::new()),
    }
}

pub(super) async fn idle_states(db: &Database, saved: &mut Saved) -> AppResult<Vec<Watched>> {
    let mut states = Vec::new();
    for process_id in saved.timer.watched.clone() {
        let Some(row) = watched_process(db, &process_id).await? else {
            states.push(Watched::Missing { process_id });
            continue;
        };
        if row.status != "running" {
            states.push(Watched::Exited {
                process_id: row.id,
                name: row.name,
                status: row.status,
                exit_code: None,
            });
            continue;
        }
        // An Integrated turn that ended with an error has ended too.
        let (reason, satisfied) = if row.activity == "error" {
            ("failed", true)
        } else if row.activity != "idle" {
            if !saved.seen_non_idle_process_ids.contains(&row.id) {
                saved.seen_non_idle_process_ids.push(row.id.clone());
            }
            ("working", false)
        } else if saved.seen_non_idle_process_ids.contains(&row.id)
            || row.updated_at != row.created_at
        {
            ("idle", true)
        } else {
            ("not_started", false)
        };
        states.push(Watched::Activity {
            process_id: row.id,
            name: row.name,
            reason,
            activity: row.activity,
            satisfied,
        });
    }
    Ok(states)
}

pub(super) async fn report_states(
    db: &Database,
    saved: &Saved,
    message: Option<Message<'_>>,
) -> AppResult<Vec<Watched>> {
    let mut states = Vec::new();
    for process_id in &saved.timer.watched {
        states.push(report_state(db, saved, process_id, message).await?);
    }
    Ok(states)
}

/// An agent on a paired host, stored as `host_<uuid>:process_id`, answers
/// a report timer only by messaging its owner. Its exit isn't seen here, so
/// only the message or the rescue timeout fires the timer. A host no longer
/// paired counts as missing.
async fn remote_report_state(db: &Database, saved: &Saved, address: &str) -> AppResult<Watched> {
    let peer = match address.split_once(':') {
        Some((host_id, process_id)) => crate::pairing::hosts::peer(db, host_id)
            .await?
            .map(|peer| (peer, process_id)),
        None => None,
    };
    let Some((peer, process_id)) = peer else {
        return Ok(Watched::Missing {
            process_id: address.to_owned(),
        });
    };
    let label = format!("{}:{process_id}", peer.name);
    let timer = &saved.timer;
    #[derive(sqlx::FromRow)]
    struct Event {
        metadata: String,
        created_at: String,
    }
    let event: Option<Event> = sqlx::query_as(
        "select metadata, created_at from timeline_events
         where event_type = 'message.received' and created_at >= ?
           and json_extract(metadata, '$.from_host_id') = ?
           and json_extract(metadata, '$.from_process_id') = ?
           and json_extract(metadata, '$.to_process_id') = ?
           and json_extract(metadata, '$.delivery') is null
         order by created_at asc limit 1",
    )
    .bind(iso_ms(timer.created_at_unix_ms))
    .bind(&peer.host_id)
    .bind(process_id)
    .bind(timer.owner_process_id.as_deref().unwrap_or(""))
    .fetch_optional(db.read())
    .await?;
    Ok(match event {
        Some(event) => {
            let metadata: Value = serde_json::from_str(&event.metadata).unwrap_or(Value::Null);
            Watched::Messaged {
                process_id: label.clone(),
                name: label,
                excerpt: excerpt(metadata["body"].as_str().unwrap_or_default()),
                at: event.created_at,
            }
        }
        None => Watched::Waiting {
            process_id: label.clone(),
            name: label,
            activity: "remote".to_owned(),
        },
    })
}

/// A report since the owner last gave the process work, or a message to
/// the owner since the timer started. Messages count so agents outside the
/// owner's tree, which can't report to it, can still answer.
async fn report_state(
    db: &Database,
    saved: &Saved,
    process_id: &str,
    message: Option<Message<'_>>,
) -> AppResult<Watched> {
    if process_id.contains(':') {
        return remote_report_state(db, saved, process_id).await;
    }
    let Some(row) = watched_process(db, process_id).await? else {
        return Ok(Watched::Missing {
            process_id: process_id.to_owned(),
        });
    };
    let timer = &saved.timer;
    let reported_after = saved
        .report_since
        .as_ref()
        .and_then(|since| since.get(process_id))
        .copied()
        .unwrap_or(timer.created_at_unix_ms);
    #[derive(sqlx::FromRow)]
    struct Event {
        event_type: String,
        metadata: String,
        created_at: String,
    }
    let event: Option<Event> = sqlx::query_as(
        "select event_type, metadata, created_at from timeline_events
         where process_id = ?
           and ((event_type = 'agent.reported' and created_at >= ?)
                or (event_type = 'message.sent' and created_at >= ?
                    and json_extract(metadata, '$.to_process_id') = ?
                    and json_extract(metadata, '$.delivery') is null))
         order by created_at asc limit 1",
    )
    .bind(&row.id)
    .bind(iso_ms(reported_after))
    .bind(iso_ms(timer.created_at_unix_ms))
    .bind(timer.owner_process_id.as_deref().unwrap_or(""))
    .fetch_optional(db.read())
    .await?;
    if let Some(event) = event {
        let metadata: Value = serde_json::from_str(&event.metadata).unwrap_or(Value::Null);
        let excerpt = excerpt(
            &[&metadata["title"], &metadata["body"]]
                .into_iter()
                .filter_map(|part| part.as_str().filter(|part| !part.trim().is_empty()))
                .collect::<Vec<_>>()
                .join(": "),
        );
        return Ok(if event.event_type == "agent.reported" {
            Watched::Reported {
                process_id: row.id,
                name: row.name,
                status: metadata["status"]
                    .as_str()
                    .unwrap_or("completed")
                    .to_owned(),
                excerpt,
                at: event.created_at,
            }
        } else {
            Watched::Messaged {
                process_id: row.id,
                name: row.name,
                excerpt,
                at: event.created_at,
            }
        });
    }
    if let Some(message) = message
        && message.from_process_id == row.id
    {
        return Ok(Watched::Messaged {
            process_id: row.id,
            name: row.name,
            excerpt: excerpt(message.body),
            at: crate::time::now_iso(),
        });
    }
    if row.status != "running" {
        return Ok(Watched::Exited {
            process_id: row.id,
            name: row.name,
            status: row.status,
            exit_code: None,
        });
    }
    Ok(Watched::Waiting {
        process_id: row.id,
        name: row.name,
        activity: row.activity,
    })
}

/// A matched line, or the process's end without one; `None` while it runs
/// without printing the text.
pub(super) async fn output_watched(
    app: &App,
    row: WatchedRow,
    pattern: &str,
) -> AppResult<Option<Watched>> {
    if let Some(line) = find_output_line(app, &row.id, pattern).await? {
        return Ok(Some(Watched::Matched {
            process_id: row.id,
            name: row.name,
            line,
        }));
    }
    if row.status != "running" {
        return Ok(Some(Watched::Exited {
            process_id: row.id,
            name: row.name,
            status: row.status,
            exit_code: row.exit_code,
        }));
    }
    Ok(None)
}

/// The last line holding `pattern` that the process's terminal keeps, or
/// that an Integrated agent's conversation text holds.
pub(super) async fn find_output_line(
    app: &App,
    process_id: &str,
    pattern: &str,
) -> AppResult<Option<String>> {
    if crate::processes::is_integrated(&app.db, process_id).await? {
        // A conversation its host no longer serves has nothing left to match.
        let Ok(text) = crate::conversations::conversation_text(app, process_id).await else {
            return Ok(None);
        };
        return Ok(text
            .split('\n')
            .rev()
            .find(|line| line.contains(pattern))
            .map(str::to_owned));
    }
    let pty = crate::processes::pty_for(&app.db, process_id).await?;
    let Ok(result) = app
        .terminals
        .request(
            "terminal.process.search",
            &pty,
            json!({ "query": pattern, "case_sensitive": true, "scope": "all", "limit": 1 }),
        )
        .await
    else {
        // A closed terminal has no output left to match.
        return Ok(None);
    };
    let Some(last) = result["matches"]
        .as_array()
        .and_then(|matches| matches.last())
    else {
        return Ok(None);
    };
    Ok(Some(last["text"].as_str().unwrap_or(pattern).to_owned()))
}

pub(super) async fn watched_process(
    db: &Database,
    process_id: &str,
) -> AppResult<Option<WatchedRow>> {
    Ok(sqlx::query_as(
        "select processes.id, processes.status, processes.activity, processes.created_at,
                processes.updated_at, processes.exit_code,
                coalesce((select sessions.title from sessions
                          where sessions.process_id = processes.id
                          order by sessions.started_at desc limit 1), processes.name) as name
         from processes
         where processes.id = ? or processes.pty_process_id = ?
         order by processes.status = 'running' desc
         limit 1",
    )
    .bind(process_id)
    .bind(process_id)
    .fetch_optional(db.read())
    .await?)
}
