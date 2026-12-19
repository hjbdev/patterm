//! Content search on the palette's first page: agents and saved conversations found by
//! what was said in them (`GET /api/search`), listed after the commands that match.

use patterm_protocol::search::{SearchResponse, SearchResult};
use serde_json::Value;

use super::{PaletteAction, PaletteGlyph, PalettePage, PaletteRow, PaletteSection};
use crate::net::NetCommand;
use crate::state::context::ProjectPageKind;
use crate::state::{AppState, ConnState, Tab, url_encode_component};

/// Prefix for this module's request IDs on the shared `RpcReply` channel.
pub const PALETTE_SEARCH_ID: &str = "palette_search:";

const MIN_CHARS: usize = 2;
const PAUSE_SECS: f64 = 0.2;
/// Rows shown. More are asked for, because an agent that has ended has nothing to open.
const SHOWN: usize = 8;
const ASKED: usize = 24;

/// One search runs at a time, so a burst of typing can't queue a search per pause.
#[derive(Default)]
pub(super) struct PaletteSearch {
    /// The text results are wanted for; empty when there's nothing to search.
    text: String,
    /// When the pause after the last keystroke ends.
    due_at: Option<f64>,
    running: Option<String>,
    results: Vec<SearchResult>,
    failed: bool,
    seq: u64,
}

impl PaletteSearch {
    /// Forgets the search. A reply still on its way is ignored.
    pub(super) fn reset(&mut self) {
        *self = Self {
            seq: self.seq.wrapping_add(1),
            ..Self::default()
        };
    }
}

impl AppState {
    pub(crate) fn palette_search_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let palette = &self.nav.palette;
        if !palette.open || *palette.page() != PalettePage::Root {
            return false;
        }
        let typed = palette.query.text.trim();
        let text = if self.conn == ConnState::Live && typed.chars().count() >= MIN_CHARS {
            typed.to_owned()
        } else {
            String::new()
        };
        let search = &mut self.nav.palette.search;
        let changed = text != search.text;
        if changed {
            if text.is_empty() {
                search.reset();
                self.clamp_palette_highlight();
                return true;
            }
            search.text = text;
            search.results.clear();
            search.due_at = Some(now + PAUSE_SECS);
        }
        let Some(at) = search.due_at else {
            return false;
        };
        if now < at {
            tx.wake_after(std::time::Duration::from_secs_f64((at - now).max(0.01)));
            return changed;
        }
        search.due_at = None;
        // Otherwise the running search's reply starts this one.
        if search.running.is_none() {
            self.send_palette_search();
        }
        true
    }

    fn send_palette_search(&mut self) {
        let Some(net) = self.net.clone() else { return };
        let search = &mut self.nav.palette.search;
        search.seq = search.seq.wrapping_add(1);
        search.running = Some(search.text.clone());
        net.send(NetCommand::HttpGet {
            id: format!("{PALETTE_SEARCH_ID}{}", search.seq),
            path: format!(
                "/api/search?query={}&kinds=session,conversation,conversation_message&limit={ASKED}",
                url_encode_component(&search.text)
            ),
        });
    }

    pub(crate) fn palette_search_on_reply(&mut self, id: &str, ok: bool, result: Option<Value>) {
        let search = &mut self.nav.palette.search;
        if id.strip_prefix(PALETTE_SEARCH_ID).and_then(|n| n.parse().ok()) != Some(search.seq) {
            return;
        }
        if search.running.take().as_ref() != Some(&search.text) {
            if search.due_at.is_none() {
                self.send_palette_search();
            }
            return;
        }
        let found = result
            .filter(|_| ok)
            .and_then(|value| serde_json::from_value::<SearchResponse>(value).ok());
        search.failed = found.is_none();
        search.results = found.map(|found| found.results).unwrap_or_default();
        self.clamp_palette_highlight();
    }

    /// What the list says when nothing matches.
    pub fn palette_empty_message(&self) -> &'static str {
        let palette = &self.nav.palette;
        let search = &palette.search;
        if palette.loading {
            "Loading commands…"
        } else if *palette.page() != PalettePage::Root || search.text.is_empty() {
            "No matching commands."
        } else if search.due_at.is_some() || search.running.is_some() {
            "Searching…"
        } else if search.failed {
            "No matching commands. Agents and conversations couldn’t be searched."
        } else {
            "No matches."
        }
    }

    /// The results that can be opened and aren't already among the `listed` rows.
    pub(super) fn palette_search_rows(&self, listed: &[PaletteRow]) -> Vec<PaletteRow> {
        let search = &self.nav.palette.search;
        // Enter must never open a result for text that has since changed.
        let current = search.text == self.nav.palette.query.text.trim();
        search
            .results
            .iter()
            .filter(|_| current)
            .filter_map(|result| self.palette_search_row(result))
            .filter(|row| !listed.iter().any(|other| other.action == row.action))
            .take(SHOWN)
            .collect()
    }

    fn palette_search_row(&self, result: &SearchResult) -> Option<PaletteRow> {
        let (kind, glyph, action) = if result.kind == "session" {
            let session = self.sessions.iter().find(|s| s.id == result.owner_id)?;
            (
                "Agent",
                PaletteGlyph::Harness(session.harness.clone()),
                PaletteAction::GotoSession(session.id.clone()),
            )
        } else {
            let message = result.target.conversation_message_id.clone().flatten();
            (
                if message.is_some() {
                    "Message"
                } else {
                    "Conversation"
                },
                PaletteGlyph::History,
                PaletteAction::OpenHistory {
                    project: result.target.project_id.clone(),
                    conversation: result.target.conversation_id.clone().flatten()?,
                    message,
                },
            )
        };
        // Matches are marked with brackets, which plain text can't show.
        let preview = result.preview.replace(['[', ']'], "");
        let preview = preview.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = result.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let hint = if preview.is_empty() || preview == title {
            kind.to_owned()
        } else {
            format!("{kind} · {preview}")
        };
        Some(PaletteRow {
            id: format!("search:{}:{}", result.kind, result.owner_id),
            label: if title.is_empty() {
                kind.to_owned()
            } else {
                title
            },
            hint: Some(hint),
            hint_below: true,
            section: PaletteSection::Search,
            glyph,
            drills: false,
            actions: false,
            current: false,
            primary: None,
            confirmation: None,
            action,
        })
    }

    /// Opens a found conversation in its project's history, at the matched message.
    pub(super) fn palette_open_history(
        &mut self,
        project: Option<&str>,
        conversation: &str,
        message: Option<&str>,
    ) {
        if let Some(project) = project
            && self.selected_project_id.as_deref() != Some(project)
            && self.projects.iter().any(|p| p.id == project)
        {
            self.select_project(project);
        }
        self.context.page = ProjectPageKind::History;
        self.open_mobile_tab(Tab::ProjectPages);
        self.open_history_at(conversation, message);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rune::TextEdit;
    use serde_json::json;

    use super::*;

    /// The palette open on a live app, with a connection that never answers.
    fn palette() -> AppState {
        let mut app = AppState::demo();
        app.conn = ConnState::Live;
        app.net = Some(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            Arc::new(|_| {}),
        ));
        app.open_palette();
        app.nav.palette.loading = false;
        app
    }

    fn type_at(app: &mut AppState, text: &str, now: f64) {
        app.nav.palette.query = TextEdit::new(text);
        app.palette_query_changed();
        app.palette_search_poll(now, &mut rune::Tx::default());
    }

    fn poll(app: &mut AppState, now: f64) {
        app.palette_search_poll(now, &mut rune::Tx::default());
    }

    fn running(app: &AppState) -> Option<&str> {
        app.nav.palette.search.running.as_deref()
    }

    fn reply(app: &mut AppState, results: Value) {
        let id = format!("{PALETTE_SEARCH_ID}{}", app.nav.palette.search.seq);
        let body = json!({ "query": "", "results": results, "groups": {} });
        app.palette_search_on_reply(&id, true, Some(body));
    }

    fn found(kind: &str, owner: &str, project: &str, message: Option<&str>) -> Value {
        json!({
            "kind": kind, "owner_id": owner, "project_id": project, "title": "Old work",
            "preview": "about the [zebra]\n crossing", "score": -1.0,
            "target": {
                "project_id": project, "tab": "history", "terminal_process_id": null,
                "conversation_id": "conv_1", "conversation_message_id": message,
            },
        })
    }

    fn labels(app: &AppState) -> Vec<String> {
        app.palette_visible().into_iter().map(|row| row.id).collect()
    }

    #[test]
    fn searches_run_one_at_a_time_and_only_the_latest_text_lists_results() {
        let mut app = palette();
        type_at(&mut app, "z", 0.0);
        poll(&mut app, 1.0);
        assert_eq!(running(&app), None, "one letter is too short to search for");

        type_at(&mut app, "zeb", 1.0);
        assert_eq!(running(&app), None, "typing hasn't paused");
        poll(&mut app, 1.3);
        assert_eq!(running(&app), Some("zeb"));
        assert_eq!(app.palette_empty_message(), "Searching…");

        type_at(&mut app, "zebra", 1.4);
        poll(&mut app, 1.7);
        assert_eq!(running(&app), Some("zeb"), "a second search waits for the first");
        reply(&mut app, json!([found("conversation", "conv_0", "p", None)]));
        assert_eq!(running(&app), Some("zebra"));
        assert!(labels(&app).is_empty(), "results for older text aren't listed");

        reply(
            &mut app,
            json!([
                found("session", "ended", "p", None),
                found("conversation_message", "msg_1", "p", Some("msg_1")),
            ]),
        );
        assert_eq!(labels(&app), ["search:conversation_message:msg_1"]);
        let hint = app.palette_visible()[0].hint.clone();
        assert_eq!(hint.as_deref(), Some("Message · about the zebra crossing"));

        app.nav.palette.query = TextEdit::new("quagga");
        assert!(labels(&app).is_empty(), "before the next poll");
        type_at(&mut app, "quagga", 2.0);
        assert!(labels(&app).is_empty(), "while the new search waits");

        app.open_palette();
        type_at(&mut app, "", 3.0);
        assert!(!labels(&app).iter().any(|id| id.starts_with("search:")));
    }

    #[test]
    fn an_agent_is_listed_once_and_a_message_opens_in_its_own_project() {
        let mut app = palette();
        let session = app.sessions[0].clone();
        let other = app
            .projects
            .iter()
            .find(|p| app.selected_project_id.as_ref() != Some(&p.id))
            .expect("a second project")
            .id
            .clone();
        type_at(&mut app, &session.title, 0.0);
        poll(&mut app, 0.3);
        reply(
            &mut app,
            json!([
                found("session", &session.id, &session.project_id, None),
                found("conversation_message", "msg_1", &other, Some("msg_1")),
            ]),
        );
        let rows = app.palette_visible();
        let goto = PaletteAction::GotoSession(session.id.clone());
        assert_eq!(rows.iter().filter(|row| row.action == goto).count(), 1);
        assert_eq!(rows.last().unwrap().section, PaletteSection::Search);

        app.palette_run_index(rows.len() - 1);
        assert!(!app.nav.palette.open);
        assert_eq!(app.selected_project_id.as_deref(), Some(other.as_str()));
        assert!(app.tab == Tab::ProjectPages && app.context.page == ProjectPageKind::History);
        assert_eq!(app.context.history_open.as_deref(), Some("conv_1"));
        assert_eq!(app.context.history_open_anchor.as_deref(), Some("msg_1"));
    }
}
