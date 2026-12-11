//! Incremental `WorkbenchSnapshot` + `WorkbenchPatch` store, mirroring
//! `resources/js/lib/workbenchPatch.ts` and `useWorkbench.ts`.

use std::collections::{HashMap, HashSet};

use patterm_protocol::harnesses::HarnessInstallation;
use patterm_protocol::processes::{Process, ProcessKind};
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::settings::SidebarState;
use patterm_protocol::timers::Timer;
use patterm_protocol::workbench::{
    KeyedPatch, ProjectPatch, ProjectWorkbench, SessionDto, WorkbenchChanges, WorkbenchPatch,
    WorkbenchProject, WorkbenchRead, WorkbenchSnapshot,
};
use patterm_protocol::worktrees::Worktree;
use serde::de::DeserializeOwned;

use super::types::{
    BotEntry, BotSessionEntry, ProcessEntry, ProjectEntry, SessionEntry, StatusLabelEntry,
    WorktreeEntry,
};

#[derive(Clone, Debug)]
pub struct HeldWorkbench {
    pub epoch: String,
    pub version: u64,
    pub snapshot: WorkbenchSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchOutcome {
    /// Patch applied cleanly in-place — no HTTP refetch required.
    Applied,
    /// Duplicate or older version already incorporated — no-op.
    Ignored,
    /// Missing base snapshot, epoch changed, or version gap detected — refetch needed.
    NeedsResync,
}

impl HeldWorkbench {
    /// Query path for incremental catch-up (`GET /api/workbench?epoch=...&version=...`).
    pub fn catchup_path(&self) -> String {
        format!(
            "/api/workbench?epoch={}&version={}",
            super::url_encode_component(&self.epoch),
            self.version
        )
    }
}

/// Apply a `WorkbenchRead` response (`Current`, `Patches`, or `Snapshot`).
/// Returns `true` when the held snapshot changed and UI projections should refresh.
pub fn apply_read(held: &mut Option<HeldWorkbench>, read: WorkbenchRead) -> (bool, bool) {
    match read {
        WorkbenchRead::Current { .. } => (false, false),
        WorkbenchRead::Snapshot {
            snapshot,
            epoch,
            version,
        } => {
            if let Some(cur) = held.as_ref() {
                if cur.epoch == epoch && version < cur.version {
                    return (false, false);
                }
            }
            *held = Some(HeldWorkbench {
                epoch,
                version,
                snapshot,
            });
            (true, false)
        }
        WorkbenchRead::Patches { patches, .. } => {
            let mut changed = false;
            for patch in patches {
                match apply_patch(held, patch) {
                    PatchOutcome::Applied => changed = true,
                    PatchOutcome::Ignored => {}
                    PatchOutcome::NeedsResync => return (changed, true),
                }
            }
            (changed, false)
        }
    }
}

/// Apply one pushed `WorkbenchPatch` directly to the held snapshot.
pub fn apply_patch(held: &mut Option<HeldWorkbench>, patch: WorkbenchPatch) -> PatchOutcome {
    let Some(cur) = held.as_mut() else {
        return PatchOutcome::NeedsResync;
    };
    if patch.epoch != cur.epoch || patch.from > cur.version {
        return PatchOutcome::NeedsResync;
    }
    if patch.to <= cur.version {
        return PatchOutcome::Ignored;
    }
    if !apply_changes(&mut cur.snapshot, patch.changes) {
        return PatchOutcome::NeedsResync;
    }
    cur.version = patch.to;
    PatchOutcome::Applied
}

fn apply_changes(snapshot: &mut WorkbenchSnapshot, changes: WorkbenchChanges) -> bool {
    if let Some(proj_patch) = changes.projects {
        let removed: HashSet<String> = proj_patch.remove.into_iter().collect();
        let mut by_id: HashMap<String, ProjectPatch> = proj_patch
            .change
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();

        snapshot
            .projects
            .retain(|pw| !removed.contains(&pw.project.project.id));

        for pw in &mut snapshot.projects {
            if let Some(patch) = by_id.remove(&pw.project.project.id) {
                if !apply_project_patch(pw, patch) {
                    return false;
                }
            }
        }

        for placed in proj_patch.add {
            let Ok(item) = serde_json::from_value::<ProjectWorkbench>(placed.item) else {
                return false;
            };
            insert_after(
                &mut snapshot.projects,
                item,
                placed.after.as_deref(),
                |pw| pw.project.project.id.as_str(),
            );
        }

        if let Some(order) = proj_patch.order {
            reorder_by_key(&mut snapshot.projects, &order, |pw| {
                pw.project.project.id.as_str()
            });
        }
    }

    if let Some(harnesses) = changes.harnesses {
        if !apply_keyed(
            &mut snapshot.harnesses,
            harnesses,
            |h: &HarnessInstallation| h.id.as_str(),
        ) {
            return false;
        }
    }

    if let Some(sidebar_val) = changes.sidebar_state {
        if let Ok(sidebar) = serde_json::from_value::<SidebarState>(sidebar_val) {
            snapshot.sidebar_state = sidebar;
        }
    }

    if let Some(avail) = changes.terminal_available {
        snapshot.terminal_available = avail;
    }

    true
}

fn apply_project_patch(pw: &mut ProjectWorkbench, patch: ProjectPatch) -> bool {
    if let Some(project_val) = patch.project {
        let Ok(project) = serde_json::from_value::<WorkbenchProject>(project_val) else {
            return false;
        };
        pw.project = project;
    }
    if let Some(p) = patch.project_sessions {
        if !apply_keyed(&mut pw.project_sessions, p, |s: &SessionDto| s.id.as_str()) {
            return false;
        }
    }
    if let Some(p) = patch.processes {
        if !apply_keyed(&mut pw.processes, p, |proc: &Process| proc.id.as_str()) {
            return false;
        }
    }
    if let Some(p) = patch.worktrees {
        if !apply_keyed(&mut pw.worktrees, p, |w: &Worktree| w.id.as_str()) {
            return false;
        }
    }
    if let Some(p) = patch.timers {
        if !apply_keyed(&mut pw.timers, p, |t: &Timer| t.id.as_str()) {
            return false;
        }
    }
    true
}

fn apply_keyed<T: DeserializeOwned>(
    items: &mut Vec<T>,
    patch: KeyedPatch,
    key: impl Fn(&T) -> &str,
) -> bool {
    if let Some(replace) = patch.replace {
        let mut next = Vec::with_capacity(replace.len());
        for val in replace {
            let Ok(item) = serde_json::from_value::<T>(val) else {
                return false;
            };
            next.push(item);
        }
        *items = next;
        return true;
    }

    if !patch.remove.is_empty() {
        let removed: HashSet<&str> = patch.remove.iter().map(String::as_str).collect();
        items.retain(|it| !removed.contains(key(it)));
    }

    for placed in patch.upsert {
        let Ok(item) = serde_json::from_value::<T>(placed.item) else {
            return false;
        };
        let item_key = key(&item).to_owned();
        if let Some(idx) = items.iter().position(|it| key(it) == item_key) {
            items[idx] = item;
        } else {
            insert_after(items, item, placed.after.as_deref(), &key);
        }
    }

    if let Some(order) = patch.order {
        reorder_by_key(items, &order, key);
    }

    true
}

fn insert_after<T>(items: &mut Vec<T>, item: T, after: Option<&str>, key: impl Fn(&T) -> &str) {
    let idx = after
        .and_then(|target| items.iter().position(|it| key(it) == target))
        .map(|pos| pos + 1)
        .unwrap_or(0);
    items.insert(idx, item);
}

fn reorder_by_key<T>(items: &mut Vec<T>, order: &[String], key: impl Fn(&T) -> &str) {
    let mut by_key: HashMap<String, T> = items
        .drain(..)
        .map(|it| (key(&it).to_owned(), it))
        .collect();
    for id in order {
        if let Some(it) = by_key.remove(id) {
            items.push(it);
        }
    }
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

    for pw in &snapshot.projects {
        // Keep hidden bot/assistant container projects out of the main project switcher
        // (matching `useWorkbench.ts`), while preserving user workspace & personal projects.
        if matches!(
            pw.project.project.kind,
            ProjectKind::Bots | ProjectKind::Assistant
        ) {
            continue;
        }
        let proj_id = pw.project.project.id.clone();
        projects.push(ProjectEntry {
            id: proj_id.clone(),
            name: pw.project.project.name.clone(),
            path: pw.project.project.path.clone(),
            kind: pw.project.project.kind,
            host: pw.project.project.host.clone(),
            logo: pw.project.project.logo.clone(),
        });

        for s in &pw.project_sessions {
            if s.exited_at.is_some()
                || s.process_status.as_deref() == Some("closed")
                || s.process_id.as_deref().unwrap_or("").is_empty()
            {
                continue;
            }
            let title = s
                .title
                .clone()
                .or_else(|| s.display_name.clone())
                .or_else(|| s.last_title.clone())
                .unwrap_or_else(|| s.harness.clone().unwrap_or_else(|| "Agent".into()));
            sessions.push(SessionEntry {
                id: s.id.clone(),
                project_id: proj_id.clone(),
                title,
                process_id: s.process_id.clone().unwrap_or_default(),
                status: s
                    .process_status
                    .clone()
                    .unwrap_or_else(|| s.resume_status.clone()),
                activity: s.activity.clone(),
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
            });
        }

        for p in &pw.processes {
            if p.kind == ProcessKind::Command && p.status.as_str() == "running" {
                if let Some(pty) = &p.pty_process_id {
                    processes.push(ProcessEntry {
                        id: p.id.clone(),
                        owner_process_id: p.parent_process_id.clone(),
                        project_id: proj_id.clone(),
                        name: p.name.clone(),
                        command: p.command.clone(),
                        status: p.status.as_str().to_owned(),
                        activity: format!("{:?}", p.activity).to_lowercase(),
                        pty_process_id: pty.clone(),
                        worktree_id: p.worktree_id.clone(),
                        host: p.host.clone(),
                    });
                }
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

        for s in &pw.project_sessions {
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
                status: s
                    .process_status
                    .clone()
                    .unwrap_or_else(|| s.resume_status.clone()),
                activity: s.activity.clone(),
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
        if !matches!(
            pw.project.project.kind,
            ProjectKind::Bots | ProjectKind::Assistant
        ) {
            continue;
        }
        for s in &pw.project_sessions {
            if s.exited_at.is_some()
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
