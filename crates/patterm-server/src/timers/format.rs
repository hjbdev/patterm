use patterm_protocol::timers::TimerKind;

use super::runner::Trigger;
use super::watch::watched_process;
use super::{EXCERPT_CHARS, Saved, Watched};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;

/// What the owner reads: why the timer fired and what each watched process
/// did, so it need not read output to find out. A delay timer's body comes
/// under the same header, so it is never mistaken for the user's message.
pub(super) async fn callback_text(
    app: &App,
    saved: &Saved,
    trigger: Trigger,
    states: &[Watched],
) -> AppResult<String> {
    let timer = &saved.timer;
    let name = match &timer.label {
        Some(label) => format!("{} ({label})", timer.id),
        None => timer.id.clone(),
    };
    let body = timer.body.trim();
    match timer.kind {
        TimerKind::Delay => Ok(if body.is_empty() {
            format!("[Patterm timer {name}: time elapsed]")
        } else {
            format!("[Patterm timer {name}: time elapsed]\n{body}")
        }),
        TimerKind::Output => {
            output_callback_text(&app.db, saved, &name, trigger, states.first()).await
        }
        kind => {
            let report = matches!(kind, TimerKind::ReportAny | TimerKind::ReportAll);
            let mut lines = vec![format!(
                "[Patterm timer {name}: {}]",
                if trigger == Trigger::Timeout {
                    "max_wait elapsed"
                } else {
                    "condition met"
                }
            )];
            lines.extend(states.iter().map(|state| describe(state, report)));
            if states
                .iter()
                .any(|state| matches!(state, Watched::Reported { .. }))
            {
                lines.push("Read full results with get_conversation_output.".to_owned());
            }
            if !body.is_empty() {
                lines.push(body.to_owned());
            }
            Ok(lines.join("\n"))
        }
    }
}

pub(super) async fn output_callback_text(
    db: &Database,
    saved: &Saved,
    name: &str,
    trigger: Trigger,
    state: Option<&Watched>,
) -> AppResult<String> {
    let pattern = serde_json::to_string(saved.timer.pattern.as_deref().unwrap_or(""))?;
    let process_id = saved.timer.watched.first().map_or("", String::as_str);
    let row = watched_process(db, process_id).await?;
    let label = row.as_ref().map_or_else(
        || process_id.to_owned(),
        |row| format!("{} \"{}\"", row.id, row.name),
    );
    let (heading, line) = match (trigger, state) {
        (Trigger::Timeout, _) => (
            "timed out",
            format!(
                "- {label}: {} without printing {pattern}",
                row.as_ref()
                    .filter(|row| row.status != "running")
                    .map_or("still running", |row| row.status.as_str())
            ),
        ),
        (_, Some(Watched::Matched { line, .. })) => (
            "matched",
            format!("- {label}: printed {pattern}: {}", excerpt(line)),
        ),
        (
            _,
            Some(Watched::Exited {
                status, exit_code, ..
            }),
        ) => (
            "ended without a match",
            format!(
                "- {label}: {status}{} without printing {pattern}",
                exit_code
                    .map(|code| format!(" with code {code}"))
                    .unwrap_or_default()
            ),
        ),
        _ => (
            "ended without a match",
            format!("- {process_id}: no longer exists"),
        ),
    };
    let mut lines = vec![
        format!("[Patterm wait_for_pattern {name}: {heading}]"),
        line,
        "Read output with get_process_output or search_output.".to_owned(),
    ];
    let body = saved.timer.body.trim();
    if !body.is_empty() {
        lines.push(body.to_owned());
    }
    Ok(lines.join("\n"))
}

fn describe(state: &Watched, report: bool) -> String {
    match state {
        Watched::Missing { process_id } => format!("- {process_id}: no longer exists"),
        Watched::Exited {
            process_id,
            name,
            status,
            ..
        } => format!(
            "- {process_id} \"{name}\": {status}{}",
            if report { " without reporting" } else { "" }
        ),
        Watched::Reported {
            process_id,
            name,
            status,
            excerpt,
            at,
        } => format!(
            "- {process_id} \"{name}\": reported {status} at {at}{}",
            suffix(excerpt)
        ),
        Watched::Matched {
            process_id,
            name,
            line,
        } => {
            format!("- {process_id} \"{name}\": printed {}", excerpt(line))
        }
        Watched::Messaged {
            process_id,
            name,
            excerpt,
            at,
        } => format!(
            "- {process_id} \"{name}\": sent you a message at {at}{}",
            suffix(excerpt)
        ),
        Watched::Activity {
            process_id,
            name,
            reason,
            activity,
            ..
        } => match *reason {
            "idle" => format!("- {process_id} \"{name}\": idle (its turn ended)"),
            "failed" => format!("- {process_id} \"{name}\": its turn ended with an error"),
            "not_started" => format!("- {process_id} \"{name}\": idle and has not started working"),
            _ => still(process_id, name, activity),
        },
        Watched::Waiting {
            process_id,
            name,
            activity,
        } => still(process_id, name, activity),
    }
}

fn still(process_id: &str, name: &str, activity: &str) -> String {
    let doing = if activity == "idle" {
        "running without a report"
    } else {
        activity
    };
    format!("- {process_id} \"{name}\": still {doing}")
}

fn suffix(excerpt: &str) -> String {
    if excerpt.is_empty() {
        String::new()
    } else {
        format!(": {excerpt}")
    }
}

/// Whitespace runs as one space, cut to 300 characters.
pub(super) fn excerpt(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Counted in UTF-16 units, as the TS server cuts it.
    if flat.encode_utf16().count() <= EXCERPT_CHARS {
        return flat;
    }
    let mut cut = String::new();
    let mut units = 0;
    for character in flat.chars() {
        units += character.len_utf16();
        if units > EXCERPT_CHARS - 1 {
            break;
        }
        cut.push(character);
    }
    cut.push('…');
    cut
}
