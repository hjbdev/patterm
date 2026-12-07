use std::sync::LazyLock;

use jiff::Timestamp;
use patterm_protocol::routines::RoutineReportStatus;
use regex::Regex;

use super::{
    EXCERPT_CHARS, PRIOR_RUN_ENTRY_CHARS, PRIOR_RUN_TOTAL_CHARS, PRIOR_RUNS_HEADER, PriorRun,
    RoutineRow, schedule,
};
use crate::util::js_trim;

pub(super) fn once_time(run_at: &str, timezone: &str) -> String {
    schedule::parse_iso(run_at)
        .and_then(|at| schedule::once_time(at, timezone))
        .unwrap_or_default()
}

pub(super) fn days_json(days: &[i64]) -> String {
    serde_json::to_string(days).unwrap_or_else(|_| "[]".to_owned())
}

pub(super) fn report_label(status: RoutineReportStatus) -> &'static str {
    match status {
        RoutineReportStatus::Completed => "done",
        RoutineReportStatus::Blocked => "blocked",
        RoutineReportStatus::Failed => "failed",
        RoutineReportStatus::NoFindings => "nothing to report",
    }
}

/// ANSI, C0 and DEL control characters, which a prior report mustn't carry
/// into a launch prompt or a terminal paste.
static ANSI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").expect("ANSI pattern"));
static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]").expect("control pattern"));
static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("space pattern"));

pub(super) fn sanitize_prior_report(text: &str) -> String {
    let text = ANSI.replace_all(text, "");
    let text = CONTROL.replace_all(&text, "");
    js_trim(&text.replace("\r\n", "\n").replace('\r', "\n")).to_owned()
}

pub(super) fn format_prior_runs(prior: &[PriorRun], timezone: &str) -> Option<String> {
    if prior.is_empty() {
        return None;
    }
    let footer = "]";
    let overhead = utf16_len(PRIOR_RUNS_HEADER) as i64 + 1 + 1 + utf16_len(footer) as i64;
    let mut entries: Vec<String> = Vec::new();
    let mut used = overhead;
    for run in prior {
        let raw = sanitize_prior_report(
            run.report
                .as_deref()
                .or(run.excerpt.as_deref())
                .unwrap_or_default(),
        );
        if raw.is_empty() {
            continue;
        }
        let shown = run
            .reported_at
            .as_deref()
            .or(run.finished_at.as_deref())
            .or(run.started_at.as_deref())
            .unwrap_or(&run.scheduled_for);
        let when = schedule::parse_iso(shown)
            .and_then(|at| schedule::format_local(at, timezone))
            .map_or_else(
                || run.scheduled_for.clone(),
                |local| format!("{local} {timezone}"),
            );
        let label = if run.status == "failed" {
            "failed"
        } else {
            report_label(
                run.report_status
                    .as_deref()
                    .and_then(RoutineReportStatus::parse)
                    .unwrap_or(RoutineReportStatus::Completed),
            )
        };
        let heading = format!("- {when} ({label}):\n");
        let separator = i64::from(!entries.is_empty());
        let remaining = PRIOR_RUN_TOTAL_CHARS - used - separator - utf16_len(&heading) as i64;
        if remaining < 40 {
            break;
        }
        let body_limit = PRIOR_RUN_ENTRY_CHARS.min(remaining);
        let mut quoted: Vec<String> = Vec::new();
        let mut body_length = 0_i64;
        let mut clipped = false;
        for line in raw.split('\n') {
            let prefix_length = if quoted.is_empty() { 2 } else { 3 };
            let budget = body_limit - body_length - prefix_length;
            if budget <= 1 {
                clipped = true;
                break;
            }
            let length = utf16_len(line) as i64;
            if length > budget {
                let cut = utf16_prefix(line, usize::try_from(budget - 1).unwrap_or(0));
                quoted.push(format!("> {}…", cut.trim_end()));
                clipped = true;
                break;
            }
            quoted.push(format!("> {line}"));
            body_length += prefix_length + length;
        }
        if quoted.is_empty() {
            continue;
        }
        let entry = format!("{heading}{}", quoted.join("\n"));
        used += separator + utf16_len(&entry) as i64;
        entries.push(entry);
        if clipped && PRIOR_RUN_TOTAL_CHARS - used < 40 {
            break;
        }
    }
    if entries.is_empty() {
        return None;
    }
    Some(format!(
        "{PRIOR_RUNS_HEADER}\n{}\n{footer}",
        entries.join("\n")
    ))
}

pub(super) fn run_instructions(
    row: &RoutineRow,
    scheduled_for: i64,
    prompt: &str,
    prior: &[PriorRun],
) -> String {
    let once = row.run_at.is_some();
    let when = schedule::format_local(scheduled_for, &row.timezone).unwrap_or_default();
    let mut lines = vec![
        format!(
            "[Patterm {} \"{}\", run for {when} {}]",
            if once { "scheduled run" } else { "routine" },
            row.name,
            row.timezone
        ),
        format!(
            "A {} Patterm {} started you. Do the task below without waiting for the user. When you finish, call report_to_parent once with a short summary of what you did and where any output is, such as file paths or URLs; use status blocked or failed if you could not finish. Patterm stops this session after it reports and goes idle.",
            if once { "one-off" } else { "scheduled" },
            if once { "run" } else { "routine" }
        ),
    ];
    // Another agent handed this work over; its conversation is there if the
    // prompt leaves something out.
    if row.created_by_type == "agent"
        && let Some(process_id) = &row.created_by_process_id
    {
        lines.push(format!(
            "{} scheduled this. If the task below leaves out context you need, read that agent's conversation with get_conversation_output (process_id {process_id}).",
            row.created_by_name.as_deref().unwrap_or("Another agent")
        ));
    }
    if row.project_id.is_none() {
        lines.push("You have no project of your own: get_project_status without project_id lists every project, and project tools need project_id.".to_owned());
    }
    if let Some(prior) = format_prior_runs(prior, &row.timezone) {
        lines.push(prior);
    }
    let task = js_trim(prompt);
    let task = if task.is_empty() {
        "No task was given. Report that the routine has no prompt."
    } else {
        task
    };
    format!("{}\n\n{task}", lines.join("\n"))
}

pub(super) fn excerpt_of(text: &str) -> String {
    let flat = WHITESPACE.replace_all(text, " ");
    let flat = js_trim(&flat);
    if utf16_len(flat) > EXCERPT_CHARS {
        format!("{}…", utf16_prefix(flat, EXCERPT_CHARS - 1))
    } else {
        flat.to_owned()
    }
}

/// A length as JavaScript counts it, in UTF-16 units.
pub(super) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The longest start of `text` within `units` UTF-16 units. JavaScript's
/// `slice` could split a surrogate pair there; this keeps the pair out.
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, c) in text.char_indices() {
        used += c.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

pub(super) fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}
