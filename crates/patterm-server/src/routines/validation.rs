use patterm_protocol::bots::BotPurview;
use patterm_protocol::harnesses::{AgentCapabilities, HarnessId};
use patterm_protocol::routines::{RoutineChanges, RoutineDelivery, RoutineHarness};
use sqlx::SqliteConnection;

use super::formatting::{now_ms, utf16_len};
use super::{
    LaunchSettings, MAX_ONCE_AHEAD_MS, MAX_PENDING_ONCE, Outcome, Problem, launch, schedule,
};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::callers::is_user_project;
use crate::util::js_trim;

/// A routine's fields as `routineCreateInput` and `routineUpdateInput`
/// read them: text trimmed, days without repeats in order, and `run_at`
/// as `toISOString` writes it. The first field that doesn't read is the
/// problem, in the schema's order, as zod's first issue was.
pub(super) struct Fields {
    pub(super) name: Option<String>,
    pub(super) enabled: Option<bool>,
    pub(super) project_id: Option<Option<String>>,
    pub(super) days: Option<Vec<i64>>,
    pub(super) time: Option<String>,
    pub(super) timezone: Option<String>,
    pub(super) prompt: Option<String>,
    pub(super) harness: Option<RoutineHarness>,
    pub(super) preset: Option<Option<String>>,
    pub(super) model: Option<Option<String>>,
    pub(super) reasoning: Option<Option<String>>,
    pub(super) service_tier: Option<Option<String>>,
    pub(super) delivery: Option<RoutineDelivery>,
    pub(super) delivery_bot_id: Option<Option<String>>,
    pub(super) run_at: Option<Option<String>>,
    pub(super) worktree_id: Option<Option<String>>,
}

impl Fields {
    pub(super) fn read(changes: RoutineChanges) -> Outcome<Self> {
        let name = changes
            .name
            .map(|name| {
                let name = js_trim(&name).to_owned();
                let length = utf16_len(&name);
                if length < 1 {
                    Err(Problem::invalid("name", "must not be empty"))
                } else if length > 120 {
                    Err(Problem::invalid("name", "must be at most 120 characters"))
                } else {
                    Ok(name)
                }
            })
            .transpose()?;
        let project_id = changes
            .project_id
            .map(|project_id| match project_id {
                Some(id) if id.is_empty() => {
                    Err(Problem::invalid("project_id", "must not be empty"))
                }
                other => Ok(other),
            })
            .transpose()?;
        let days = changes
            .days
            .map(|days| {
                if days.len() > 7 {
                    return Err(Problem::invalid("days", "must have at most 7 items"));
                }
                if let Some(index) = days.iter().position(|day| !(0..=6).contains(day)) {
                    return Err(Problem::invalid(
                        "days",
                        format!("[{index}] must be from 0 to 6"),
                    ));
                }
                let mut days = days;
                days.sort_unstable();
                days.dedup();
                Ok(days)
            })
            .transpose()?;
        let time = changes
            .time
            .map(|time| {
                if schedule::is_time(&time) {
                    Ok(time)
                } else {
                    Err(Problem::invalid("time", "must be HH:MM in 24-hour time"))
                }
            })
            .transpose()?;
        let timezone = changes
            .timezone
            .map(|timezone| {
                let length = utf16_len(&timezone);
                if length < 1 {
                    Err(Problem::invalid("timezone", "must not be empty"))
                } else if length > 100 {
                    Err(Problem::invalid(
                        "timezone",
                        "must be at most 100 characters",
                    ))
                } else if schedule::zone(&timezone).is_none() {
                    Err(Problem::invalid("timezone", "is an unknown time zone"))
                } else {
                    Ok(timezone)
                }
            })
            .transpose()?;
        let prompt = changes
            .prompt
            .map(|prompt| {
                if utf16_len(&prompt) > 20_000 {
                    Err(Problem::invalid(
                        "prompt",
                        "must be at most 20000 characters",
                    ))
                } else {
                    Ok(prompt)
                }
            })
            .transpose()?;
        let preset = optional_text(changes.preset, "preset", 160)?;
        let model = optional_text(changes.model, "model", 160)?;
        let reasoning = optional_text(changes.reasoning, "reasoning", 60)?;
        let service_tier = optional_text(changes.service_tier, "service_tier", 60)?;
        let delivery_bot_id = optional_text(changes.delivery_bot_id, "delivery_bot_id", 80)?;
        let run_at = changes
            .run_at
            .map(|run_at| {
                run_at
                    .map(|text| match schedule::parse_run_at(&text) {
                        None => Err(Problem::invalid(
                            "run_at",
                            "must be an ISO time with an offset",
                        )),
                        Some(Err(())) => Err(Problem::Refused("Invalid time value".to_owned())),
                        Some(Ok(at)) => schedule::iso(at)
                            .ok_or_else(|| Problem::Refused("Invalid time value".to_owned())),
                    })
                    .transpose()
            })
            .transpose()?;
        let worktree_id = changes
            .worktree_id
            .map(|worktree_id| match worktree_id {
                Some(id) if id.is_empty() => {
                    Err(Problem::invalid("worktree_id", "must not be empty"))
                }
                other => Ok(other),
            })
            .transpose()?;
        Ok(Self {
            name,
            enabled: changes.enabled,
            project_id,
            days,
            time,
            timezone,
            prompt,
            harness: changes.harness,
            preset,
            model,
            reasoning,
            service_tier,
            delivery: changes.delivery,
            delivery_bot_id,
            run_at,
            worktree_id,
        })
    }
}

/// zod's `string().trim().min(1).max(max).nullable()`.
pub(super) fn optional_text(
    value: Option<Option<String>>,
    field: &'static str,
    max: usize,
) -> Outcome<Option<Option<String>>> {
    value
        .map(|value| {
            value
                .map(|text| {
                    let text = js_trim(&text).to_owned();
                    let length = utf16_len(&text);
                    if length < 1 {
                        Err(Problem::invalid(field, "must not be empty"))
                    } else if length > max {
                        Err(Problem::invalid(
                            field,
                            format!("must be at most {max} characters"),
                        ))
                    } else {
                        Ok(text)
                    }
                })
                .transpose()
        })
        .transpose()
}

/// A preset and a direct model are alternatives, as `spawn_agent` takes.
pub(super) async fn validate_launch(
    db: &Database,
    harness: &str,
    settings: LaunchSettings,
) -> Outcome<LaunchSettings> {
    if settings.preset.is_some() && settings.model.is_some() {
        return Err(Problem::Refused(
            "Choose a preset or a model, not both".to_owned(),
        ));
    }
    if let Some(preset) = &settings.preset
        && !launch::preset_exists(db, harness, preset)
            .await
            .map_err(refusal)?
    {
        return Err(Problem::Refused(format!(
            "unknown {harness} preset: {preset}"
        )));
    }
    if settings.model.is_none() && (settings.reasoning.is_some() || settings.service_tier.is_some())
    {
        return Err(Problem::Refused("Effort and speed need a model".to_owned()));
    }
    let supports_speed = HarnessId::parse(harness)
        .is_some_and(|harness| AgentCapabilities::of(harness).features.service_tier);
    if settings.service_tier.is_some() && !supports_speed {
        return Err(Problem::Refused(
            "Only Codex routines choose a speed".to_owned(),
        ));
    }
    let has_model = settings.model.is_some();
    Ok(LaunchSettings {
        preset: settings.preset,
        model: settings.model,
        reasoning: settings.reasoning.filter(|_| has_model),
        service_tier: settings.service_tier.filter(|_| has_model),
    })
}

/// A client error as the routine's refusal; a fault stays one.
pub(super) fn refusal(error: AppError) -> Problem {
    if error.status_code().is_client_error() {
        Problem::Refused(error.to_string())
    } else {
        Problem::Failed(error)
    }
}

pub(super) async fn validate_project(db: &Database, project_id: Option<&str>) -> Outcome<()> {
    match project_id {
        Some(project_id) if !is_user_project(db, project_id).await? => {
            Err(Problem::Refused(format!("unknown project: {project_id}")))
        }
        _ => Ok(()),
    }
}

/// A routine's worktree belongs to its project; workspace routines have
/// none.
pub(super) async fn validate_worktree(
    db: &Database,
    worktree_id: Option<&str>,
    project_id: Option<&str>,
) -> Outcome<()> {
    let Some(worktree_id) = worktree_id else {
        return Ok(());
    };
    let owner: Option<String> = sqlx::query_scalar("select project_id from worktrees where id = ?")
        .bind(worktree_id)
        .fetch_optional(db.read())
        .await?;
    if owner.is_none() || owner.as_deref() != project_id {
        return Err(Problem::Refused(format!(
            "unknown worktree in this project: {worktree_id}"
        )));
    }
    Ok(())
}

/// A one-off must be in the future and within a year.
pub(super) fn validate_once(run_at: &str) -> Outcome<()> {
    let at = schedule::parse_iso(run_at).unwrap_or(i64::MIN);
    let now = now_ms();
    if at <= now {
        return Err(Problem::Refused("run_at must be in the future".to_owned()));
    }
    if at - now > MAX_ONCE_AHEAD_MS {
        return Err(Problem::Refused("run_at must be within a year".to_owned()));
    }
    Ok(())
}

/// Whether `project_id` has room for another pending one-off besides
/// `except`. Read in the writer's transaction that adds or re-admits one,
/// so two saves can't both take the last place.
pub(super) async fn once_has_room(
    tx: &mut SqliteConnection,
    project_id: Option<&str>,
    except: Option<&str>,
) -> AppResult<bool> {
    let pending: i64 = sqlx::query_scalar(
        "select count(*) from routines where run_at is not null and enabled = 1 and next_run_at is not null
         and project_id is ? and id is not ?",
    )
    .bind(project_id)
    .bind(except)
    .fetch_one(tx)
    .await?;
    Ok(pending < MAX_PENDING_ONCE)
}

pub(super) fn once_full() -> Problem {
    Problem::Refused(format!(
        "This project already has {MAX_PENDING_ONCE} one-off runs waiting; wait for some to run or delete them"
    ))
}

pub(super) async fn validate_delivery(
    db: &Database,
    delivery: RoutineDelivery,
    bot_id: Option<String>,
    project_id: Option<&str>,
) -> Outcome<Option<String>> {
    if delivery != RoutineDelivery::Bot {
        if bot_id.is_some() {
            return Err(Problem::Refused(
                "delivery_bot_id can only be set when delivery is bot".to_owned(),
            ));
        }
        return Ok(None);
    }
    let Some(bot_id) = bot_id else {
        return Err(Problem::Refused(
            "delivery_bot_id is required when delivery is bot".to_owned(),
        ));
    };
    let Some(bot) = crate::bots::settings::bot(db, &bot_id).await? else {
        return Err(Problem::Refused(format!("unknown bot: {bot_id}")));
    };
    if !purview_covers(&bot.purview, project_id) {
        return Err(Problem::Refused(
            "that bot cannot access this routine's project".to_owned(),
        ));
    }
    Ok(Some(bot_id))
}

pub(super) async fn bot_can_receive(
    db: &Database,
    bot_id: &str,
    project_id: Option<&str>,
) -> AppResult<bool> {
    Ok(crate::bots::settings::bot(db, bot_id)
        .await?
        .is_some_and(|bot| bot.enabled && purview_covers(&bot.purview, project_id)))
}

/// A workspace routine needs a bot that reaches every project.
fn purview_covers(purview: &BotPurview, project_id: Option<&str>) -> bool {
    match project_id {
        None => matches!(purview, BotPurview::All),
        Some(project_id) => purview.allows(project_id),
    }
}
