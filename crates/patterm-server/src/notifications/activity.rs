//! Notifications and close requests that follow an Integrated agent's
//! activity, from the TypeScript `IntegratedActivityNotifications` listener
//! and `NotificationService`'s turn tracking (`turnActivity`,
//! `noteTurnBoundary`, `resumeTurns`).
//!
//! A turn begins when the agent's own events report work after idle or an
//! error; its start is stored in `processes.turn_started_at`, so it survives
//! restarts. Reconnect snapshots never end a turn and only start one when
//! none is stored. A turn that ends idle is announced, unless it reported,
//! stayed quiet or asked to be closed.
//!
//! A snoozed agent wakes at its next message (`snooze::activity`), before
//! any notice is raised; a turn that woke it announces that instead of
//! finishing.
//!
//! A turn's notice goes through `triage` when quiet routine turns are on.
//!
//! Related notification flows live in parent request routing
//! (`agents::requests::ParentRequests`) and bot turn digests
//! (`notifications::triage::TurnDigests`).

use jiff::Timestamp;
use patterm_protocol::notifications::{NotificationKind, NotificationSettings, NotificationSource};
use patterm_protocol::timers::{TimerKind, TimerStatus};

use super::{Dedupe, Raise, Selection, Waiting, close_requests, triage};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::events::ActivityChanged;
use crate::settings;
use crate::time::{iso, now_iso};
use crate::timers::Timers;

/// The agent has stopped for the user.
pub fn awaiting_user(activity: &str) -> bool {
    matches!(activity, "permission" | "question")
}

/// The agent is mid-turn.
pub fn working(activity: &str) -> bool {
    matches!(activity, "working" | "thinking")
}

const BOT_AUTO_NUDGE_PROMPT: &str = "[System notice] Your last turn ended without calling send_chat_message, discord_reply, or stay_quiet. Remember that your regular assistant text stays in your private work session and is not shown to the user. If you have a reply or update for the user, send it now with send_chat_message (or discord_reply for a Discord turn); otherwise call stay_quiet.";

/// Tracks an Integrated agent's turns. Returns, when a turn ends, whether it
/// reported, sent a bot chat/Discord message, or stayed quiet, so it isn't
/// announced again as merely finished.
pub async fn turn_activity(
    db: &Database,
    process_id: &str,
    previous: &str,
    activity: &str,
    snapshot: bool,
) -> AppResult<bool> {
    Ok(
        turn_activity_detail(db, process_id, previous, activity, snapshot)
            .await?
            .0,
    )
}

async fn turn_activity_detail(
    db: &Database,
    process_id: &str,
    previous: &str,
    activity: &str,
    snapshot: bool,
) -> AppResult<(bool, Option<String>)> {
    let mut tx = db.begin().await?;
    let started: Option<Option<String>> =
        sqlx::query_scalar("select turn_started_at from processes where id = ?")
            .bind(process_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(started) = started else {
        return Ok((false, None));
    };
    if working(activity) {
        if started.is_none() || (!snapshot && matches!(previous, "idle" | "error")) {
            sqlx::query("update processes set turn_started_at = ? where id = ?")
                .bind(now_iso())
                .bind(process_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        return Ok((false, None));
    }
    let Some(started) = started.filter(|_| matches!(activity, "idle" | "error") && !snapshot)
    else {
        return Ok((false, None));
    };
    sqlx::query("update processes set turn_started_at = null where id = ?")
        .bind(process_id)
        .execute(&mut *tx)
        .await?;
    let reported_or_sent: Option<i64> = sqlx::query_scalar(
        "select 1 from timeline_events
         where event_type in ('agent.reported', 'bot.message_sent')
           and process_id = ? and created_at >= ?
         limit 1",
    )
    .bind(process_id)
    .bind(&started)
    .fetch_optional(&mut *tx)
    .await?;
    let quiet = if reported_or_sent.is_some() {
        true
    } else {
        quiet_mark_in(&mut tx, process_id, &started)
            .await?
            .is_some_and(|(kind, _)| kind == "bot.stayed_quiet")
    };
    tx.commit().await?;
    Ok((quiet, Some(started)))
}

async fn quiet_mark_in(
    conn: &mut sqlx::SqliteConnection,
    process_id: &str,
    since: &str,
) -> AppResult<Option<(String, String)>> {
    Ok(sqlx::query_as(
        "select event_type, created_at from timeline_events
         where event_type in ('bot.stayed_quiet', 'bot.quiet_cleared')
           and process_id = ? and created_at >= ?
         order by created_at desc, rowid desc limit 1",
    )
    .bind(process_id)
    .bind(since)
    .fetch_optional(&mut *conn)
    .await?)
}

/// A native turn boundary inside a continuous working stretch, such as a
/// queued prompt starting right after a quiet turn's result, durably clears
/// an active `stay_quiet` mark without touching `turn_started_at`. `at` is
/// the boundary's own time when the harness gave one; an earlier boundary
/// never clears a newer mark.
pub async fn turn_boundary(db: &Database, process_id: &str, at: Option<&str>) -> AppResult<()> {
    #[derive(sqlx::FromRow)]
    struct Turn {
        project_id: Option<String>,
        turn_started_at: Option<String>,
    }
    let mut tx = db.begin().await?;
    let Some(Turn {
        project_id,
        turn_started_at: Some(started),
    }) = sqlx::query_as("select project_id, turn_started_at from processes where id = ?")
        .bind(process_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(());
    };
    let Some((kind, marked_at)) = quiet_mark_in(&mut tx, process_id, &started).await? else {
        return Ok(());
    };
    if kind != "bot.stayed_quiet" {
        return Ok(());
    }
    let parse = |value: &str| value.parse::<Timestamp>().ok();
    let marked = parse(&marked_at);
    let boundary = at.and_then(parse);
    if let (Some(boundary), Some(marked)) = (boundary, marked)
        && boundary < marked
    {
        return Ok(());
    }
    let created_at = [Some(Timestamp::now()), marked, boundary]
        .into_iter()
        .flatten()
        .max()
        .map_or_else(now_iso, iso);
    sqlx::query(
        "insert into timeline_events
           (id, event_type, project_id, session_id, process_id, actor_type, actor_id, metadata, created_at)
         values (?, 'bot.quiet_cleared', ?, null, ?, 'system', null, '{}', ?)",
    )
    .bind(format!("event_{}", uuid::Uuid::new_v4()))
    .bind(project_id.as_deref())
    .bind(process_id)
    .bind(created_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Turns already running when Patterm starts with no stored start count
/// from the process's last change. Run after agents reconcile.
pub async fn resume_turns(db: &Database) -> AppResult<()> {
    sqlx::query(
        "update processes set turn_started_at = updated_at
         where status = 'running' and activity in ('working', 'thinking')
           and turn_started_at is null",
    )
    .execute(db.write())
    .await?;
    Ok(())
}

/// A prompt is going to the agent: a retry ends the earlier failure's
/// episode. The session service calls it as each prompt is dispatched.
pub async fn prompt_dispatched(app: &App, process_id: &str) -> AppResult<()> {
    super::resolve(
        app,
        Selection {
            process_id: Some(process_id),
            kinds: &[NotificationKind::Failure],
            dedupe_key: Some("failure"),
            ..Selection::default()
        },
    )
    .await?;
    Ok(())
}

/// Whether an automatic idle compaction's turn is running, so its end is not
/// announced and it leaves the user's open requests alone.
async fn compacting(db: &Database, process_id: &str) -> AppResult<bool> {
    let notice: Option<Option<String>> =
        sqlx::query_scalar("select cache_compaction_notice from processes where id = ?")
            .bind(process_id)
            .fetch_optional(db.read())
            .await?;
    Ok(notice.flatten().is_some())
}

/// A bot or the assistant. Its replies stay unread while it works.
async fn is_bot(db: &Database, process_id: &str) -> AppResult<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "select 1 from sessions where process_id = ? and session_role in ('bot', 'assistant')
         limit 1",
    )
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    Ok(found.is_some())
}

/// Listens to `ActivityChanged`. Failures are logged: a notice that can't be
/// raised must not stop the agent's activity from being recorded.
pub async fn activity_changed(app: &App, event: &ActivityChanged) {
    if let Err(error) = follow(app, event).await {
        tracing::warn!(process = %event.process_id, %error, "a notification for an agent's activity failed");
    }
}

/// Whether the agent owns a pending timer waiting on other agents. A delay
/// is a reminder, not work it is waiting for.
fn waiting_on_others(timers: &Timers, process_id: &str) -> bool {
    timers.list().iter().any(|timer| {
        timer.owner_process_id.as_deref() == Some(process_id)
            && timer.status == TimerStatus::Pending
            && timer.kind != TimerKind::Delay
    })
}

async fn follow(app: &App, change: &ActivityChanged) -> AppResult<()> {
    let process_id = change.process_id.as_str();
    let (previous, activity, snapshot) = (
        change.previous.as_str(),
        change.activity.as_str(),
        change.snapshot,
    );
    let (reported, turn_started_at) =
        turn_activity_detail(&app.db, process_id, previous, activity, snapshot).await?;
    let compacting = compacting(&app.db, process_id).await?;
    // An automatic compaction is not a message, so it never wakes an agent.
    let woke = !compacting && crate::snooze::activity(app, process_id, previous, activity).await?;
    // Real work after a failure starts a new episode. Reconnect snapshots
    // and automatic compactions must not make the same failure fire again.
    if !snapshot && !compacting && working(activity) {
        prompt_dispatched(app, process_id).await?;
    }
    if awaiting_user(activity) {
        // A child's request goes to its parent first; the user hears of it
        // only once it's escalated past every parent.
        if crate::agents::requests::ParentRequests::handles(&app.db, process_id).await? {
            return Ok(());
        }
        let waiting = if activity == "permission" {
            Waiting::Permission
        } else {
            Waiting::Question
        };
        super::waiting(app, process_id, Some(previous), waiting).await?;
        return Ok(());
    }
    match activity {
        "working" => {
            if compacting {
                return Ok(());
            }
            if change.preserve_attention {
                // Someone other than the user started this turn: what the
                // user hasn't seen stays, but the agent has moved on.
                super::resolve(
                    app,
                    Selection {
                        process_id: Some(process_id),
                        kinds: &[
                            NotificationKind::Permission,
                            NotificationKind::TurnFinished,
                            NotificationKind::Bell,
                            NotificationKind::Message,
                        ],
                        ..Selection::default()
                    },
                )
                .await?;
                return Ok(());
            }
            if is_bot(&app.db, process_id).await? {
                super::resolve(
                    app,
                    Selection {
                        process_id: Some(process_id),
                        kinds: &[
                            NotificationKind::Attention,
                            NotificationKind::Permission,
                            NotificationKind::Bell,
                            NotificationKind::Message,
                        ],
                        ..Selection::default()
                    },
                )
                .await?;
            } else {
                super::resolve_handled(app, process_id).await?;
            }
            // New work makes an earlier close request stale.
            if !snapshot && matches!(previous, "idle" | "error") {
                close_requests::clear(app, process_id).await?;
            }
        }
        "error" if !compacting => {
            app.bots.clear_presence(app, process_id);
            super::raise(
                app,
                Raise {
                    process_id: Some(process_id),
                    body: Some("The agent reported an error"),
                    ..Raise::new(NotificationSource::Integrated, NotificationKind::Failure)
                },
            )
            .await?;
        }
        "idle" => {
            super::resolve(
                app,
                Selection {
                    process_id: Some(process_id),
                    kinds: &[NotificationKind::Permission],
                    ..Selection::default()
                },
            )
            .await?;
            // Reconnect snapshots are not turns the user hasn't seen.
            let turn_ended =
                !snapshot && !compacting && (working(previous) || awaiting_user(previous));
            if !turn_ended {
                if !compacting {
                    app.bots.clear_presence(app, process_id);
                }
                return Ok(());
            }
            if is_bot(&app.db, process_id).await? {
                if !reported
                    && !woke
                    && !close_requests::pending(&app.db, process_id).await?
                    && app.bots.active_voice(process_id).is_none()
                    && app.bots.try_claim_auto_nudge(process_id)
                {
                    let session_id = app.agents.session_of(process_id);
                    crate::timeline::TimelineEvent {
                        event_type: "bot.auto_nudged",
                        project_id: None,
                        session_id: session_id.as_deref(),
                        process_id: Some(process_id),
                        actor: &crate::timeline::Actor {
                            kind: crate::timeline::ActorKind::System,
                            id: None,
                        },
                        metadata: serde_json::json!({
                            "turn_started_at": turn_started_at,
                        }),
                    }
                    .append(&app.db)
                    .await?;
                    if !app.bots.is_user_turn(process_id) {
                        app.bots.clear_presence(app, process_id);
                    }
                    let nudge_app = app.clone();
                    let nudge_process = process_id.to_owned();
                    tokio::spawn(async move {
                        if let Err(error) = nudge_app
                            .agents
                            .send_bot_nudge(&nudge_app, &nudge_process, BOT_AUTO_NUDGE_PROMPT)
                            .await
                        {
                            tracing::debug!(
                                process = %nudge_process,
                                %error,
                                "bot auto-nudge could not be sent"
                            );
                            nudge_app.bots.clear_presence(&nudge_app, &nudge_process);
                        }
                    });
                } else {
                    app.bots.clear_presence(app, process_id);
                }
                return Ok(());
            }
            // A turn that asked to be closed announces that instead of
            // finishing; one that reported, stayed quiet or woke a snoozed
            // agent isn't announced.
            if close_requests::pending(&app.db, process_id).await? {
                close_requests::announce(app, process_id).await?;
            } else if !reported && !woke {
                let decision = triage::decide(
                    process_id,
                    waiting_on_others(&app.timers, process_id),
                    settings::read::<NotificationSettings>(&app.db)
                        .await?
                        .quiet_routine_turns,
                );
                if let triage::TriageDecision::Model {
                    probability,
                    waiting,
                    quiet,
                } = decision
                {
                    tracing::debug!(
                        process = %process_id,
                        probability,
                        waiting,
                        quiet,
                        "notification triage"
                    );
                }
                // A bot's earlier reply gives way to this one, raised afresh
                // so it still notifies.
                if is_bot(&app.db, process_id).await? {
                    super::resolve(
                        app,
                        Selection {
                            process_id: Some(process_id),
                            kinds: &[NotificationKind::TurnFinished],
                            ..Selection::default()
                        },
                    )
                    .await?;
                }
                super::raise(
                    app,
                    Raise {
                        process_id: Some(process_id),
                        body: Some("Finished its turn"),
                        quiet: decision.quiet(),
                        dedupe: Dedupe::Key("integrated:turn_finished".to_owned()),
                        ..Raise::new(
                            NotificationSource::Integrated,
                            NotificationKind::TurnFinished,
                        )
                    },
                )
                .await?;
            }
        }
        _ => {}
    }
    Ok(())
}
