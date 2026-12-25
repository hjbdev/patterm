//! What a person does to a todo or scratchpad beyond editing its text: deleting it, assigning
//! a todo, making one wait on another, and keeping a terminal selection as a scratchpad.

use patterm_protocol::context::{Scratchpad, Todo, TodoBlocker, TodoStatus};
use serde_json::{Value, json};

use super::context::ProjectPageKind;
use super::shell::{ConfirmAction, ConfirmDialog, Feedback};
use super::workbench::session_title;
use super::{AppState, ConnState, SessionEntry, Tab, url_encode_component};
use crate::net::NetCommand;

/// The owner as an assignee.
pub const USER: &str = "user";
/// How long the offer to save a terminal selection stays.
const CAPTURE_S: f64 = 5.0;
const CAPTURE_TITLE_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Todo,
    Scratchpad,
}

impl RecordKind {
    fn name(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Scratchpad => "scratchpad",
        }
    }
}

/// Text just copied from a terminal, offered for saving to a scratchpad.
#[derive(Clone, Debug)]
pub struct TerminalCapture {
    pub pty: String,
    text: String,
    until: Option<f64>,
}

impl AppState {
    fn send_context(&self, project_id: &str, op: &str, reply: &str, body: Value) {
        let Some(net) = &self.net else { return };
        net.send(NetCommand::HttpPost {
            id: format!("ctx:{}:{reply}", self.context.seq),
            path: format!("/api/projects/{}/context/{op}", url_encode_component(project_id)),
            body: Some(body),
        });
    }

    // ── Deleting ───────────────────────────────────────────────────────────

    /// Asks before deleting the open todo or scratchpad, at the version on screen.
    pub fn ask_delete_record(&mut self, kind: RecordKind) {
        let (record, edit) = match kind {
            RecordKind::Todo => (
                self.context.selected_todo_record().map(|t| (&t.id, t.revision, &t.title)),
                &self.context.todo_edit,
            ),
            RecordKind::Scratchpad => (
                self.context.selected_scratchpad_record().map(|p| (&p.id, p.revision, &p.title)),
                &self.context.scratch_edit,
            ),
        };
        let (Some((id, listed, title)), Some(project_id)) = (record, self.context_project_id())
        else {
            return;
        };
        let revision = edit.opened().filter(|o| &o.id == id).map_or(listed, |o| o.revision);
        self.shell.confirm = Some(ConfirmDialog {
            heading: format!("Delete “{title}”?"),
            body: format!("This {} can't be recovered.", kind.name()),
            confirm_label: format!("Delete {}", kind.name()),
            action: ConfirmAction::DeleteRecord {
                kind,
                project_id,
                id: id.clone(),
                revision,
            },
        });
    }

    pub(super) fn delete_record(
        &self,
        kind: RecordKind,
        project_id: &str,
        id: &str,
        revision: i64,
    ) {
        let kind = kind.name();
        self.send_context(
            project_id,
            &format!("{kind}_delete"),
            &format!("record_delete:{kind}:{id}"),
            json!({ format!("{kind}_id"): id, "revision": revision }),
        );
    }

    /// Drops a deleted record, closing it if it's still open. `record` is `todo:<id>` or
    /// `scratchpad:<id>`.
    pub(super) fn on_record_deleted(&mut self, record: &str) {
        let context = &mut self.context;
        if let Some(id) = record.strip_prefix("todo:") {
            context.todo_edit.forget(id);
            context.todos.retain(|t| t.id != id);
            context.session_todos.retain(|t| t.id != id);
            if context.selected_todo.as_deref() == Some(id) {
                self.close_todo();
            }
        } else if let Some(id) = record.strip_prefix("scratchpad:") {
            context.scratch_edit.forget(id);
            context.scratchpads.retain(|p| p.id != id);
            context.session_scratchpads.retain(|p| p.id != id);
            if context.selected_scratchpad.as_deref() == Some(id) {
                context.selected_scratchpad = None;
                self.close_scratchpad();
            }
        }
    }

    // ── Todo relations ─────────────────────────────────────────────────────

    /// The agents a todo of this project can go to. A record and its agents share a host, so
    /// a linked project's agents elsewhere aren't among them.
    pub fn todo_assignees(&self) -> Vec<&SessionEntry> {
        let project = self.context_project_id();
        let host = self.projects.iter().find(|p| Some(&p.id) == project.as_ref()).map(|p| &p.host);
        self.sessions
            .iter()
            .filter(|s| Some(&s.project_id) == project.as_ref() && host == Some(&s.host))
            .collect()
    }

    /// Agents that have closed but still have a listed todo, which can be filtered by.
    pub fn closed_todo_assignees(&self) -> Vec<(&str, String)> {
        let project = self.context_project_id();
        let projects = self.held_workbench.iter().flat_map(|held| &held.snapshot.projects);
        projects
            .filter(|p| Some(&p.project.project.id) == project.as_ref())
            .flat_map(|p| &p.project_sessions)
            .filter(|s| {
                self.sessions.iter().all(|open| open.id != s.id)
                    && self.context.todos.iter().any(|t| t.assignments.contains(&s.id))
            })
            .map(|s| (s.id.as_str(), session_title(s)))
            .collect()
    }

    /// The todos one in view can wait on. A bot's, or those of an automation that belongs to no
    /// project, are in their own project, so only those its session lists are known here.
    pub fn todo_blocker_choices(&self) -> &[Todo] {
        if self.context_leaves_project() {
            &self.context.session_todos
        } else {
            &self.context.todos
        }
    }

    /// Lists only the todos assigned to `assignee` (an agent, or [`USER`]), or everyone's.
    pub fn filter_todos_by_assignee(&mut self, assignee: Option<&str>) {
        self.context.todo_assignee = assignee.filter(|a| !a.is_empty()).map(str::to_owned);
        self.load_remaining_todos();
    }

    /// Reads the next page of todos when the view needs them all: to filter by assignee, or
    /// to choose what the open one waits on. Each page's reply asks again.
    pub(super) fn load_remaining_todos(&mut self) {
        let needed = self.context.todo_assignee.is_some() || self.context.selected_todo.is_some();
        if needed && !self.context_leaves_project() && self.context.more.contains("todo_list") {
            self.more_context("todo_list");
        }
    }

    pub fn set_todo_assigned(&mut self, id: &str, assignee: &str, assigned: bool) {
        self.change_todo(
            id,
            if assigned {
                "todo_assign"
            } else {
                "todo_unassign"
            },
            json!({ "todo_id": id, "assignee_id": assignee }),
            |todo| {
                todo.assignments.retain(|a| a != assignee);
                if assigned {
                    todo.assignments.push(assignee.to_owned());
                }
            },
        );
    }

    /// Makes the todo wait on another, or stop waiting on it.
    pub fn set_todo_blocker(&mut self, id: &str, blocker_id: &str, blocked: bool) {
        let blocker = self.context.todos.iter().find(|t| t.id == blocker_id).map(|t| TodoBlocker {
            id: t.id.clone(),
            title: t.title.clone(),
            status: t.status,
        });
        self.change_todo(
            id,
            if blocked {
                "todo_dependency_add"
            } else {
                "todo_dependency_remove"
            },
            json!({ "todo_id": id, "blocker_id": blocker_id }),
            |todo| {
                todo.blockers.retain(|b| b.id != blocker_id);
                todo.blockers.extend(blocker.clone().filter(|_| blocked));
                todo.blocked = todo.blockers.iter().any(|b| b.status != TodoStatus::Completed);
            },
        );
    }

    /// Sends a change to a todo; its reply shows the result. The demo makes it in place.
    fn change_todo(&mut self, id: &str, op: &str, body: Value, in_demo: impl Fn(&mut Todo)) {
        if !self.can_change() {
            return;
        }
        self.context.error = None;
        if self.conn == ConnState::Live {
            let project_id = self.context_project_id().unwrap_or_default();
            self.send_context(&project_id, op, "mutate", body);
            return;
        }
        let lists = [&mut self.context.todos, &mut self.context.session_todos];
        lists.into_iter().flatten().filter(|t| t.id == id).for_each(in_demo);
    }

    // ── Terminal selections ────────────────────────────────────────────────

    /// Offers to save the selected terminal's text, which was just copied, to a scratchpad.
    pub fn offer_terminal_capture(&mut self, text: &str) {
        let pty = self.selected_pty_id.clone();
        self.context.capture = pty.filter(|_| !text.trim().is_empty()).map(|pty| TerminalCapture {
            pty,
            text: text.to_owned(),
            until: None,
        });
    }

    pub fn dismiss_terminal_capture(&mut self) {
        self.context.capture = None;
    }

    pub(super) fn terminal_capture_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let Some(capture) = &mut self.context.capture else {
            return false;
        };
        let until = *capture.until.get_or_insert(now + CAPTURE_S);
        if now < until {
            tx.wake_after(std::time::Duration::from_secs_f64(until - now));
            return false;
        }
        self.context.capture = None;
        true
    }

    /// Saves the offered selection as a scratchpad in the terminal's project, then opens it.
    /// From the Terminal page it's also attached to the open agent.
    pub fn save_terminal_capture(&mut self) {
        if !self.can_change() {
            return;
        }
        let Some(capture) = self.context.capture.take() else {
            return;
        };
        let Some(project_id) = self
            .processes
            .iter()
            .find(|p| p.pty_process_id == capture.pty)
            .map(|p| p.project_id.clone())
        else {
            return;
        };
        let first = capture.text.lines().next().unwrap_or_default().trim();
        let title: String = if first.is_empty() {
            "Terminal selection".into()
        } else {
            first.chars().take(CAPTURE_TITLE_CHARS).collect()
        };
        let agent = self
            .active_session()
            .filter(|s| self.tab == Tab::Terminal && s.project_id == project_id)
            .map(|s| s.id.clone());
        if self.conn == ConnState::Live {
            let mut body = json!({ "title": title, "body": capture.text });
            if let Some(agent) = agent {
                body["session_id"] = Value::String(agent);
            }
            self.send_context(
                &project_id,
                "scratchpad_create",
                &format!("capture:{project_id}"),
                body,
            );
            return;
        }
        self.context.scratchpad_draft.replace_text(title);
        self.create_scratchpad(false);
        let id = self.context.selected_scratchpad.clone();
        if let Some(pad) = self.context.scratchpads.iter_mut().find(|p| Some(&p.id) == id.as_ref())
        {
            pad.body = Some(capture.text);
            let pad = pad.clone();
            self.open_captured(pad);
        }
    }

    pub(super) fn on_terminal_captured(
        &mut self,
        project_id: &str,
        result: Result<Value, Option<String>>,
    ) {
        match result.map(serde_json::from_value::<Scratchpad>) {
            Ok(Ok(pad)) if self.selected_project_id.as_deref() == Some(project_id) => {
                self.open_captured(pad);
            }
            Ok(Ok(pad)) => {
                // Another project's terminal: say where it went rather than leave this one.
                let project = self.projects.iter().find(|p| p.id == project_id);
                let place = project.map_or("its project", |p| p.name.as_str());
                let notice = format!("Saved “{}” to {place}’s scratchpads", pad.title);
                self.shell.feedback = Some((Feedback::Notice(notice), None));
            }
            Ok(Err(_)) => {}
            Err(error) => self.action_failed(error, "Could not save the selection."),
        }
    }

    fn open_captured(&mut self, pad: Scratchpad) {
        let id = pad.id.clone();
        self.context.page = ProjectPageKind::Scratchpads;
        // The project's own page, even from a bot's chat.
        self.open_tab(Tab::ProjectPages);
        self.context.scratchpads.retain(|p| p.id != id);
        self.context.scratchpads.insert(0, pad);
        self.select_scratchpad(&id);
        self.context_bump();
        self.ensure_context_loaded();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::{Read, Write};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use super::*;
    use crate::net::{NetClient, NetEvent};

    /// A live app, and the context writes and socket operations that reach its server.
    pub(in crate::state) fn live() -> (AppState, mpsc::Receiver<(String, Value)>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sent, received) = mpsc::channel();
        std::thread::spawn(move || {
            for peer in listener.incoming() {
                let mut peer = peer.unwrap();
                let mut start = [0; 15];
                while peer.peek(&mut start).is_ok_and(|read| read > 0 && read < start.len()) {}
                if start == *b"GET /api/events" {
                    // Writes only go out while the event socket is up.
                    let sent = sent.clone();
                    std::thread::spawn(move || {
                        let mut socket = tokio_tungstenite::tungstenite::accept(peer).unwrap();
                        while let Ok(frame) = socket.read() {
                            let Ok(text) = frame.to_text() else { continue };
                            let Ok(frame) = serde_json::from_str::<Value>(text) else {
                                continue;
                            };
                            if let Some(op) = frame["channel"].as_str() {
                                let _ = sent.send((op.to_owned(), frame["args"].clone()));
                            }
                        }
                    });
                    continue;
                }
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                let body = loop {
                    let read = peer.read(&mut chunk).unwrap_or(0);
                    request.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&request);
                    let body = text.split_once("\r\n\r\n").map_or("", |(_, body)| body);
                    if let Ok(body) = serde_json::from_str::<Value>(body) {
                        break Some(body);
                    }
                    if read == 0 || text.starts_with("GET ") {
                        break None;
                    }
                };
                let line = String::from_utf8_lossy(&request);
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                let reply = r#"{"password_set":false,"signed_in":false,"tailnet":false}"#;
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
                let _ = write!(peer, "{head}\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
                if let (Some(body), Some((_, op))) = (body, path.split_once("/context/")) {
                    let _ = sent.send((op.to_owned(), body));
                }
            }
        });
        let mut app = AppState::demo();
        let (up, connected) = mpsc::channel();
        app.attach_net(NetClient::connect(
            url,
            Arc::new(move |event| {
                if matches!(event, NetEvent::Connected) {
                    let _ = up.send(());
                }
            }),
        ));
        connected.recv_timeout(Duration::from_secs(10)).expect("connected");
        app.conn = ConnState::Live;
        (app, received)
    }

    pub(in crate::state) fn next(received: &mpsc::Receiver<(String, Value)>, op: &str) -> Value {
        loop {
            let (path, body) = received.recv_timeout(Duration::from_secs(10)).expect(op);
            if path == op {
                return body;
            }
        }
    }

    #[test]
    fn deleting_asks_first_and_names_the_version_on_screen() {
        for kind in [RecordKind::Todo, RecordKind::Scratchpad] {
            let (mut app, received) = live();
            let (id, revision) = match kind {
                RecordKind::Todo => {
                    let todo = &app.context.todos[0];
                    let shown = (todo.id.clone(), todo.revision);
                    app.context.selected_todo = Some(shown.0.clone());
                    shown
                }
                RecordKind::Scratchpad => {
                    let pad = &app.context.scratchpads[0];
                    let shown = (pad.id.clone(), pad.revision);
                    app.context.selected_scratchpad = Some(shown.0.clone());
                    shown
                }
            };
            app.ask_delete_record(kind);
            assert!(app.shell.confirm.is_some());
            app.accept_confirm();
            let name = kind.name();
            let body = next(&received, &format!("{name}_delete"));
            assert_eq!(body, json!({ format!("{name}_id"): id, "revision": revision }));

            app.on_context_reply(
                &format!("ctx:0:record_delete:{name}:{id}"),
                true,
                Some(json!({})),
                None,
            );
            assert!(app.context.todos.iter().all(|t| t.id != id));
            assert!(app.context.scratchpads.iter().all(|p| p.id != id));
            assert!(app.context.selected_todo.is_none());
        }
    }

    #[test]
    fn a_refused_delete_keeps_the_todo_and_says_why() {
        let (mut app, _received) = live();
        let id = app.context.todos[0].id.clone();
        app.context.selected_todo = Some(id.clone());
        app.on_context_reply(
            &format!("ctx:{}:record_delete:todo:{id}", app.context.seq),
            false,
            None,
            Some("Remove dependencies on this todo before deleting it".into()),
        );
        assert!(app.context.todos.iter().any(|t| t.id == id));
        assert!(app.context.error.as_deref().is_some_and(|e| e.starts_with("Remove dep")));
    }

    #[test]
    fn assignees_and_blockers_send_the_change_asked_for() {
        let (mut app, received) = live();
        app.set_todo_assigned("t1", "agent_1", true);
        app.set_todo_assigned("t1", USER, false);
        app.set_todo_blocker("t1", "t2", true);
        app.set_todo_blocker("t1", "t2", false);
        let mut all: Vec<(String, Value)> = Vec::new();
        while all.len() < 4 {
            all.push(received.recv_timeout(Duration::from_secs(10)).unwrap());
        }
        for (op, body) in [
            ("todo_assign", json!({ "todo_id": "t1", "assignee_id": "agent_1" })),
            ("todo_unassign", json!({ "todo_id": "t1", "assignee_id": USER })),
            ("todo_dependency_add", json!({ "todo_id": "t1", "blocker_id": "t2" })),
            (
                "todo_dependency_remove",
                json!({ "todo_id": "t1", "blocker_id": "t2" }),
            ),
        ] {
            assert!(all.contains(&(op.to_owned(), body)), "{op}: {all:?}");
        }
    }

    #[test]
    fn todos_can_be_listed_for_one_assignee() {
        let mut app = AppState::demo();
        let id = app.context.todos[0].id.clone();
        let agent = app.todo_assignees()[0].id.clone();
        app.set_todo_assigned(&id, &agent, true);
        app.filter_todos_by_assignee(Some(&agent));
        let shown = app.context.visible_todos();
        assert!(shown.iter().any(|t| t.id == id));
        assert!(shown.iter().all(|t| t.assignments.contains(&agent)));
        app.filter_todos_by_assignee(Some(""));
        assert_eq!(app.context.visible_todos().len(), app.context.todos.len());
    }

    #[test]
    fn only_agents_on_the_projects_own_host_are_offered() {
        let mut app = AppState::demo();
        let before = app.todo_assignees().len();
        let id = app.todo_assignees()[0].id.clone();
        app.sessions.iter_mut().find(|s| s.id == id).unwrap().host = Some("elsewhere".into());
        assert_eq!(app.todo_assignees().len(), before - 1);
    }

    #[test]
    fn a_copied_selection_is_offered_briefly_and_saved_to_its_project() {
        let (mut app, received) = live();
        let process = app.processes[0].clone();
        app.selected_pty_id = Some(process.pty_process_id.clone());
        app.offer_terminal_capture("  \n");
        assert!(app.context.capture.is_none(), "nothing to save");
        let tx = &mut rune::Tx::default();
        app.offer_terminal_capture("cargo test\nok");
        assert!(!app.terminal_capture_poll(1.0, tx) && !app.terminal_capture_poll(5.9, tx));
        assert!(app.terminal_capture_poll(6.0, tx) && app.context.capture.is_none());

        app.offer_terminal_capture("cargo test\nok");
        app.save_terminal_capture();
        let body = next(&received, "scratchpad_create");
        assert_eq!(
            (&body["title"], &body["body"]),
            (&json!("cargo test"), &json!("cargo test\nok"))
        );
        assert!(app.context.capture.is_none());

        // Saved to another project, it says where instead of leaving this one.
        let saved = serde_json::to_value(&app.context.scratchpads[0]).unwrap();
        let other = app.projects.iter().find(|p| p.id != process.project_id).unwrap().clone();
        app.selected_project_id = Some(process.project_id.clone());
        let tab = app.tab;
        app.on_terminal_captured(&other.id, Ok(saved));
        assert_eq!(app.tab, tab);
        assert!(matches!(
            &app.shell.feedback,
            Some((Feedback::Notice(said), _)) if said.contains(&other.name)
        ));
    }
}
