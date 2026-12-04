//! The workbench snapshot clients load, and the versioned patches that keep
//! it current. Each rebuild compares against the last snapshot sent, so a
//! change nobody announced still reaches clients with the next one.

mod patch;
mod sessions;

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use laravel::container::Inject;
use laravel::event::Event;
use laravel::time::{SignedDuration, Timestamp};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::settings::SidebarState;
use patterm_protocol::socket::ServerEvent;
use patterm_protocol::timers::Timer;
use patterm_protocol::workbench::{
    ProjectWorkbench, WorkbenchChanges, WorkbenchPatch, WorkbenchProject, WorkbenchRead,
    WorkbenchRecord, WorkbenchRecordQuery, WorkbenchSince, WorkbenchSnapshot,
};
use patterm_protocol::worktrees::Worktree;
use serde_json::Value;
use tokio::sync::{Mutex, Notify};
use tokio::time::Instant;

use crate::events::DataChanged;
use crate::socket::Sockets;
use crate::terminals::Terminals;
use crate::timers::Timers;
use crate::{processes, projects};

/// Changes within this window share one rebuild...
const DEBOUNCE: Duration = Duration::from_millis(16);
/// ...but a steady stream of them still publishes this often.
const MAX_DELAY: Duration = Duration::from_millis(100);
/// Patches kept for clients that reconnect or catch up.
const HISTORY: usize = 64;
/// Processes that ended longer ago than this leave the snapshot.
const HISTORY_WINDOW: SignedDuration = SignedDuration::from_hours(24);

pub struct Workbench {
    epoch: String,
    state: Mutex<State>,
    invalidated: Notify,
}

#[derive(Default)]
struct State {
    /// The snapshot last sent, typed and as compared.
    current: Option<(WorkbenchSnapshot, Value)>,
    version: u64,
    history: VecDeque<WorkbenchPatch>,
    /// A change arrived that the current snapshot may not show.
    dirty: bool,
    /// A rebuild is waiting out its burst. Separate from `dirty`, which a
    /// failed rebuild leaves set.
    scheduled: bool,
    /// What paired hosts read (`workbench.read`): this host's own projects,
    /// as `{ projects }`, versioned on their own.
    local: Option<Value>,
    local_version: u64,
    local_history: VecDeque<WorkbenchPatch>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self {
            epoch: laravel::str::uuid().to_string(),
            state: Mutex::default(),
            invalidated: Notify::new(),
        }
    }
}

impl Workbench {
    /// Marks the workbench changed. The first change of a burst starts a
    /// rebuild shortly after; later ones in the burst put it off, up to
    /// `MAX_DELAY`, so a burst publishes one patch.
    pub async fn invalidate(workbench: Inject<Self>) {
        let pending = {
            let mut state = workbench.state.lock().await;
            state.dirty = true;
            std::mem::replace(&mut state.scheduled, true)
        };
        if pending {
            workbench.invalidated.notify_one();
            return;
        }
        laravel::task::spawn(async move {
            let first = Instant::now();
            loop {
                let wait =
                    DEBOUNCE.min((first + MAX_DELAY).saturating_duration_since(Instant::now()));
                tokio::select! {
                    () = workbench.invalidated.notified() => {}
                    () = tokio::time::sleep(wait) => break,
                }
            }
            // A change from here on schedules the next rebuild.
            workbench.state.lock().await.scheduled = false;
            if let Err(error) = workbench.flush().await {
                tracing::warn!(%error, "the workbench could not be rebuilt");
            }
        });
    }

    /// What a client holding `since` lacks. Pending changes publish first,
    /// so this answer and the patches other clients get agree.
    pub async fn read(&self, since: WorkbenchSince) -> laravel::Result<WorkbenchRead> {
        self.flush().await?;
        let state = self.state.lock().await;
        let (epoch, version) = (self.epoch.clone(), state.version);
        if since.epoch.as_deref() == Some(&self.epoch)
            && let Some(held) = since.version
        {
            if held == version {
                return Ok(WorkbenchRead::Current {
                    epoch,
                    version,
                    current: true,
                });
            }
            if let Some(first) = state.history.iter().position(|patch| patch.from == held) {
                return Ok(WorkbenchRead::Patches {
                    epoch,
                    version,
                    patches: state.history.range(first..).cloned().collect(),
                });
            }
        }
        let Some((snapshot, _)) = state.current.clone() else {
            return Err(not_built());
        };
        Ok(WorkbenchRead::Snapshot {
            snapshot,
            epoch,
            version,
        })
    }

    /// The workbench as clients have it, once pending changes publish.
    pub async fn current(&self) -> laravel::Result<WorkbenchSnapshot> {
        self.flush().await?;
        let state = self.state.lock().await;
        state
            .current
            .as_ref()
            .map(|(snapshot, _)| snapshot.clone())
            .ok_or_else(not_built)
    }

    /// Rebuilds when a change is pending or nothing was built yet, and
    /// sends any difference to every client.
    async fn flush(&self) -> laravel::Result<()> {
        let mut state = self.state.lock().await;
        if state.current.is_some() && !state.dirty {
            return Ok(());
        }
        // Stays dirty if the build fails, so the next read tries again.
        let local = self.build().await?;
        let peers = laravel::resolve::<crate::pairing::Peers>().await?;
        let announce = self.publish_local(&mut state, &local)?;
        let snapshot = crate::relay::workbench::merge(&peers, local).await?;
        state.dirty = false;
        if announce {
            crate::relay::workbench::announce(&peers);
        }
        let json = serde_json::to_value(&snapshot)?;
        let changes = state
            .current
            .as_ref()
            .and_then(|(_, previous)| patch::diff(previous, &json));
        state.current = Some((snapshot, json));
        let Some(changes) = changes else {
            return Ok(());
        };
        let patch = WorkbenchPatch {
            epoch: self.epoch.clone(),
            from: state.version,
            to: state.version + 1,
            changes,
        };
        state.version = patch.to;
        if state.history.len() == HISTORY {
            state.history.pop_front();
        }
        state.history.push_back(patch.clone());
        laravel::resolve::<Sockets>()
            .await?
            .broadcast(&ServerEvent::WorkbenchPatch(Box::new(patch)));
        Ok(())
    }

    /// Versions this host's own projects for paired hosts. True when they
    /// changed since the last version.
    fn publish_local(&self, state: &mut State, local: &WorkbenchSnapshot) -> laravel::Result<bool> {
        let json = serde_json::json!({ "projects": serde_json::to_value(&local.projects)? });
        let changes = state
            .local
            .as_ref()
            .and_then(|previous| patch::diff(previous, &json))
            .and_then(|changes| changes.projects);
        let first = state.local.is_none();
        state.local = Some(json);
        let Some(projects) = changes else {
            return Ok(first);
        };
        let patch = WorkbenchPatch {
            epoch: self.epoch.clone(),
            from: state.local_version,
            to: state.local_version + 1,
            changes: WorkbenchChanges {
                projects: Some(projects),
                ..WorkbenchChanges::default()
            },
        };
        state.local_version = patch.to;
        if state.local_history.len() == HISTORY {
            state.local_history.pop_front();
        }
        state.local_history.push_back(patch);
        Ok(true)
    }

    /// `workbench.read` for a paired host: this host's own projects since
    /// the version it holds, as `current`, `patches`, or a versioned full
    /// snapshot `{ epoch, version, projects }`.
    pub async fn read_local(&self, since: Option<(String, u64)>) -> laravel::Result<Value> {
        self.flush().await?;
        let state = self.state.lock().await;
        let (epoch, version) = (self.epoch.clone(), state.local_version);
        if let Some((held_epoch, held)) = since
            && held_epoch == self.epoch
        {
            if held == version {
                return Ok(
                    serde_json::json!({ "epoch": epoch, "version": version, "current": true }),
                );
            }
            if let Some(first) = state
                .local_history
                .iter()
                .position(|patch| patch.from == held)
            {
                let patches: Vec<&WorkbenchPatch> = state.local_history.range(first..).collect();
                return Ok(
                    serde_json::json!({ "epoch": epoch, "version": version, "patches": patches }),
                );
            }
        }
        let Some(local) = &state.local else {
            return Err(not_built());
        };
        Ok(serde_json::json!({ "epoch": epoch, "version": version, "projects": local["projects"] }))
    }

    async fn build(&self) -> laravel::Result<WorkbenchSnapshot> {
        let since = crate::time::iso(Timestamp::now().saturating_sub(HISTORY_WINDOW)?);
        let revisions = projects::context_revisions().await?;
        let mut worktrees = HashMap::<String, Vec<Worktree>>::new();
        for row in crate::worktrees::list_all().await? {
            worktrees
                .entry(row.project_id.clone())
                .or_default()
                .push(row.into());
        }
        let mut timers = HashMap::<String, Vec<Timer>>::new();
        for timer in laravel::resolve::<Timers>().await?.list() {
            let Some(owner) = &timer.owner_process_id else {
                continue;
            };
            if let Some(project_id) = processes::project_of(owner).await? {
                timers.entry(project_id).or_default().push(timer);
            }
        }
        let mut workbench = Vec::new();
        for project in projects::list().await? {
            let project_sessions = sessions::for_workbench(&project.id, &since).await?;
            workbench.push(ProjectWorkbench {
                worktrees: worktrees.remove(&project.id).unwrap_or_default(),
                timers: timers.remove(&project.id).unwrap_or_default(),
                processes: processes::for_workbench(&project.id, &since).await?,
                project: WorkbenchProject {
                    context_revision: revisions.get(&project.id).copied().unwrap_or_default(),
                    project,
                    remotes: Vec::new(),
                },
                project_sessions,
            });
        }
        Ok(WorkbenchSnapshot {
            projects: workbench,
            harnesses: crate::harnesses::list().await?,
            sidebar_state: crate::settings::read::<SidebarState>().await?,
            terminal_available: laravel::resolve::<Terminals>().await?.available(),
        })
    }
}

/// A process whether or not the snapshot still lists it.
pub async fn record(query: WorkbenchRecordQuery) -> laravel::Result<WorkbenchRecord> {
    let process = match &query.process_id {
        Some(process_id) => processes::in_project(&query.project_id, process_id).await?,
        None => None,
    };
    let session = sessions::record(
        &query.project_id,
        query.session_id.as_deref(),
        query.process_id.as_deref(),
    )
    .await?;
    Ok(WorkbenchRecord { session, process })
}

/// Context writes bump a project's revision, which clients read from the
/// workbench, so they rebuild it too.
pub async fn invalidate_on_change(event: Event<DataChanged>, workbench: Inject<Workbench>) {
    if event
        .topics
        .iter()
        .any(|topic| matches!(topic, ChangeTopic::Workbench | ChangeTopic::Context))
    {
        Workbench::invalidate(workbench).await;
    }
}

fn not_built() -> laravel::Error {
    laravel::abort_with(
        laravel::http::StatusCode::SERVICE_UNAVAILABLE,
        "The workbench is not built yet",
    )
}
