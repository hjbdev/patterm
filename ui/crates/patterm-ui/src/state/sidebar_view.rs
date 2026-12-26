//! What the agent list shows and how it groups: the choices kept on this device, the status
//! each family is grouped under, and the agents bots started.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use patterm_protocol::projects::ProjectKind;
use patterm_protocol::workbench::WorkbenchSnapshot;
use serde_json::{Value, json};

use super::palette::ListGroup;
use super::{AppState, SessionEntry};

// The names the Vue client saved them under.
const VIEW_KEY: &str = "patterm.sidebar.view";
const SNOOZED_KEY: &str = "patterm.showSnoozed.v1";
const BOT_AGENTS_KEY: &str = "patterm.showBotAgents.v1";

/// A family's status group once it has lasted a moment, so output blips don't bounce the
/// family between groups.
pub struct SettledStatus {
    shown: ListGroup,
    shown_at: f64,
    next: Option<(ListGroup, f64)>,
}

impl SettledStatus {
    const MINIMUM_S: f64 = 2.0;

    fn new(shown: ListGroup) -> Self {
        Self {
            shown,
            shown_at: f64::NEG_INFINITY,
            next: None,
        }
    }

    /// Takes the live status. Returns when to look again if a change is still settling.
    fn follow(&mut self, live: ListGroup, now: f64) -> Option<f64> {
        if live == self.shown {
            self.next = None;
            return None;
        }
        let since = self.next.filter(|(next, _)| *next == live).map_or(now, |(_, since)| since);
        let delay = if live == ListGroup::Working { 1.5 } else { 2.5 };
        let due = (since + delay).max(self.shown_at + Self::MINIMUM_S);
        // Needing the user shows at once.
        if live == ListGroup::NeedsYou || due <= now {
            *self = Self {
                shown_at: now,
                ..Self::new(live)
            };
            return None;
        }
        self.next = Some((live, since));
        Some(due)
    }
}

/// The agents bots started, and everything those agents started in turn, in any project. They
/// are found through their parent's process, which leads to one in a bot's own project.
pub(super) fn bot_started(snapshot: &WorkbenchSnapshot) -> HashSet<String> {
    let mut sessions = HashSet::new();
    let mut processes: HashSet<&str> = HashSet::new();
    let (bots, others): (Vec<_>, Vec<_>) = snapshot.projects.iter().partition(|project| {
        matches!(
            project.project.project.kind,
            ProjectKind::Bots | ProjectKind::Assistant
        )
    });
    processes.extend(
        bots.iter()
            .flat_map(|p| &p.project_sessions)
            .filter_map(|s| s.process_id.as_deref()),
    );
    loop {
        let before = (sessions.len(), processes.len());
        for project in &others {
            for s in &project.project_sessions {
                if s.parent_process_id.as_deref().is_some_and(|parent| processes.contains(parent)) {
                    sessions.insert(s.id.clone());
                    processes.extend(s.process_id.as_deref());
                }
            }
            for p in &project.processes {
                if p.parent_process_id.as_deref().is_some_and(|parent| processes.contains(parent)) {
                    processes.insert(&p.id);
                }
            }
        }
        if before == (sessions.len(), processes.len()) {
            return sessions;
        }
    }
}

impl AppState {
    /// Sessions no agent list shows: those closing, agents bots started while hidden, and the
    /// agent of an automation that belongs to no project.
    pub(crate) fn unlisted_sessions(&self) -> HashSet<String> {
        let mut hidden = self.closing_sessions();
        hidden.extend(self.workspace_run.clone());
        if !self.nav.sidebar.show_bot_agents {
            hidden.extend(self.nav.sidebar.bot_started.iter().cloned());
        }
        hidden
    }

    /// Every shown project's agents, as Threads lists them.
    pub fn threads_scope(&self) -> Vec<&SessionEntry> {
        let hidden = self.unlisted_sessions();
        self.sessions
            .iter()
            .filter(|sess| {
                !hidden.contains(&sess.id)
                    && !self.project_snoozed(&sess.project_id)
                    && self.project_shown_in_threads(&sess.project_id)
            })
            .collect()
    }

    /// The status group a family belongs in: its settled one once there is one.
    pub(super) fn family_group(&self, scope: &[&SessionEntry], root: &SessionEntry) -> ListGroup {
        match self.nav.sidebar.settled.get(&root.id) {
            Some(settled) => settled.shown,
            None => Self::live_family_group(scope, root),
        }
    }

    fn live_family_group(scope: &[&SessionEntry], root: &SessionEntry) -> ListGroup {
        if Self::family_waiting(scope, root) {
            ListGroup::NeedsYou
        } else if Self::family_working(scope, root) {
            ListGroup::Working
        } else {
            ListGroup::Idle
        }
    }

    /// Follows each family's status while the list groups by it.
    pub(super) fn sidebar_status_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        if !self.nav.sidebar.group_by_status {
            self.nav.sidebar.settled.clear();
            return false;
        }
        let mut settled = std::mem::take(&mut self.nav.sidebar.settled);
        let hidden = self.unlisted_sessions();
        let scope: Vec<&SessionEntry> =
            self.sessions.iter().filter(|s| !hidden.contains(&s.id)).collect();
        let live: HashMap<&str, ListGroup> = Self::family_roots(&scope)
            .into_iter()
            .map(|root| (root.id.as_str(), Self::live_family_group(&scope, root)))
            .collect();
        settled.retain(|id, _| live.contains_key(id.as_str()));
        let mut changed = false;
        let mut again: Option<f64> = None;
        for (id, group) in live {
            let entry = settled.entry(id.to_owned()).or_insert_with(|| SettledStatus::new(group));
            let before = entry.shown;
            if let Some(due) = entry.follow(group, now) {
                again = Some(again.map_or(due, |at| at.min(due)));
            }
            changed |= entry.shown != before;
        }
        self.nav.sidebar.settled = settled;
        if let Some(at) = again {
            tx.wake_after(Duration::from_secs_f64((at - now).max(0.01)));
        }
        if changed {
            tx.animated();
        }
        changed
    }

    pub(super) fn load_sidebar_view(&mut self) {
        let stored = self
            .stored_choice(VIEW_KEY)
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or_default();
        let snoozed = self.stored_choice(SNOOZED_KEY);
        let bot_agents = self.stored_choice(BOT_AGENTS_KEY);
        let view = &mut self.nav.sidebar;
        for (name, option) in [
            ("groupByStatus", &mut view.group_by_status),
            ("groupByDay", &mut view.group_by_day),
            ("groupByProject", &mut view.group_by_project),
            ("sortByActivity", &mut view.sort_by_activity),
            ("hideWorking", &mut view.hide_working),
        ] {
            if let Some(on) = stored[name].as_bool() {
                *option = on;
            }
        }
        // One grouping at a time.
        view.group_by_status &= !view.group_by_day;
        view.show_snoozed = snoozed.as_deref() == Some("true");
        view.show_bot_agents = bot_agents.as_deref() != Some("false");
    }

    pub(super) fn save_sidebar_view(&self) {
        let view = &self.nav.sidebar;
        let choices = json!({
            "groupByStatus": view.group_by_status,
            "groupByDay": view.group_by_day,
            "groupByProject": view.group_by_project,
            "sortByActivity": view.sort_by_activity,
            "hideWorking": view.hide_working,
        });
        self.store_choice(VIEW_KEY, &choices.to_string());
        self.store_choice(SNOOZED_KEY, &view.show_snoozed.to_string());
        self.store_choice(BOT_AGENTS_KEY, &view.show_bot_agents.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_moves_an_agent_only_once_it_lasts() {
        let mut status = SettledStatus::new(ListGroup::Idle);
        // A blip of output leaves it where it was.
        assert_eq!(status.follow(ListGroup::Working, 10.0), Some(11.5));
        assert_eq!(status.follow(ListGroup::Idle, 11.0), None);
        assert_eq!(status.follow(ListGroup::Working, 12.0), Some(13.5));
        assert_eq!(status.shown, ListGroup::Idle);
        assert_eq!(status.follow(ListGroup::Working, 13.5), None);
        assert_eq!(status.shown, ListGroup::Working);
        // Needing the user shows at once.
        assert_eq!(status.follow(ListGroup::NeedsYou, 13.6), None);
        assert_eq!(status.shown, ListGroup::NeedsYou);
        assert_eq!(status.follow(ListGroup::Working, 13.7), Some(15.6));
    }
}
