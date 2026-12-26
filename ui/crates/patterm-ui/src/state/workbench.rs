//! Projections of the held workbench into flat UI lists. The patch store itself
//! lives in `patterm-sync`.

use patterm_protocol::processes::ProcessKind;
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::sandboxes::SessionPlacement;
use patterm_protocol::workbench::{SessionDto, WorkbenchSnapshot};
pub use patterm_sync::workbench::{HeldWorkbench, PatchOutcome, apply_patch, apply_read};

use super::types::{
    BotEntry, BotSessionEntry, ProcessEntry, ProjectEntry, RemoteProjectEntry, SessionEntry,
    StatusLabelEntry, WorktreeEntry,
};

/// Paired hosts' permanent ids by the name records show them by. A name that
/// maps to two ids is left out, so nothing is kept under it.
pub fn peer_ids(snapshot: &WorkbenchSnapshot) -> std::collections::HashMap<String, String> {
    let mut ids = std::collections::HashMap::new();
    let mut clashes = std::collections::HashSet::new();
    let pairs = snapshot.projects.iter().flat_map(|pw| {
        let own = pw.project.project.host.as_deref().zip(pw.project.host_id.as_deref());
        own.into_iter().chain(
            pw.project
                .remotes
                .iter()
                .filter_map(|r| Some((r.host.as_str(), r.host_id.as_deref()?))),
        )
    });
    for (name, id) in pairs {
        if ids.insert(name.to_owned(), id.to_owned()).is_some_and(|old| old != id) {
            clashes.insert(name.to_owned());
        }
    }
    ids.retain(|name, _| !clashes.contains(name));
    ids
}

/// The name an agent goes by.
pub(super) fn session_title(s: &SessionDto) -> String {
    s.title
        .clone()
        .or_else(|| s.display_name.clone())
        .or_else(|| s.last_title.clone())
        .unwrap_or_else(|| s.harness.clone().unwrap_or_else(|| "Agent".into()))
}

/// The agents the workbench lists (`activeAgentSessions` in `agentTabs.ts`): live ones,
/// failures from the last day, and any stopped ancestor a listed agent still has, so a
/// parent that exits keeps its subagents nested under it. A closed ancestor, or one
/// without a process, ends the climb, and its subagents become roots.
fn listed_sessions<'a>(
    sessions: &[&'a SessionDto],
    now_secs: i64,
) -> std::collections::HashSet<&'a str> {
    let recent_failure = now_secs - 24 * 60 * 60;
    let by_id: std::collections::HashMap<&str, &SessionDto> =
        sessions.iter().map(|s| (s.id.as_str(), *s)).collect();
    let has_process = |s: &SessionDto| {
        !s.process_id.as_deref().unwrap_or("").is_empty()
            && s.process_status.as_deref() != Some("closed")
    };
    let mut listed: std::collections::HashSet<&str> = sessions
        .iter()
        .filter(|s| {
            has_process(s)
                && s.exited_at.as_deref().is_none_or(|at| {
                    s.process_status.as_deref() == Some("failed")
                        && super::routines::parse_iso(at).is_some_and(|t| t >= recent_failure)
                })
        })
        .map(|s| s.id.as_str())
        .collect();
    let shown: Vec<&SessionDto> =
        sessions.iter().copied().filter(|s| listed.contains(s.id.as_str())).collect();
    for s in shown {
        let mut parent = s.parent_id.as_deref();
        while let Some(id) = parent.filter(|id| !listed.contains(id)) {
            let Some(ancestor) = by_id.get(id).filter(|a| has_process(a)) else {
                break;
            };
            listed.insert(ancestor.id.as_str());
            parent = ancestor.parent_id.as_deref();
        }
    }
    listed
}

fn session_entry(project_id: &str, s: &SessionDto) -> SessionEntry {
    SessionEntry {
        id: s.id.clone(),
        project_id: project_id.to_owned(),
        title: session_title(s),
        process_id: s.process_id.clone().unwrap_or_default(),
        // A listed agent that exited reads as stopped whatever its process says.
        status: s
            .process_status
            .clone()
            .filter(|st| s.exited_at.is_none() || super::conversation::session_ended(st))
            .unwrap_or_else(|| {
                if s.exited_at.is_some() {
                    "exited".into()
                } else {
                    s.resume_status.clone()
                }
            }),
        activity: s.activity.as_str().into(),
        harness: s.harness.clone().unwrap_or_else(|| "agent".into()),
        model: s.model.clone(),
        host: s.host.clone(),
        status_label: s.status_label.as_ref().map(|label| StatusLabelEntry {
            name: label.name.clone(),
            color: label.color,
        }),
        asking: s.asking.clone(),
        close_request: s.close_request.clone(),
        snooze: s.snooze.clone(),
        parent_id: s.parent_id.clone(),
        native_agents: s
            .native_agents
            .iter()
            .filter(|task| task.native_agent.is_some())
            .cloned()
            .collect(),
        activity_at: s.activity_at.clone().or_else(|| Some(s.started_at.clone())),
        goal: s.summary.as_ref().and_then(|summary| {
            summary
                .status
                .as_deref()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .or_else(|| summary.text.lines().map(str::trim).find(|l| !l.is_empty()))
                .map(str::to_owned)
        }),
        placement: s.placement.unwrap_or(SessionPlacement::Local),
        sandbox: s.sandbox.clone(),
    }
}

/// Whether a session is the agent of an automation that belongs to no project. Those run in
/// the assistant's hidden project without being the assistant's.
fn is_workspace_run(s: &SessionDto) -> bool {
    s.session_role == "routine"
}

/// The live agent of an automation that belongs to no project.
pub fn workspace_run(
    snapshot: &WorkbenchSnapshot,
    matches: impl Fn(&SessionDto) -> bool,
) -> Option<SessionEntry> {
    snapshot
        .projects
        .iter()
        .filter(|pw| pw.project.project.kind == ProjectKind::Assistant)
        .flat_map(|pw| pw.project_sessions.iter().map(|s| (&pw.project.project.id, s)))
        .find(|(_, s)| {
            is_workspace_run(s)
                && s.exited_at.is_none()
                && s.process_status.as_deref() != Some("closed")
                && s.process_id.as_deref().is_some_and(|id| !id.is_empty())
                && matches(s)
        })
        .map(|(project, s)| session_entry(project, s))
}

/// Project a `WorkbenchSnapshot` into flat UI lists.
pub fn project_snapshot(
    snapshot: &WorkbenchSnapshot,
) -> (
    Vec<ProjectEntry>,
    Vec<SessionEntry>,
    Vec<ProcessEntry>,
    Vec<WorktreeEntry>,
) {
    let mut projects = Vec::new();
    let mut sessions = Vec::new();
    let mut processes = Vec::new();
    let mut worktrees = Vec::new();
    let candidates: Vec<&SessionDto> = snapshot
        .projects
        .iter()
        .filter(|pw| !matches!(pw.project.project.kind, ProjectKind::Bots | ProjectKind::Assistant))
        .flat_map(|pw| &pw.project_sessions)
        .collect();
    let listed = listed_sessions(&candidates, super::routines::now_secs());

    for pw in &snapshot.projects {
        // Keep hidden bot/assistant container projects out of the main project switcher
        // (matching `useWorkbench.ts`), while preserving user workspace & personal projects.
        if matches!(pw.project.project.kind, ProjectKind::Bots | ProjectKind::Assistant) {
            continue;
        }
        let proj_id = pw.project.project.id.clone();
        projects.push(ProjectEntry {
            id: proj_id.clone(),
            name: pw.project.project.name.clone(),
            path: pw.project.project.path.clone(),
            kind: pw.project.project.kind,
            host: pw.project.project.host.clone(),
            host_id: pw.project.host_id.clone(),
            remotes: pw
                .project
                .remotes
                .iter()
                .map(|remote| RemoteProjectEntry {
                    host: remote.host.clone(),
                    host_id: remote.host_id.clone(),
                    project_id: remote.project_id.clone(),
                })
                .collect(),
            logo: pw.project.project.logo.clone(),
        });

        for s in &pw.project_sessions {
            if !listed.contains(s.id.as_str()) {
                continue;
            }
            sessions.push(session_entry(&proj_id, s));
        }

        for p in &pw.processes {
            if p.kind == ProcessKind::Command
                && p.status.as_str() == "running"
                && let Some(pty) = &p.pty_process_id
            {
                processes.push(ProcessEntry {
                    id: p.id.clone(),
                    owner_process_id: p.parent_process_id.clone(),
                    project_id: proj_id.clone(),
                    name: p.name.clone(),
                    command: p.command.clone(),
                    status: p.status.as_str().to_owned(),
                    activity: p.activity.into(),
                    pty_process_id: pty.clone(),
                    worktree_id: p.worktree_id.clone(),
                    host: p.host.clone(),
                });
            }
        }

        for w in &pw.worktrees {
            worktrees.push(WorktreeEntry {
                id: w.id.clone(),
                project_id: proj_id.clone(),
                branch: w.branch.clone().unwrap_or_else(|| "(detached)".into()),
                path: w.worktree_path.clone(),
                host: w.host.clone(),
            });
        }
    }

    (projects, sessions, processes, worktrees)
}

/// Project the hidden `bots` and `assistant` projects into bot sessions.
pub fn project_bot_sessions(snapshot: &WorkbenchSnapshot) -> Vec<BotSessionEntry> {
    let mut out = Vec::new();

    for pw in &snapshot.projects {
        let project_kind = pw.project.project.kind;
        if !matches!(project_kind, ProjectKind::Bots | ProjectKind::Assistant) {
            continue;
        }
        let project_id = pw.project.project.id.clone();

        for s in pw.project_sessions.iter().filter(|s| !is_workspace_run(s)) {
            let process_id = s.process_id.clone().unwrap_or_default();
            let bot_id = s.bot_id.clone().or_else(|| {
                (project_kind == ProjectKind::Assistant).then(|| "assistant".to_owned())
            });
            out.push(BotSessionEntry {
                id: s.id.clone(),
                project_id: project_id.clone(),
                bot_id,
                process_id,
                title: s
                    .title
                    .clone()
                    .or_else(|| s.display_name.clone())
                    .or_else(|| s.last_title.clone())
                    .unwrap_or_else(|| "Bot".into()),
                status: s.process_status.clone().unwrap_or_else(|| s.resume_status.clone()),
                activity: s.activity.as_str().into(),
                harness: s.harness.clone().unwrap_or_else(|| "agent".into()),
                model: s.model.clone(),
                host: s.host.clone(),
                exited: s.exited_at.is_some(),
            });
        }
    }

    out
}

/// Project bot sessions into lightweight `BotEntry` records for shell fallback state.
pub fn project_bots(snapshot: &WorkbenchSnapshot) -> Vec<BotEntry> {
    let mut bots = Vec::new();
    for pw in &snapshot.projects {
        if !matches!(pw.project.project.kind, ProjectKind::Bots | ProjectKind::Assistant) {
            continue;
        }
        for s in &pw.project_sessions {
            if is_workspace_run(s)
                || s.exited_at.is_some()
                || s.process_status.as_deref() == Some("closed")
                || s.process_id.as_deref().unwrap_or("").is_empty()
            {
                continue;
            }
            let name = s
                .title
                .clone()
                .or_else(|| s.display_name.clone())
                .or_else(|| s.last_title.clone())
                .unwrap_or_else(|| "Bot".into());
            bots.push(BotEntry {
                id: s.bot_id.clone().unwrap_or_else(|| s.id.clone()),
                name,
                project_id: pw.project.project.id.clone(),
                project_name: pw.project.project.name.clone(),
                session_id: Some(s.id.clone()),
                process_id: s.process_id.clone(),
                harness: s.harness.clone().unwrap_or_else(|| "agent".into()),
                model: s.model.clone(),
                host: s.host.clone(),
            });
        }
    }
    bots
}
