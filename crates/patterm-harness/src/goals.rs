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
pub struct Marker {
    id: String,
    at: String,
    text: String,
    level: NoticeLevel,
}

impl GoalLog {
    pub fn known(&self) -> bool {
        self.goal.is_some()
    }

    pub fn goal(&self) -> Option<&Goal> {
        self.goal.as_ref().and_then(Option::as_ref)
    }

    pub fn markers(&self) -> &[Marker] {
        &self.markers
    }

    /// Records the goal. A `quiet` observation is state read on demand, such
    /// as after a reconnect, which is not a change anyone saw happen.
    pub fn observe(&mut self, goal: Option<Goal>, quiet: bool) {
        self.observe_at(goal, None, quiet);
    }

    /// Records the goal at an explicit timestamp when replaying historical rows.
    pub fn observe_at(&mut self, goal: Option<Goal>, at: Option<String>, quiet: bool) {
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
            at: at.unwrap_or_else(now_iso),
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
        let len = rows.len();
        place_with(rows, len, &self.markers)
    }
}

/// Places goal markers among borrowed chronological rows.
pub fn place_markers(rows: &[Message], markers: &[Marker]) -> Vec<Message> {
    if markers.is_empty() {
        return rows.to_vec();
    }
    place_with(rows.iter().cloned(), rows.len(), markers)
}

fn place_with<I>(rows: I, row_count: usize, markers: &[Marker]) -> Vec<Message>
where
    I: IntoIterator<Item = Message>,
{
    let mut pending: Vec<&Marker> = markers.iter().collect();
    pending.sort_by(|left, right| {
        match (timestamp_ms(&left.at), timestamp_ms(&right.at)) {
            (Some(a), Some(b)) => a.cmp(&b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| left.at.cmp(&right.at))
    });
    let mut pending = pending.into_iter().peekable();
    let mut placed = Vec::with_capacity(row_count + markers.len());
    for row in rows {
        if let Some(time) = row.created_at.as_deref().and_then(timestamp_ms) {
            while let Some(marker) =
                pending.next_if(|marker| timestamp_ms(&marker.at).is_some_and(|at| at < time))
            {
                placed.push(marker.row());
            }
        }
        placed.push(row);
    }
    placed.extend(pending.map(Marker::row));
    placed
}

fn timestamp_ms(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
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
