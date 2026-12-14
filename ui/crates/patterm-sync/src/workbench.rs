//! Incremental `WorkbenchSnapshot` + `WorkbenchPatch` store, mirroring
//! `resources/js/lib/workbenchPatch.ts` and `useWorkbench.ts`.
//!
//! A patch is decoded and checked against the held snapshot before anything is
//! written, then applied infallibly. A malformed patch therefore leaves the held
//! snapshot exactly as it was, without cloning it first.

use std::collections::{HashMap, HashSet};

use patterm_protocol::harnesses::HarnessInstallation;
use patterm_protocol::processes::Process;
use patterm_protocol::settings::SidebarState;
use patterm_protocol::timers::Timer;
use patterm_protocol::workbench::{
    KeyedPatch, ProjectPatch, ProjectWorkbench, ProjectsPatch, SessionDto, WorkbenchChanges,
    WorkbenchPatch, WorkbenchProject, WorkbenchRead, WorkbenchSnapshot,
};
use patterm_protocol::worktrees::Worktree;
use serde::de::DeserializeOwned;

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
    /// Missing base snapshot, epoch changed, version gap, or a patch that does not fit
    /// the held snapshot — refetch needed. The held snapshot is left untouched.
    NeedsResync,
}

impl HeldWorkbench {
    /// Query path for incremental catch-up (`GET /api/workbench?epoch=...&version=...`).
    pub fn catchup_path(&self) -> String {
        format!(
            "/api/workbench?epoch={}&version={}",
            encode_component(&self.epoch),
            self.version
        )
    }
}

fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Apply a `WorkbenchRead` response (`Current`, `Patches`, or `Snapshot`).
/// Returns `(changed, needs_resync)`: whether UI projections should refresh, and whether
/// the held snapshot cannot be trusted to match the server and needs a full read.
///
/// Every patch is applied whole or not at all, so after a resync verdict the held
/// snapshot is still a consistent state at `held.version`.
pub fn apply_read(held: &mut Option<HeldWorkbench>, read: WorkbenchRead) -> (bool, bool) {
    match read {
        // Pushes may already have moved the held version past the reply's.
        WorkbenchRead::Current { epoch, version, .. } => (
            false,
            held.as_ref()
                .is_none_or(|cur| cur.epoch != epoch || cur.version < version),
        ),
        WorkbenchRead::Snapshot {
            snapshot,
            epoch,
            version,
        } => {
            if held
                .as_ref()
                .is_some_and(|cur| cur.epoch == epoch && version < cur.version)
            {
                return (false, false);
            }
            *held = Some(HeldWorkbench {
                epoch,
                version,
                snapshot,
            });
            (true, false)
        }
        WorkbenchRead::Patches {
            patches,
            epoch,
            version,
        } => {
            if held.as_ref().is_none_or(|cur| cur.epoch != epoch) {
                return (false, true);
            }
            let mut changed = false;
            for patch in patches {
                match apply_patch(held, patch) {
                    PatchOutcome::Applied => changed = true,
                    PatchOutcome::Ignored => {}
                    PatchOutcome::NeedsResync => return (changed, true),
                }
            }
            // The server answered up to `version`; anything short of it is a gap.
            let short = held.as_ref().is_none_or(|cur| cur.version < version);
            (changed, short)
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
    let Some(changes) = Changes::decode(&cur.snapshot, patch.changes) else {
        return PatchOutcome::NeedsResync;
    };
    changes.apply(&mut cur.snapshot);
    cur.version = patch.to;
    PatchOutcome::Applied
}

/// A `WorkbenchChanges` whose values are typed and checked against the held snapshot.
struct Changes {
    projects: Option<Projects>,
    harnesses: Option<Keyed<HarnessInstallation>>,
    sidebar_state: Option<SidebarState>,
    terminal_available: Option<bool>,
}

struct Projects {
    remove: HashSet<String>,
    add: Vec<(ProjectWorkbench, Option<String>)>,
    change: HashMap<String, Project>,
    order: Option<Vec<String>>,
}

struct Project {
    project: Option<WorkbenchProject>,
    project_sessions: Option<Keyed<SessionDto>>,
    processes: Option<Keyed<Process>>,
    worktrees: Option<Keyed<Worktree>>,
    timers: Option<Keyed<Timer>>,
}

enum Keyed<T> {
    Replace(Vec<T>),
    Edit {
        remove: HashSet<String>,
        upsert: Vec<(T, Option<String>)>,
        order: Option<Vec<String>>,
    },
}

fn decode<T: DeserializeOwned>(value: serde_json::Value) -> Option<T> {
    serde_json::from_value(value).ok()
}

impl Changes {
    fn decode(snapshot: &WorkbenchSnapshot, changes: WorkbenchChanges) -> Option<Self> {
        Some(Self {
            projects: optional(changes.projects, |p| Projects::decode(snapshot, p))?,
            harnesses: optional(changes.harnesses, Keyed::decode)?,
            sidebar_state: optional(changes.sidebar_state, decode)?,
            terminal_available: changes.terminal_available,
        })
    }

    fn apply(self, snapshot: &mut WorkbenchSnapshot) {
        if let Some(projects) = self.projects {
            projects.apply(&mut snapshot.projects);
        }
        if let Some(harnesses) = self.harnesses {
            harnesses.apply(&mut snapshot.harnesses, |h| h.id.as_str());
        }
        if let Some(sidebar) = self.sidebar_state {
            snapshot.sidebar_state = sidebar;
        }
        if let Some(available) = self.terminal_available {
            snapshot.terminal_available = available;
        }
    }
}

fn project_id(pw: &ProjectWorkbench) -> &str {
    pw.project.project.id.as_str()
}

impl Projects {
    /// The server diffs whole snapshots: it changes only projects both sides hold and
    /// adds only new ones. Anything else means the held snapshot diverged.
    fn decode(snapshot: &WorkbenchSnapshot, patch: ProjectsPatch) -> Option<Self> {
        let remove: HashSet<String> = patch.remove.into_iter().collect();
        let mut kept: HashSet<&str> = snapshot
            .projects
            .iter()
            .map(project_id)
            .filter(|id| !remove.contains(*id))
            .collect();
        let mut change = HashMap::with_capacity(patch.change.len());
        for p in patch.change {
            if !kept.contains(p.id.as_str()) {
                return None;
            }
            let (id, project) = Project::decode(p)?;
            if change.insert(id, project).is_some() {
                return None;
            }
        }
        let mut add = Vec::with_capacity(patch.add.len());
        for placed in patch.add {
            let item: ProjectWorkbench = decode(placed.item)?;
            add.push((item, placed.after));
        }
        for (item, _) in &add {
            if !kept.insert(project_id(item)) {
                return None;
            }
        }
        Some(Self {
            remove,
            add,
            change,
            order: patch.order,
        })
    }

    fn apply(mut self, projects: &mut Vec<ProjectWorkbench>) {
        if !self.remove.is_empty() {
            projects.retain(|pw| !self.remove.contains(project_id(pw)));
        }
        if !self.change.is_empty() {
            for pw in projects.iter_mut() {
                if let Some(patch) = self.change.remove(project_id(pw)) {
                    patch.apply(pw);
                }
            }
        }
        for (item, after) in self.add {
            insert_after(projects, item, after.as_deref(), project_id);
        }
        if let Some(order) = self.order {
            reorder_by_key(projects, &order, project_id);
        }
    }
}

impl Project {
    fn decode(patch: ProjectPatch) -> Option<(String, Self)> {
        Some((
            patch.id,
            Self {
                project: optional(patch.project, decode)?,
                project_sessions: optional(patch.project_sessions, Keyed::decode)?,
                processes: optional(patch.processes, Keyed::decode)?,
                worktrees: optional(patch.worktrees, Keyed::decode)?,
                timers: optional(patch.timers, Keyed::decode)?,
            },
        ))
    }

    fn apply(self, pw: &mut ProjectWorkbench) {
        if let Some(project) = self.project {
            pw.project = project;
        }
        if let Some(p) = self.project_sessions {
            p.apply(&mut pw.project_sessions, |s| s.id.as_str());
        }
        if let Some(p) = self.processes {
            p.apply(&mut pw.processes, |p| p.id.as_str());
        }
        if let Some(p) = self.worktrees {
            p.apply(&mut pw.worktrees, |w| w.id.as_str());
        }
        if let Some(p) = self.timers {
            p.apply(&mut pw.timers, |t| t.id.as_str());
        }
    }
}

impl<T: DeserializeOwned> Keyed<T> {
    fn decode(patch: KeyedPatch) -> Option<Self> {
        if let Some(replace) = patch.replace {
            return replace
                .into_iter()
                .map(decode)
                .collect::<Option<_>>()
                .map(Self::Replace);
        }
        let upsert = patch
            .upsert
            .into_iter()
            .map(|placed| Some((decode(placed.item)?, placed.after)))
            .collect::<Option<_>>()?;
        Some(Self::Edit {
            remove: patch.remove.into_iter().collect(),
            upsert,
            order: patch.order,
        })
    }
}

impl<T> Keyed<T> {
    fn apply(self, items: &mut Vec<T>, key: impl Fn(&T) -> &str) {
        let (remove, upsert, order) = match self {
            Self::Replace(next) => {
                *items = next;
                return;
            }
            Self::Edit {
                remove,
                upsert,
                order,
            } => (remove, upsert, order),
        };
        if !remove.is_empty() {
            items.retain(|it| !remove.contains(key(it)));
        }
        for (item, after) in upsert {
            if let Some(idx) = items.iter().position(|it| key(it) == key(&item)) {
                items[idx] = item;
            } else {
                insert_after(items, item, after.as_deref(), &key);
            }
        }
        if let Some(order) = order {
            reorder_by_key(items, &order, key);
        }
    }
}

fn insert_after<T>(items: &mut Vec<T>, item: T, after: Option<&str>, key: impl Fn(&T) -> &str) {
    let idx = after
        .and_then(|target| items.iter().position(|it| key(it) == target))
        .map_or(0, |pos| pos + 1);
    items.insert(idx, item);
}

/// Keep only the listed items, in the listed order, as `workbenchPatch.ts` does.
fn reorder_by_key<T>(items: &mut Vec<T>, order: &[String], key: impl Fn(&T) -> &str) {
    let mut by_key: HashMap<String, T> = items
        .drain(..)
        .map(|it| (key(&it).to_owned(), it))
        .collect();
    items.extend(order.iter().filter_map(|id| by_key.remove(id)));
}

// An absent change is fine. A present change that cannot decode invalidates the patch.
fn optional<T, U>(value: Option<T>, parse: impl FnOnce(T) -> Option<U>) -> Option<Option<U>> {
    match value {
        Some(change) => parse(change).map(Some),
        None => Some(None),
    }
}
