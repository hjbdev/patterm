use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::http::StatusCode;
use tokio::sync::Notify;

use crate::error::{AppError, AppResult};

/// Keeps launches out of a project while it's being removed. A launch holds
/// an [`Entry`] for its whole start; removal closes the fence and waits for
/// the launches already inside, so none registers a process after removal
/// has listed what to stop. Cheap to clone; clones share the fence.
#[derive(Clone, Debug, Default)]
pub struct LaunchFence(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    projects: Mutex<HashMap<String, Gate>>,
    left: Notify,
}

#[derive(Debug, Default)]
struct Gate {
    closed: bool,
    inside: usize,
}

/// A launch inside the fence, until dropped.
#[must_use]
pub struct Entry {
    fence: LaunchFence,
    project_id: String,
}

/// A closed fence, opened again when dropped.
#[must_use]
pub struct Closed {
    fence: LaunchFence,
    project_id: String,
}

impl LaunchFence {
    pub fn enter(&self, project_id: &str) -> AppResult<Entry> {
        let mut projects = self.projects();
        let gate = projects.entry(project_id.to_owned()).or_default();
        if gate.closed {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "This project is being removed.",
            ));
        }
        gate.inside += 1;
        Ok(Entry {
            fence: self.clone(),
            project_id: project_id.to_owned(),
        })
    }

    /// Closes the fence, then waits until no launch is inside it.
    pub async fn close(&self, project_id: &str) -> AppResult<Closed> {
        {
            let mut projects = self.projects();
            let gate = projects.entry(project_id.to_owned()).or_default();
            if gate.closed {
                return Err(AppError::http(
                    StatusCode::CONFLICT,
                    "This project is already being removed.",
                ));
            }
            gate.closed = true;
        }
        let closed = Closed {
            fence: self.clone(),
            project_id: project_id.to_owned(),
        };
        loop {
            let left = self.0.left.notified();
            if self
                .projects()
                .get(project_id)
                .is_none_or(|gate| gate.inside == 0)
            {
                return Ok(closed);
            }
            left.await;
        }
    }

    fn projects(&self) -> MutexGuard<'_, HashMap<String, Gate>> {
        self.0
            .projects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets a gate that is open and empty.
    fn update(&self, project_id: &str, change: impl FnOnce(&mut Gate)) {
        let mut projects = self.projects();
        if let Some(gate) = projects.get_mut(project_id) {
            change(gate);
            if !gate.closed && gate.inside == 0 {
                projects.remove(project_id);
            }
        }
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.fence.update(&self.project_id, |gate| gate.inside -= 1);
        self.fence.0.left.notify_waiters();
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        self.fence
            .update(&self.project_id, |gate| gate.closed = false);
    }
}
