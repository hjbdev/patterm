//! A Claude background task's output for the task drawer, read from the
//! files Claude writes, as `ClaudeTaskOutput.ts` reads them.
//!
//! Claude writes every background task's output to
//! `<tmp>/claude-<uid>/<project>/<session>/tasks/<task>.output`. For a
//! background agent that file links to its transcript at
//! `<config>/projects/<project>/<session>/subagents/agent-<task>.jsonl`,
//! which outlives the temporary directory. Workflows write JSON to `.output`
//! and `workflows/<runId>.json`, plus agent transcripts under
//! `subagents/workflows/<runId>/`. Shells write plain text.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use patterm_history::Provider;
use serde_json::{Map, Value};

use super::task_workflow::{build_workflow, text};
use super::{ClaudeSession, LiveWorkflow};
use crate::task_output::{self, TaskOutput, TaskOutputError, file_version, missing};

const TEXT_LIMIT_BYTES: u64 = 256 * 1024;
const JSON_LIMIT_BYTES: u64 = 2 * 1024 * 1024;

/// Where a session's task files are.
#[derive(Debug, Clone)]
pub struct ClaudeTaskLocation {
    pub session: ClaudeSession,
    /// `<CLAUDE_CODE_TMPDIR or /tmp>/claude-<uid>`: see [`task_root`].
    pub task_root: PathBuf,
}

/// The directory Claude keeps task output under: it appends `claude-<uid>`
/// to `CLAUDE_CODE_TMPDIR`, or to `/tmp`. Windows has no uid, and there it
/// appends `claude` to that, or to the user's temporary directory.
pub fn task_root(tmpdir: Option<&Path>) -> PathBuf {
    let tmpdir = tmpdir.filter(|path| !path.as_os_str().is_empty());
    #[cfg(unix)]
    {
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        tmpdir
            .unwrap_or_else(|| Path::new("/tmp"))
            .join(format!("claude-{uid}"))
    }
    #[cfg(not(unix))]
    tmpdir
        .map_or_else(std::env::temp_dir, Path::to_path_buf)
        .join("claude")
}

/// What to read, decided from the files on disk.
enum Plan {
    Missing,
    Unchanged(String),
    Transcript(PathBuf),
    Workflow(Value),
    Text(TaskOutput),
}

/// The output of `task_id`: what's new `since` a previous read, or the
/// transcript page before `cursor`. `live` is the projection's own state of
/// a workflow task, from [`super::ClaudeProjection::workflow`].
pub async fn read_task_output(
    location: &ClaudeTaskLocation,
    task_id: &str,
    since: Option<&str>,
    cursor: Option<&str>,
    live: Option<LiveWorkflow>,
) -> Result<TaskOutput, TaskOutputError> {
    let (owned, id, since_owned) = (
        location.clone(),
        task_id.to_owned(),
        since.map(str::to_owned),
    );
    let fresh = cursor.is_none_or(str::is_empty);
    let plan = tokio::task::spawn_blocking(move || {
        plan(&owned, &id, since_owned.as_deref(), fresh, live.as_ref())
    })
    .await
    .map_err(|error| std::io::Error::other(error.to_string()))??;
    match plan {
        Plan::Missing => Ok(missing()),
        Plan::Unchanged(version) => Ok(TaskOutput::Unchanged { version }),
        Plan::Transcript(path) => {
            task_output::transcript(Provider::Claude, path, task_id, since, cursor, false).await
        }
        Plan::Workflow(workflow) => Ok(task_output::workflow(workflow, since)),
        Plan::Text(output) => Ok(output),
    }
}

fn plan(
    location: &ClaudeTaskLocation,
    task_id: &str,
    since: Option<&str>,
    fresh: bool,
    live: Option<&LiveWorkflow>,
) -> Result<Plan, TaskOutputError> {
    if let Some(rest) = task_id.strip_prefix("wf-agent:")
        && let Some((run_id, agent_id)) = rest.split_once(':')
        && is_task_id(run_id)
        && is_task_id(agent_id)
    {
        let transcript_dir = live.and_then(|live| live.transcript_dir.as_deref());
        return Ok(
            workflow_agent_file(location, run_id, agent_id, transcript_dir)
                .map_or(Plan::Missing, Plan::Transcript),
        );
    }
    if !is_task_id(task_id) {
        return Err(TaskOutputError::InvalidTaskId);
    }
    let file = task_file(
        location,
        task_id,
        live.and_then(|live| live.output_file.as_deref()),
    );
    if let Some(file) = file
        .as_ref()
        .filter(|file| file.extension().is_some_and(|ext| ext == "jsonl"))
    {
        return Ok(Plan::Transcript(file.clone()));
    }
    let parsed = file.as_deref().and_then(read_json_record);
    let run_id = live
        .and_then(|live| live.run_id.clone())
        .or_else(|| parsed.as_ref().and_then(|output| text(output.get("runId"))))
        .or_else(|| find_run_id(location, task_id));
    let run = run_id
        .as_deref()
        .and_then(|run_id| workflow_record(location, run_id));
    if live.is_some() || run.is_some() || parsed.as_ref().is_some_and(is_workflow_output) {
        return Ok(Plan::Workflow(build_workflow(
            location,
            live,
            parsed.as_ref(),
            run.as_ref(),
            run_id.as_deref(),
        )));
    }
    let Some(file) = file else {
        return Ok(Plan::Missing);
    };
    let Ok(stat) = std::fs::metadata(&file) else {
        return Ok(Plan::Missing);
    };
    let version = file_version(&stat);
    if since == Some(version.as_str()) && fresh {
        return Ok(Plan::Unchanged(version));
    }
    // The end of the output: a shell can write far more than the drawer shows.
    let start = stat.len().saturating_sub(TEXT_LIMIT_BYTES);
    let mut handle = std::fs::File::open(&file)?;
    handle.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    handle.take(stat.len() - start).read_to_end(&mut bytes)?;
    // The file's size and time are its version, as for transcripts.
    Ok(Plan::Text(TaskOutput::Text {
        version,
        text: String::from_utf8_lossy(&bytes).into_owned(),
        truncated: start > 0,
    }))
}

pub(crate) fn is_task_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn task_file(
    location: &ClaudeTaskLocation,
    task_id: &str,
    output_file: Option<&str>,
) -> Option<PathBuf> {
    let name = format!("{task_id}.output");
    if let Some(path) = output_file.map(Path::new)
        && path.is_absolute()
        && path.file_name().is_some_and(|file| file == name.as_str())
        && let Ok(real) = patterm_platform::fs::canonicalize(path)
        && !stands_in_for_transcript(&real)
    {
        return Some(real);
    }
    // A dangling link falls through to the transcript directory.
    let output = session_file(&location.task_root, &location.session, &["tasks", &name])
        .and_then(|output| patterm_platform::fs::canonicalize(&output).ok());
    if let Some(real) = output
        .as_ref()
        .filter(|real| !stands_in_for_transcript(real))
    {
        return Some(real.clone());
    }
    session_file(
        &projects(location),
        &location.session,
        &["subagents", &format!("agent-{task_id}.jsonl")],
    )
    .or(output)
}

/// Where Windows lets Claude make no symlink, an agent's `.output` is an
/// empty file instead of a link to its transcript.
fn stands_in_for_transcript(file: &Path) -> bool {
    cfg!(windows)
        && file
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        && std::fs::metadata(file).is_ok_and(|metadata| metadata.len() == 0)
}

fn projects(location: &ClaudeTaskLocation) -> PathBuf {
    location.session.config_dir.join("projects")
}

/// Claude names the project directory after the cwd with every other
/// character replaced by '-', and shortens long paths, so this falls back to
/// finding the session directory by its unique id.
pub(super) fn session_file(
    root: &Path,
    session: &ClaudeSession,
    parts: &[&str],
) -> Option<PathBuf> {
    let within = |directory: PathBuf| {
        let mut path = directory.join(&session.session_id);
        for part in parts {
            path.push(part);
        }
        path
    };
    let direct = within(root.join(project_key(&session.cwd)));
    if direct.exists() {
        return Some(direct);
    }
    std::fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| within(entry.path()))
        .find(|candidate| candidate.exists())
}

// JavaScript replaced each UTF-16 unit, so a character outside the BMP
// becomes two dashes.
fn project_key(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .flat_map(|character| {
            let dashes = if character.is_ascii_alphanumeric() {
                0
            } else {
                character.len_utf16()
            };
            (dashes == 0)
                .then_some(character)
                .into_iter()
                .chain(std::iter::repeat_n('-', dashes))
        })
        .collect()
}

fn read_json_record(path: &Path) -> Option<Map<String, Value>> {
    let stat = std::fs::metadata(path).ok()?;
    if !stat.is_file() || stat.len() == 0 || stat.len() > JSON_LIMIT_BYTES {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let raw = raw.trim_start();
    if !raw.starts_with('{') {
        return None;
    }
    serde_json::from_str::<Value>(raw)
        .ok()?
        .as_object()
        .cloned()
}

fn is_workflow_output(value: &Map<String, Value>) -> bool {
    value.get("workflowProgress").is_some_and(Value::is_array)
        || value.get("workflow_progress").is_some_and(Value::is_array)
        || (value.get("logs").is_some_and(Value::is_array)
            && value.get("agentCount").is_some_and(Value::is_number))
}

fn find_run_id(location: &ClaudeTaskLocation, task_id: &str) -> Option<String> {
    let directory = session_file(&projects(location), &location.session, &["workflows"])?;
    // Sorted, so a run id found twice resolves the same way on every read.
    let mut entries: Vec<PathBuf> = std::fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    entries.sort();
    entries.iter().find_map(|path| {
        let record = read_json_record(path)?;
        (record.get("taskId").and_then(Value::as_str) == Some(task_id)).then(|| {
            text(record.get("runId")).unwrap_or_else(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
        })
    })
}

fn workflow_record(location: &ClaudeTaskLocation, run_id: &str) -> Option<Map<String, Value>> {
    if !is_task_id(run_id) {
        return None;
    }
    let path = session_file(
        &projects(location),
        &location.session,
        &["workflows", &format!("{run_id}.json")],
    )?;
    read_json_record(&path)
}

pub(super) fn workflow_agent_file(
    location: &ClaudeTaskLocation,
    run_id: &str,
    agent_id: &str,
    transcript_dir: Option<&str>,
) -> Option<PathBuf> {
    if !is_task_id(run_id) || !is_task_id(agent_id) {
        return None;
    }
    let name = format!("agent-{agent_id}.jsonl");
    if let Some(directory) = transcript_dir
        .map(Path::new)
        .filter(|path| path.is_absolute())
    {
        let direct = directory.join(&name);
        if direct.exists() {
            return Some(direct);
        }
    }
    session_file(
        &projects(location),
        &location.session,
        &["subagents", "workflows", run_id, &name],
    )
}
