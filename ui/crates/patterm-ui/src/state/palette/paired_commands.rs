//! Typed owner routes for palette process, worktree and timer commands.
//!
//! Server palette rows name records from the merged workbench. A qualified id
//! such as `workstation:process_7` belongs to that paired host's API, not this
//! host's `/api/commands/run`. Only the commands with an allowlisted owner
//! route are sent there; everything local keeps the existing command handler.
//!
//! A row's host identity is pinned when the command list is read and again when
//! the request is dispatched. A renamed or re-paired host that reuses a display
//! name refuses the action instead of sending it to the replacement, and a late
//! reply from an old identity never navigates or closes anything.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{PaletteAction, PaletteEntry, PaletteEntryKind, PaletteRow, parse_duration_seconds};
use crate::net::NetCommand;
use crate::state::shell::Feedback;
use crate::state::{AppState, ConnState, url_encode_component};

/// Prefix for the request IDs owned by this module on the shared `RpcReply` channel.
pub const PAIRED_COMMAND_ID: &str = "paired_command:";

/// State kept by the palette while paired commands are in flight.
#[derive(Default)]
pub(crate) struct PairedCommandState {
    seq: u64,
    pending: HashMap<u64, PendingPairedCommand>,
    /// The permanent peer ids behind the names when the server command list was read.
    listed_peers: HashMap<String, String>,
    peers_captured: bool,
}

impl PairedCommandState {
    /// Pin the displayed peer names to the permanent ids behind the command list
    /// the palette is about to read.
    pub(super) fn capture_peers(&mut self, peers: &HashMap<String, String>) {
        self.listed_peers = peers.clone();
        self.peers_captured = true;
    }

    /// A connection loss abandons in-flight requests; nothing is replayed.
    pub(super) fn on_disconnect(&mut self) {
        self.pending.clear();
    }
}

pub(super) struct PendingPairedCommand {
    pub(super) host: String,
    pub(super) host_id: String,
    pub(super) outcome: PairedOutcome,
}

pub(super) enum PairedOutcome {
    /// Only reload the workbench after the owner accepts the change.
    Refresh,
    /// A worktree was created or linked in this displayed project.
    WorktreeChanged { project_id: String },
    /// A process was created (a shell, command or worktree terminal).
    Spawned { project_id: String },
    /// A timer was set for this owner process.
    TimerSet { owner_process_id: String },
}

pub(super) enum Candidate {
    Process {
        process_id: String,
        action: &'static str,
    },
    WorktreeShell {
        worktree_id: String,
    },
    WorktreeAbandon {
        worktree_id: String,
    },
    WorktreeCreate {
        project_id: String,
        host: String,
        name: String,
    },
    WorktreeLink {
        project_id: String,
        host: String,
        path: String,
    },
    SpawnTerminal {
        project_id: String,
        host: String,
    },
    SpawnProcess {
        project_id: String,
        host: String,
        command: String,
        auto_restart: bool,
    },
    TimerSet {
        owner_process_id: String,
        seconds: f64,
        message: String,
    },
}

pub(super) struct Prepared {
    pub(super) host: String,
    pub(super) host_id: String,
    pub(super) outcome: PairedOutcome,
    pub(super) command: NetCommand,
}

impl AppState {
    /// Remember the peer identities the current command list belongs to. Called when
    /// the palette asks the server for commands, before any row can be acted on.
    pub(super) fn palette_paired_capture_peers(&mut self) {
        let peers = self.peers.clone();
        self.nav.palette.paired_commands.capture_peers(&peers);
    }

    /// A disconnect voids in-flight paired palette commands, so reconnect cannot apply a
    /// late reply or reuse a queued request.
    pub(super) fn palette_paired_on_disconnect(&mut self) {
        self.nav.palette.paired_commands.on_disconnect();
    }

    /// Handle a reply to a paired palette command. Returns true when `id` belongs to this
    /// module (including a stale token), so the shared palette handler does not see it.
    pub(crate) fn paired_command_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) -> bool {
        let Some(rest) = id.strip_prefix(PAIRED_COMMAND_ID) else {
            return false;
        };
        let Some(pending) = rest
            .parse::<u64>()
            .ok()
            .and_then(|token| self.nav.palette.paired_commands.pending.remove(&token))
        else {
            return true;
        };
        let host_matches =
            self.peers.get(&pending.host).map(String::as_str) == Some(pending.host_id.as_str());
        if !host_matches {
            self.shell.feedback = Some((
                Feedback::ActionFailed(
                    "This paired host changed before the server answered. Refresh to see the current state."
                        .into(),
                ),
                None,
            ));
            if self.conn == ConnState::Live {
                self.request_workbench_sync(false);
            }
            return true;
        }
        if !ok {
            let refused = error
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .map(str::to_owned);
            let unknown = self.conn != ConnState::Live
                || refused
                    .as_deref()
                    .is_some_and(|message| delivery_unknown(message));
            let message = if unknown {
                "Delivery unknown. Check the current state before trying again.".into()
            } else {
                refused.unwrap_or_else(|| failure_message(&pending.outcome))
            };
            self.shell.feedback = Some((Feedback::ActionFailed(message), None));
            if self.conn == ConnState::Live {
                self.request_workbench_sync(false);
            }
            return true;
        }
        match pending.outcome {
            PairedOutcome::Refresh => {
                if self.conn == ConnState::Live {
                    self.request_workbench_sync(false);
                }
            }
            PairedOutcome::WorktreeChanged { project_id } => {
                if self.conn == ConnState::Live {
                    self.request_workbench_sync(false);
                }
                self.apply_palette_navigate(&json!({
                    "projectId": project_id,
                    "tab": "worktrees",
                }));
            }
            PairedOutcome::Spawned { project_id } => {
                let pty = result
                    .as_ref()
                    .and_then(|value| value.get("pty_process_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|pty| !pty.is_empty())
                    .map(str::to_owned);
                if self.conn == ConnState::Live {
                    self.request_workbench_sync(false);
                }
                match pty {
                    Some(pty) => self.apply_palette_navigate(&json!({
                        "projectId": project_id,
                        "terminalProcessId": pty,
                    })),
                    None => {
                        self.shell.feedback = Some((
                            Feedback::ActionFailed(
                                "The process started, but the server's answer was unexpected. Refresh to see its terminal."
                                    .into(),
                            ),
                            None,
                        ));
                    }
                }
            }
            PairedOutcome::TimerSet { owner_process_id } => {
                let returned = result
                    .as_ref()
                    .and_then(|value| {
                        value
                            .get("ownerProcessId")
                            .or_else(|| value.get("owner_process_id"))
                    })
                    .and_then(Value::as_str);
                if returned != Some(owner_process_id.as_str()) {
                    self.shell.feedback = Some((
                        Feedback::ActionFailed(
                            "Timer set, but the server's answer was unexpected. Refresh before trying again."
                                .into(),
                        ),
                        None,
                    ));
                }
                if self.conn == ConnState::Live {
                    self.request_workbench_sync(false);
                }
            }
        }
        true
    }

    pub(super) fn paired_action(
        &self,
        row: &PaletteRow,
        entry: Option<&PaletteEntry>,
        text: &str,
    ) -> Result<Option<Prepared>, String> {
        paired_candidate(self, row, entry, text)?
            .map(|candidate| self.prepare_paired_command(candidate))
            .transpose()
    }

    /// Intercept a palette action that targets a paired record and send it through the
    /// owner's allowlisted route. Returns false for local actions, which keep the existing
    /// `/api/commands/run` path. A validation failure stays on the open palette as an error.
    pub(super) fn palette_try_paired_command(
        &mut self,
        row: &PaletteRow,
        entry: Option<&PaletteEntry>,
        text: &str,
    ) -> bool {
        let prepared = match self.paired_action(row, entry, text) {
            Ok(Some(prepared)) => prepared,
            Ok(None) => return false,
            Err(message) => {
                self.nav.palette.error = Some(message);
                self.nav.palette.armed = None;
                return true;
            }
        };
        let Some(net) = self.net.clone().filter(|_| self.conn == ConnState::Live) else {
            self.nav.palette.error = Some("No connection to the server.".into());
            self.nav.palette.armed = None;
            return true;
        };
        if let Some(entry) = entry
            && entry.kind == PaletteEntryKind::Timer
        {
            self.usage_telemetry_record_command(&entry.command);
        }
        let token = self.nav.palette.paired_commands.seq.wrapping_add(1).max(1);
        self.nav.palette.paired_commands.seq = token;
        let mut command = prepared.command;
        set_command_id(&mut command, format!("{PAIRED_COMMAND_ID}{token}"));
        self.nav.palette.paired_commands.pending.insert(
            token,
            PendingPairedCommand {
                host: prepared.host,
                host_id: prepared.host_id,
                outcome: prepared.outcome,
            },
        );
        self.nav.palette.error = None;
        self.nav.palette.armed = None;
        self.close_palette();
        net.send(command);
        true
    }

    pub(super) fn prepare_paired_command(&self, candidate: Candidate) -> Result<Prepared, String> {
        match candidate {
            Candidate::Process { process_id, action } => {
                let host = qualified_host(&process_id)
                    .ok_or_else(|| "This process is no longer available.".to_owned())?;
                self.validate_process_target(&process_id, &host)?;
                let host_id = self.pin_paired_host(&host)?;
                let path = format!(
                    "/api/processes/{}/{action}",
                    url_encode_component(&process_id)
                );
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::Refresh,
                    command: NetCommand::HttpPost {
                        id: String::new(),
                        path,
                        body: None,
                    },
                })
            }
            Candidate::WorktreeShell { worktree_id } => {
                let host = qualified_host(&worktree_id)
                    .ok_or_else(|| "This worktree is no longer available.".to_owned())?;
                let project_id = self.validate_worktree_target(&worktree_id, &host)?;
                let host_id = self.pin_paired_host(&host)?;
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::Spawned {
                        project_id: project_id.clone(),
                    },
                    command: NetCommand::HttpPost {
                        id: String::new(),
                        path: "/api/processes".into(),
                        body: Some(json!({
                            "project_id": project_id,
                            "worktree_id": worktree_id,
                        })),
                    },
                })
            }
            Candidate::WorktreeAbandon { worktree_id } => {
                let host = qualified_host(&worktree_id)
                    .ok_or_else(|| "This worktree is no longer available.".to_owned())?;
                self.validate_worktree_target(&worktree_id, &host)?;
                let host_id = self.pin_paired_host(&host)?;
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::Refresh,
                    command: NetCommand::HttpDelete {
                        id: String::new(),
                        path: format!("/api/worktrees/{}", url_encode_component(&worktree_id)),
                    },
                })
            }
            Candidate::WorktreeCreate {
                project_id,
                host,
                name,
            } => {
                let host_id = self.validate_paired_project(&project_id, &host)?;
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::WorktreeChanged {
                        project_id: project_id.clone(),
                    },
                    command: NetCommand::HttpPost {
                        id: String::new(),
                        path: format!(
                            "/api/projects/{}/worktrees",
                            url_encode_component(&project_id)
                        ),
                        body: Some(json!({ "name": name })),
                    },
                })
            }
            Candidate::WorktreeLink {
                project_id,
                host,
                path,
            } => {
                let host_id = self.validate_paired_project(&project_id, &host)?;
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::WorktreeChanged {
                        project_id: project_id.clone(),
                    },
                    command: NetCommand::HttpPost {
                        id: String::new(),
                        path: format!(
                            "/api/projects/{}/worktrees/link",
                            url_encode_component(&project_id)
                        ),
                        body: Some(json!({ "worktree_path": path })),
                    },
                })
            }
            Candidate::SpawnTerminal { project_id, host } => {
                let host_id = self.validate_paired_project(&project_id, &host)?;
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::Spawned {
                        project_id: project_id.clone(),
                    },
                    command: NetCommand::HttpPost {
                        id: String::new(),
                        path: "/api/processes".into(),
                        body: Some(json!({ "project_id": project_id })),
                    },
                })
            }
            Candidate::SpawnProcess {
                project_id,
                host,
                command,
                auto_restart,
            } => {
                let host_id = self.validate_paired_project(&project_id, &host)?;
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::Spawned {
                        project_id: project_id.clone(),
                    },
                    command: NetCommand::HttpPost {
                        id: String::new(),
                        path: "/api/processes".into(),
                        body: Some(json!({
                            "project_id": project_id,
                            "command": command,
                            "auto_restart": auto_restart,
                        })),
                    },
                })
            }
            Candidate::TimerSet {
                owner_process_id,
                seconds,
                message,
            } => {
                let host = qualified_host(&owner_process_id)
                    .ok_or_else(|| "This agent is no longer available.".to_owned())?;
                self.validate_timer_owner(&owner_process_id, &host)?;
                let host_id = self.pin_paired_host(&host)?;
                let mut body = Map::new();
                body.insert("seconds".into(), json!(seconds));
                body.insert(
                    "owner_process_id".into(),
                    Value::String(owner_process_id.clone()),
                );
                if !message.is_empty() {
                    body.insert("label".into(), Value::String(message.clone()));
                    body.insert("body".into(), Value::String(message));
                }
                Ok(Prepared {
                    host,
                    host_id,
                    outcome: PairedOutcome::TimerSet {
                        owner_process_id: owner_process_id.clone(),
                    },
                    command: NetCommand::HttpPost {
                        id: String::new(),
                        path: "/api/timers".into(),
                        body: Some(Value::Object(body)),
                    },
                })
            }
        }
    }

    /// The permanent host id behind a paired display name, refused when the command list
    /// belonged to a different or vanished host under that name.
    fn pin_paired_host(&self, host: &str) -> Result<String, String> {
        let current = self
            .peers
            .get(host)
            .cloned()
            .ok_or_else(|| format!("The paired host {host} is not available."))?;
        let state = &self.nav.palette.paired_commands;
        if state.peers_captured {
            match state.listed_peers.get(host) {
                Some(listed) if listed == &current => Ok(current),
                Some(_) => Err(format!(
                    "The paired host {host} changed while the palette was open. Reopen the palette to try again."
                )),
                None => Err(format!(
                    "The paired host {host} is not available. Reopen the palette to try again."
                )),
            }
        } else {
            Ok(current)
        }
    }

    fn validate_paired_project(&self, project_id: &str, host: &str) -> Result<String, String> {
        let project = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .ok_or_else(|| "This project is no longer available.".to_owned())?;
        if project.host.as_deref() != Some(host) {
            return Err(
                "This project changed while the palette was open. Reopen the palette to try again."
                    .into(),
            );
        }
        let host_id = self.pin_paired_host(host)?;
        if let Some(expected) = project.host_id.as_deref()
            && expected != host_id.as_str()
        {
            return Err(format!(
                "The paired host {host} changed while the palette was open. Reopen the palette to try again."
            ));
        }
        Ok(host_id)
    }

    fn validate_process_target(&self, process_id: &str, host: &str) -> Result<(), String> {
        match self.held_process(process_id) {
            Some(process) => {
                if process.host.as_deref() != Some(host) {
                    return Err(
                        "This process changed while the palette was open. Reopen the palette to try again."
                            .into(),
                    );
                }
                Ok(())
            }
            None if self.held_workbench.is_none() => Ok(()),
            None => Err("This process is no longer available.".into()),
        }
    }

    /// Returns the displayed project that holds the worktree, for the terminal's route
    /// and navigation. A linked project's local id maps to the owner in the relay.
    fn validate_worktree_target(&self, worktree_id: &str, host: &str) -> Result<String, String> {
        if let Some((project, worktree)) = self.held_worktree(worktree_id) {
            if worktree.host.as_deref() != Some(host) {
                return Err(
                    "This worktree changed while the palette was open. Reopen the palette to try again."
                        .into(),
                );
            }
            return Ok(project.project.project.id.clone());
        }
        if self.held_workbench.is_none() {
            return self
                .selected_project_id
                .clone()
                .ok_or_else(|| "No active project.".into());
        }
        Err("This worktree is no longer available.".into())
    }

    fn validate_timer_owner(&self, owner_process_id: &str, host: &str) -> Result<(), String> {
        if let Some(snapshot) = self.held_workbench.as_ref().map(|held| &held.snapshot) {
            let session_matches = snapshot
                .projects
                .iter()
                .flat_map(|pw| &pw.project_sessions)
                .any(|session| {
                    session.process_id.as_deref() == Some(owner_process_id)
                        && session.host.as_deref() == Some(host)
                });
            let process_matches =
                snapshot
                    .projects
                    .iter()
                    .flat_map(|pw| &pw.processes)
                    .any(|process| {
                        process.id == owner_process_id && process.host.as_deref() == Some(host)
                    });
            if session_matches || process_matches {
                return Ok(());
            }
            return Err("This agent is no longer available.".into());
        }
        Ok(())
    }

    fn held_process(&self, process_id: &str) -> Option<&patterm_protocol::processes::Process> {
        self.held_workbench
            .as_ref()?
            .snapshot
            .projects
            .iter()
            .flat_map(|pw| &pw.processes)
            .find(|process| process.id == process_id)
    }

    fn held_worktree(
        &self,
        worktree_id: &str,
    ) -> Option<(
        &patterm_protocol::workbench::ProjectWorkbench,
        &patterm_protocol::worktrees::Worktree,
    )> {
        let snapshot = &self.held_workbench.as_ref()?.snapshot;
        snapshot.projects.iter().find_map(|project| {
            project
                .worktrees
                .iter()
                .find(|worktree| worktree.id == worktree_id)
                .map(|worktree| (project, worktree))
        })
    }
}

pub(super) fn paired_candidate(
    app: &AppState,
    row: &PaletteRow,
    entry: Option<&PaletteEntry>,
    text: &str,
) -> Result<Option<Candidate>, String> {
    let confirmed = row.confirmation.is_some();
    match &row.action {
        PaletteAction::Server { id, .. } => server_candidate(app, id, confirmed),
        PaletteAction::SubmitEntry | PaletteAction::SubmitEntryRestart => {
            let Some(entry) = entry else {
                return Ok(None);
            };
            match entry.kind {
                PaletteEntryKind::Process => {
                    if entry.command != "spawn:process" {
                        return Ok(None);
                    }
                    let Some((project_id, host)) = app.selected_paired_project() else {
                        return Ok(None);
                    };
                    if text.is_empty() {
                        return Err("Type a command to run.".into());
                    }
                    Ok(Some(Candidate::SpawnProcess {
                        project_id,
                        host,
                        command: text.to_owned(),
                        auto_restart: matches!(&row.action, PaletteAction::SubmitEntryRestart),
                    }))
                }
                PaletteEntryKind::Timer => timer_candidate(entry, None, text),
                PaletteEntryKind::Text => match entry.command.as_str() {
                    "worktree:create" => {
                        let Some((project_id, host)) = app.selected_paired_project() else {
                            return Ok(None);
                        };
                        if text.is_empty() {
                            return Err("Type a name for the worktree.".into());
                        }
                        Ok(Some(Candidate::WorktreeCreate {
                            project_id,
                            host,
                            name: text.to_owned(),
                        }))
                    }
                    "worktree:link" => {
                        let Some((project_id, host)) = app.selected_paired_project() else {
                            return Ok(None);
                        };
                        if text.is_empty() {
                            return Err("Type the path of the worktree.".into());
                        }
                        Ok(Some(Candidate::WorktreeLink {
                            project_id,
                            host,
                            path: text.to_owned(),
                        }))
                    }
                    _ => Ok(None),
                },
                _ => Ok(None),
            }
        }
        PaletteAction::TimerPreset(duration) => {
            let Some(entry) = entry else {
                return Ok(None);
            };
            if entry.kind != PaletteEntryKind::Timer {
                return Ok(None);
            }
            timer_candidate(entry, Some(duration.as_str()), "")
        }
        _ => Ok(None),
    }
}

fn timer_candidate(
    entry: &PaletteEntry,
    duration: Option<&str>,
    text: &str,
) -> Result<Option<Candidate>, String> {
    let Some(owner_process_id) = entry
        .command
        .strip_prefix("timer:set:")
        .filter(|owner| !owner.is_empty())
    else {
        return Ok(None);
    };
    if qualified_host(owner_process_id).is_none() {
        // Local session rows keep the existing POST /api/timers path.
        return Ok(None);
    }
    let (duration, message) = match duration {
        Some(duration) => (duration, ""),
        None => match text.split_once(char::is_whitespace) {
            Some((duration, message)) => (duration, message.trim()),
            None => (text, ""),
        },
    };
    let Some(seconds) = parse_duration_seconds(duration).filter(|seconds| *seconds > 0.0) else {
        return Err("Enter a duration like 30s, 5m, or 1h.".into());
    };
    Ok(Some(Candidate::TimerSet {
        owner_process_id: owner_process_id.to_owned(),
        seconds,
        message: message.to_owned(),
    }))
}

fn server_candidate(
    app: &AppState,
    id: &str,
    confirmed: bool,
) -> Result<Option<Candidate>, String> {
    if let Some(rest) = id.strip_prefix("process:")
        && let Some((action, process_id)) = rest.split_once(':')
        && matches!(action, "stop" | "restart" | "close")
        && process_id.contains(':')
    {
        return match action {
            "stop" => Ok(Some(Candidate::Process {
                process_id: process_id.to_owned(),
                action: "stop",
            })),
            "restart" => Ok(Some(Candidate::Process {
                process_id: process_id.to_owned(),
                action: "restart",
            })),
            "close" => {
                if !confirmed {
                    return Err("Confirm closing it first.".into());
                }
                Ok(Some(Candidate::Process {
                    process_id: process_id.to_owned(),
                    action: "close",
                }))
            }
            _ => Ok(None),
        };
    }
    if let Some(worktree_id) = id.strip_prefix("worktree:shell:")
        && worktree_id.contains(':')
    {
        return Ok(Some(Candidate::WorktreeShell {
            worktree_id: worktree_id.to_owned(),
        }));
    }
    if let Some(worktree_id) = id.strip_prefix("worktree:abandon:")
        && worktree_id.contains(':')
    {
        return Ok(Some(Candidate::WorktreeAbandon {
            worktree_id: worktree_id.to_owned(),
        }));
    }
    if id == "spawn:terminal" {
        let Some((project_id, host)) = app.selected_paired_project() else {
            return Ok(None);
        };
        return Ok(Some(Candidate::SpawnTerminal { project_id, host }));
    }
    for prefix in ["timer:cancel:", "timer:pause:", "timer:resume:"] {
        if let Some(timer_id) = id.strip_prefix(prefix)
            && timer_id.contains(':')
        {
            return Err(
                "Timer changes on a paired host are not available from this palette. Manage the timer on that host."
                    .into(),
            );
        }
    }
    Ok(None)
}

impl AppState {
    /// The selected project and paired host when the displayed project itself lives on
    /// another machine. A local project with linked remotes stays local for Create rows.
    fn selected_paired_project(&self) -> Option<(String, String)> {
        let project_id = self.selected_project_id.clone()?;
        let host = self
            .projects
            .iter()
            .find(|project| project.id == project_id)?
            .host
            .clone()?;
        Some((project_id, host))
    }
}

fn qualified_host(id: &str) -> Option<String> {
    let (host, rest) = id.split_once(':')?;
    (!host.is_empty() && !rest.is_empty()).then(|| host.to_owned())
}

fn set_command_id(command: &mut NetCommand, id: String) {
    match command {
        NetCommand::HttpGet { id: current, .. }
        | NetCommand::HttpPost { id: current, .. }
        | NetCommand::HttpPut { id: current, .. }
        | NetCommand::HttpDelete { id: current, .. }
        | NetCommand::HttpUpload { id: current, .. } => *current = id,
        _ => {}
    }
}

fn delivery_unknown(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("delivery unknown")
        || message.contains("connection lost")
        || message.contains("connection or session changed")
        || message.contains("failed to fetch")
        || message.contains("fetch failed")
        || message.contains("load failed")
        || message.contains("json decode error")
        || message.contains("network")
        || message.contains("error sending request")
        || message.contains("timed out")
        || message.contains("timeout")
        || message.contains("aborted")
}

fn failure_message(outcome: &PairedOutcome) -> String {
    match outcome {
        PairedOutcome::Refresh => "The process command failed.".into(),
        PairedOutcome::WorktreeChanged { .. } => "The worktree command failed.".into(),
        PairedOutcome::Spawned { .. } => "Could not open the terminal.".into(),
        PairedOutcome::TimerSet { .. } => "Could not set the timer.".into(),
    }
}
