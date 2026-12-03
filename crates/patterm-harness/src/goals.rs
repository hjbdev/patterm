//! Transcript markers for native goal changes. The goal itself stays native;
//! the markers are Patterm's, kept for the life of the projection and placed
//! among a snapshot's rows by time.

use crate::projection::{Goal, GoalStatus, Message, NoticeLevel, now_iso};

const MARKER_LIMIT: usize = 30;

#[derive(Debug, Default)]
pub struct GoalLog {
    // None until a read or notification says, which is not the same as no goal.
    goal: Option<Option<Goal>>,
    markers: Vec<Marker>,
    sequence: u64,
}

#[derive(Debug, Clone)]
struct Marker {
    id: String,
    at: String,
    text: String,
    level: NoticeLevel,
}

impl GoalLog {
    pub fn known(&self) -> bool {
        self.goal.is_some()
    }

    /// Records the goal. A `quiet` observation is state read on demand, such
    /// as after a reconnect, which is not a change anyone saw happen.
    pub fn observe(&mut self, goal: Option<Goal>, quiet: bool) {
        let previous = self.goal.replace(goal.clone());
        self.sequence += 1;
        let known = previous.is_some();
        if quiet || (!known && goal.is_none()) {
            return;
        }
        let Some((text, level)) = transition(previous.flatten().as_ref(), goal.as_ref()) else {
            return;
        };
        self.sequence += 1;
        self.markers.push(Marker {
            id: format!("patterm_goal_{}", self.sequence),
            at: now_iso(),
            text,
            level,
        });
        if self.markers.len() > MARKER_LIMIT {
            self.markers.remove(0);
        }
    }

    /// Places the markers among chronological rows: before the first row
    /// that began after them. Rows without a time keep their place; markers
    /// newer than every row go last.
    pub fn place(&self, rows: Vec<Message>) -> Vec<Message> {
        if self.markers.is_empty() {
            return rows;
        }
        let mut pending = self.markers.clone();
        pending.sort_by(|left, right| left.at.cmp(&right.at));
        let mut pending = pending.into_iter().peekable();
        let mut placed = Vec::with_capacity(rows.len() + self.markers.len());
        for row in rows {
            if let Some(time) = row.created_at.as_deref() {
                while let Some(marker) = pending.next_if(|marker| marker.at.as_str() < time) {
                    placed.push(marker.row());
                }
            }
            placed.push(row);
        }
        placed.extend(pending.map(|marker| marker.row()));
        placed
    }
}

impl Marker {
    fn row(&self) -> Message {
        Message {
            title: Some("goal".into()),
            created_at: Some(self.at.clone()),
            completed_at: Some(self.at.clone()),
            ..Message::notice(self.id.clone(), self.level, self.text.clone())
        }
    }
}

/// The marker a change from `previous` to `next` adds, or None when nothing
/// a reader would notice changed.
fn transition(previous: Option<&Goal>, next: Option<&Goal>) -> Option<(String, NoticeLevel)> {
    let info = |text: String| Some((text, NoticeLevel::Info));
    let Some(next) = next else {
        return previous.and_then(|_| info("Goal cleared".into()));
    };
    let because = next
        .reason
        .as_deref()
        .map(|reason| format!(": {reason}"))
        .unwrap_or_default();
    let Some(previous) = previous.filter(|previous| previous.objective == next.objective) else {
        return info(format!("Goal set: {}", next.objective));
    };
    if previous.status == next.status {
        // A new verdict while the goal stays active is a check that found it
        // unmet.
        return (next.status == GoalStatus::Active
            && next.reason.is_some()
            && next.reason != previous.reason)
            .then(|| (format!("Not yet{because}"), NoticeLevel::Info));
    }
    match next.status {
        GoalStatus::Complete => info(format!("Goal met{because}")),
        GoalStatus::Failed => Some((format!("Goal failed{because}"), NoticeLevel::Error)),
        GoalStatus::Paused => info(format!("Goal paused{because}")),
        GoalStatus::Blocked => info(format!("Goal blocked{because}")),
        GoalStatus::Limited => info(format!("Goal stopped at a limit{because}")),
        GoalStatus::Active => info("Goal resumed".into()),
    }
}
