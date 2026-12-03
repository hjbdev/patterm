//! The workbench snapshot: the owner's projects for now. Later milestones
//! add their sessions, processes, worktrees and timers.

use std::sync::atomic::{AtomicU64, Ordering};

use laravel::container::Inject;
use laravel::event::Event;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::settings::SidebarState;
use patterm_protocol::workbench::{ProjectWorkbench, WorkbenchSnapshot};

use crate::events::DataChanged;

#[derive(Debug)]
pub struct Workbench {
    epoch: String,
    version: AtomicU64,
}

impl Default for Workbench {
    fn default() -> Self {
        Self {
            epoch: laravel::str::uuid().to_string(),
            version: AtomicU64::new(0),
        }
    }
}

impl Workbench {
    pub async fn snapshot(&self) -> laravel::Result<WorkbenchSnapshot> {
        // Read the version first, so a change that lands while reading shows
        // as a newer version and the client reads again.
        let version = self.version.load(Ordering::Acquire);
        let projects = crate::projects::list()
            .await?
            .into_iter()
            .map(|project| ProjectWorkbench { project })
            .collect();
        Ok(WorkbenchSnapshot {
            epoch: self.epoch.clone(),
            version,
            projects,
            sidebar_state: crate::settings::read::<SidebarState>().await?,
        })
    }
}

/// Counts workbench changes. Registered before the socket's listener, so a
/// client that refreshes on hearing of a change reads the new version.
pub async fn count_changes(event: Event<DataChanged>, workbench: Inject<Workbench>) {
    if event.topics.contains(&ChangeTopic::Workbench) {
        workbench.version.fetch_add(1, Ordering::AcqRel);
    }
}
