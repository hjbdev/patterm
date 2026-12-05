//! The live window and older pages. A snapshot carries the newest page of
//! main rows, at most 200 and about 1 MiB, starting at a prompt where it
//! can, with the subagent rows nested under it. Rows are only appended or
//! replaced in place and trimmed from the front, so a cursor, the host's id
//! and a row's index counted from the session start, keeps naming the same
//! row; one from an earlier host fails instead.

use super::{AcpProjection, StaleCursor};
use crate::projection::{Message, OlderPage, Role};

const PAGE_MESSAGES: usize = 200;
const PAGE_BYTES: usize = 1024 * 1024;

impl AcpProjection {
    pub(super) fn live_window(&mut self) -> (Vec<Message>, Option<String>) {
        // The floor goes once its prompt has left the transcript.
        if let Some(floor) = &self.floor
            && self.transcript.get(floor).is_none()
        {
            self.floor = None;
        }
        let main: Vec<&Message> = self.main_rows().collect();
        let mut start = page_start(&main, main.len(), None);
        let mut spliced = false;
        if let Some(floor_id) = &self.floor
            && let Some(floor) = main.iter().position(|row| row.id == *floor_id)
            && floor < start
        {
            start = page_start(&main, main.len(), Some(floor));
            spliced = floor < start;
        }
        if !spliced {
            start = snap_to_prompt(&main, start, main.len());
        }
        let cursor = self.cursor(start);
        (self.with_children(&main[start..]), cursor)
    }

    pub(super) fn older_page(&self, cursor: &str) -> Result<OlderPage, StaleCursor> {
        let (host, index) = cursor.rsplit_once(':').ok_or(StaleCursor)?;
        let global: usize = index.parse().map_err(|_| StaleCursor)?;
        let main: Vec<&Message> = self.main_rows().collect();
        let end = global.checked_sub(self.dropped).ok_or(StaleCursor)?;
        if host != self.host_id.to_string() || end < 1 || end > main.len() {
            return Err(StaleCursor);
        }
        let start = snap_to_prompt(&main, page_start(&main, end, None), end);
        Ok(OlderPage {
            messages: self.with_children(&main[start..end]),
            cursor: self.cursor(start),
            archived_messages: Vec::new(),
        })
    }

    fn cursor(&self, start: usize) -> Option<String> {
        (start > 0).then(|| format!("{}:{}", self.host_id, start + self.dropped))
    }

    // A page's rows, then the subagent rows nested under them.
    fn with_children(&self, page: &[&Message]) -> Vec<Message> {
        let ids: std::collections::HashSet<&str> = page.iter().map(|row| row.id.as_str()).collect();
        let children = self.transcript.messages().iter().filter(|row| {
            row.parent_id
                .as_deref()
                .is_some_and(|parent| ids.contains(parent))
        });
        page.iter().copied().chain(children).cloned().collect()
    }
}

// The first row of the page ending at `end`: at most a page of rows within
// the byte budget, never before `floor`. The newest row always fits.
fn page_start(rows: &[&Message], end: usize, floor: Option<usize>) -> usize {
    let floor = floor.unwrap_or_else(|| end.saturating_sub(PAGE_MESSAGES));
    let (mut start, mut bytes) = (end, 2);
    while start > floor {
        let size = serde_json::to_string(rows[start - 1]).map_or(0, |text| text.len())
            + usize::from(start != end);
        if start < end && bytes + size > PAGE_BYTES {
            break;
        }
        bytes += size;
        start -= 1;
    }
    start
}

// A page that would open mid-turn starts at the next prompt instead.
fn snap_to_prompt(rows: &[&Message], start: usize, end: usize) -> usize {
    if start == 0 || rows.get(start).is_some_and(|row| row.role == Role::User) {
        return start;
    }
    (start + 1..end)
        .find(|&index| rows[index].role == Role::User)
        .unwrap_or(start)
}
