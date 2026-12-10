//! Routines (`RoutinesPage.vue`) and routine run logs (`RoutineLogPage.vue`).
//!
//! Live mode reads and writes `/api/routines` and `/api/routine-runs` through
//! `NetClient`; demo mode edits the same records locally and never touches the
//! network. Fixtures exist only in [`RoutinesUiState::demo`].

use std::collections::HashMap;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::routines::{
    RoutineCreator, RoutineCreatorType, RoutineDelivery, RoutineHarness, RoutineList,
    RoutineRecord, RoutineReportStatus, RoutineRunRecord, RoutineRunStatus, RoutineRuns,
};
use rune::TextEdit;
use rune_kit::ComboboxState;
use serde_json::{Value, json};

use super::{AppState, ConnState, url_encode_component};
use crate::net::NetCommand;

/// Fixed demo clock (`2026-12-10T15:05:00Z`) so offline snapshots stay deterministic.
pub const DEMO_NOW: i64 = 1_796_915_100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutineScope {
    Project,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutinesPage {
    List,
    Log,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatKind {
    Weekly,
    Once,
}

/// Status colour roles: colour only where the user should look (`RoutineLog.vue`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunTone {
    Neutral,
    Active,
    Attention,
    Danger,
    Quiet,
}

/// The Create / Edit Routine form. There is deliberately no permission or approval
/// field: routines keep the harness's native prompts (`AGENTS.md`).
pub struct RoutineDraft {
    pub editing: Option<String>,
    pub name: TextEdit,
    pub repeat: RepeatKind,
    pub days: Vec<i64>,
    pub time: TextEdit,
    pub date: TextEdit,
    pub harness: RoutineHarness,
    pub model: Option<String>,
    pub project_id: Option<String>,
    pub prompt: TextEdit,
    pub error: Option<String>,
    pub pending: bool,
}

impl RoutineDraft {
    fn blank(project_id: Option<String>, now: i64) -> Self {
        let tomorrow = format_iso(now + 86_400);
        Self {
            editing: None,
            name: TextEdit::new(""),
            repeat: RepeatKind::Weekly,
            days: vec![1, 2, 3, 4, 5],
            time: TextEdit::new("09:00"),
            date: TextEdit::new(&tomorrow[..10]),
            harness: RoutineHarness::Claude,
            model: None,
            project_id,
            prompt: TextEdit::new(""),
            error: None,
            pending: false,
        }
    }

    fn from_record(r: &RoutineRecord, now: i64) -> Self {
        let date = r
            .run_at
            .as_deref()
            .and_then(parse_iso)
            .map(|at| format_iso(at + local_offset_secs()))
            .unwrap_or_else(|| format_iso(now + 86_400));
        Self {
            editing: Some(r.routine_id.clone()),
            name: TextEdit::new(&r.name),
            repeat: if r.run_at.is_some() {
                RepeatKind::Once
            } else {
                RepeatKind::Weekly
            },
            days: r.days.clone(),
            time: TextEdit::new(&r.time),
            date: TextEdit::new(&date[..10]),
            harness: RoutineHarness::parse(&r.harness).unwrap_or(RoutineHarness::Claude),
            model: r.model.clone(),
            project_id: r.project_id.clone(),
            prompt: TextEdit::new(&r.prompt),
            error: None,
            pending: false,
        }
    }
}

pub struct RoutinesUiState {
    pub routines: Vec<RoutineRecord>,
    /// Run history per routine, newest first.
    pub runs: HashMap<String, Vec<RoutineRunRecord>>,
    /// Newest runs across every routine (`GET /api/routine-runs`).
    pub log: Vec<RoutineRunRecord>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub scope: RoutineScope,
    pub query: TextEdit,
    pub page: RoutinesPage,
    pub selected_routine: Option<String>,
    pub selected_run: Option<String>,
    pub dialog_open: bool,
    pub draft: RoutineDraft,
    pub project_combo: ComboboxState,
    pub confirm_delete: Option<String>,
    /// Fixed demo clock; `None` reads the system clock.
    pub clock: Option<i64>,
    next_local_id: u32,
}

impl RoutinesUiState {
    pub fn live() -> Self {
        Self {
            routines: Vec::new(),
            runs: HashMap::new(),
            log: Vec::new(),
            loaded: false,
            loading: false,
            error: None,
            scope: RoutineScope::All,
            query: TextEdit::new(""),
            page: RoutinesPage::List,
            selected_routine: None,
            selected_run: None,
            dialog_open: false,
            draft: RoutineDraft::blank(None, now_secs()),
            project_combo: ComboboxState::default(),
            confirm_delete: None,
            clock: None,
            next_local_id: 1,
        }
    }

    pub fn demo() -> Self {
        let (routines, runs) = demo_fixtures();
        let log = {
            let mut all: Vec<RoutineRunRecord> = runs
                .values()
                .flatten()
                .filter(|r| r.status != RoutineRunStatus::Skipped)
                .cloned()
                .collect();
            all.sort_by(|a, b| b.scheduled_for.cmp(&a.scheduled_for));
            all
        };
        Self {
            routines,
            runs,
            log,
            loaded: true,
            clock: Some(DEMO_NOW),
            draft: RoutineDraft::blank(Some("proj_patterm".into()), DEMO_NOW),
            ..Self::live()
        }
    }

    pub fn reset_for_live(&mut self) {
        *self = Self::live();
    }

    pub fn now(&self) -> i64 {
        self.clock.unwrap_or_else(now_secs)
    }

    pub fn routine(&self, id: &str) -> Option<&RoutineRecord> {
        self.routines.iter().find(|r| r.routine_id == id)
    }

    /// Runs shown on the log page: the selected routine's, or every routine's.
    pub fn visible_runs(&self) -> &[RoutineRunRecord] {
        match &self.selected_routine {
            Some(id) => self.runs.get(id).map(Vec::as_slice).unwrap_or(&[]),
            None => &self.log,
        }
    }

    pub fn selected_run_record(&self) -> Option<&RoutineRunRecord> {
        let id = self.selected_run.as_deref()?;
        self.visible_runs().iter().find(|r| r.run_id == id)
    }

    fn replace(&mut self, record: RoutineRecord) {
        if let Some(slot) = self
            .routines
            .iter_mut()
            .find(|r| r.routine_id == record.routine_id)
        {
            *slot = record;
        } else {
            self.routines.push(record);
        }
    }

    fn push_run(&mut self, run: RoutineRunRecord) {
        let list = self.runs.entry(run.routine_id.clone()).or_default();
        list.retain(|r| r.run_id != run.run_id);
        list.insert(0, run.clone());
        self.log.retain(|r| r.run_id != run.run_id);
        self.log.insert(0, run.clone());
        if let Some(routine) = self
            .routines
            .iter_mut()
            .find(|r| r.routine_id == run.routine_id)
        {
            routine.last_run = Some(run);
        }
    }
}

impl Default for RoutinesUiState {
    fn default() -> Self {
        Self::live()
    }
}

impl AppState {
    /// Routines in the current scope and search, weekly first then one-offs by time.
    pub fn visible_routines(&self) -> Vec<&RoutineRecord> {
        let q = self.routines.query.text.trim().to_lowercase();
        let project = self.selected_project_id.as_deref();
        self.routines
            .routines
            .iter()
            .filter(|r| match self.routines.scope {
                RoutineScope::All => true,
                RoutineScope::Project => r.project_id.as_deref() == project,
            })
            .filter(|r| {
                q.is_empty()
                    || r.name.to_lowercase().contains(&q)
                    || r.prompt.to_lowercase().contains(&q)
                    || r.project_name
                        .as_deref()
                        .is_some_and(|p| p.to_lowercase().contains(&q))
            })
            .collect()
    }

    /// A routine saved for a project on a paired host carries that host's name.
    pub fn routine_host(&self, r: &RoutineRecord) -> Option<String> {
        let pid = r.project_id.as_deref()?;
        self.projects
            .iter()
            .find(|p| p.id == pid)
            .and_then(|p| p.host.clone())
    }

    pub fn ensure_routines_loaded(&mut self) {
        if self.conn != ConnState::Live || self.routines.loaded || self.routines.loading {
            return;
        }
        self.refresh_routines();
    }

    pub fn refresh_routines(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        self.routines.loading = true;
        net.send(NetCommand::HttpGet {
            id: "routines:list".into(),
            path: "/api/routines".into(),
        });
        net.send(NetCommand::HttpGet {
            id: "routines:log".into(),
            path: "/api/routine-runs?limit=30".into(),
        });
        if let Some(id) = self.routines.selected_routine.clone() {
            self.fetch_routine_runs(&id);
        }
    }

    fn fetch_routine_runs(&self, routine_id: &str) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = &self.net else { return };
        net.send(NetCommand::HttpGet {
            id: format!("routines:runs:{routine_id}"),
            path: format!(
                "/api/routines/{}/runs?limit=30",
                url_encode_component(routine_id)
            ),
        });
    }

    pub fn open_routines_list(&mut self) {
        self.routines.page = RoutinesPage::List;
        self.routines.selected_run = None;
    }

    /// Opens a routine's run history, or every routine's when `routine_id` is `None`.
    pub fn open_routine_log(&mut self, routine_id: Option<&str>) {
        self.routines.page = RoutinesPage::Log;
        self.routines.selected_routine = routine_id.map(str::to_owned);
        self.routines.selected_run = self
            .routines
            .visible_runs()
            .first()
            .map(|r| r.run_id.clone());
        if let Some(id) = routine_id {
            self.fetch_routine_runs(id);
        }
    }

    pub fn select_routine_run(&mut self, run_id: &str) {
        if self.routines.selected_run.as_deref() == Some(run_id) {
            self.routines.selected_run = None;
        } else {
            self.routines.selected_run = Some(run_id.to_owned());
        }
    }

    pub fn open_new_routine(&mut self) {
        let project = match self.routines.scope {
            RoutineScope::Project => self.selected_project_id.clone(),
            RoutineScope::All => None,
        };
        self.routines.draft = RoutineDraft::blank(project, self.routines.now());
        self.routines.project_combo.close();
        self.routines.dialog_open = true;
    }

    pub fn open_edit_routine(&mut self, routine_id: &str) {
        let now = self.routines.now();
        let Some(record) = self.routines.routine(routine_id) else {
            return;
        };
        self.routines.draft = RoutineDraft::from_record(record, now);
        self.routines.project_combo.close();
        self.routines.dialog_open = true;
    }

    pub fn close_routine_dialog(&mut self) {
        self.routines.dialog_open = false;
        self.routines.project_combo.close();
        self.routines.draft.pending = false;
    }

    pub fn toggle_draft_day(&mut self, day: i64) {
        let days = &mut self.routines.draft.days;
        if let Some(pos) = days.iter().position(|d| *d == day) {
            days.remove(pos);
        } else {
            days.push(day);
            days.sort_unstable();
        }
    }

    pub fn set_draft_harness(&mut self, harness: RoutineHarness) {
        if self.routines.draft.harness != harness {
            self.routines.draft.harness = harness;
            self.routines.draft.model = None;
        }
    }

    /// Validates the draft and returns the `RoutineChanges` body to send.
    fn draft_changes(&self) -> Result<Value, String> {
        let d = &self.routines.draft;
        let name = d.name.text.trim();
        if name.is_empty() {
            return Err("Give the routine a name.".into());
        }
        let time = d.time.text.trim();
        let Some((hh, mm)) = parse_hhmm(time) else {
            return Err("Use a 24-hour time such as 16:30.".into());
        };
        let mut body = json!({
            "name": name,
            "harness": d.harness,
            "model": d.model,
            "project_id": d.project_id,
            "prompt": d.prompt.text.trim(),
        });
        match d.repeat {
            RepeatKind::Weekly => {
                if d.days.is_empty() {
                    return Err("Pick at least one day.".into());
                }
                body["days"] = json!(d.days);
                body["time"] = json!(format!("{hh:02}:{mm:02}"));
                body["run_at"] = Value::Null;
            }
            RepeatKind::Once => {
                let Some(at) = parse_date(d.date.text.trim())
                    .map(|day| day + i64::from(hh) * 3600 + i64::from(mm) * 60)
                else {
                    return Err("Use a date such as 2026-12-11.".into());
                };
                body["run_at"] = json!(format_iso_offset(at, local_offset_secs()));
            }
        }
        if let Some(tz) = local_iana_timezone() {
            body["timezone"] = json!(tz);
        }
        if d.editing.is_none() {
            body["enabled"] = json!(true);
        }
        Ok(body)
    }

    pub fn save_routine(&mut self) {
        let body = match self.draft_changes() {
            Ok(body) => body,
            Err(err) => {
                self.routines.draft.error = Some(err);
                return;
            }
        };
        self.routines.draft.error = None;
        let editing = self.routines.draft.editing.clone();

        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                self.routines.draft.error = Some("No connection to the server.".into());
                return;
            };
            self.routines.draft.pending = true;
            match editing {
                Some(id) => net.send(NetCommand::HttpPut {
                    id: format!("routines:save:{id}"),
                    path: format!("/api/routines/{}", url_encode_component(&id)),
                    body: Some(body),
                }),
                None => net.send(NetCommand::HttpPost {
                    id: "routines:save:new".into(),
                    path: "/api/routines".into(),
                    body: Some(body),
                }),
            }
            return;
        }

        // Offline demo: apply the edit locally.
        let now = self.routines.now();
        let record = self.demo_record_from_draft(now);
        self.routines.replace(record);
        self.close_routine_dialog();
    }

    fn demo_record_from_draft(&mut self, now: i64) -> RoutineRecord {
        let d = &self.routines.draft;
        let existing = d
            .editing
            .as_deref()
            .and_then(|id| self.routines.routine(id))
            .cloned();
        let routine_id = existing.as_ref().map(|r| r.routine_id.clone()).unwrap_or_else(|| {
            let id = format!("routine_local_{}", self.routines.next_local_id);
            id
        });
        let (hh, mm) = parse_hhmm(d.time.text.trim()).unwrap_or((9, 0));
        let run_at = (d.repeat == RepeatKind::Once).then(|| {
            let day = parse_date(d.date.text.trim()).unwrap_or(now + 86_400);
            format_iso(day + i64::from(hh) * 3600 + i64::from(mm) * 60)
        });
        let enabled = existing.as_ref().is_none_or(|r| r.enabled);
        let next_run_at = if !enabled {
            None
        } else if let Some(at) = &run_at {
            parse_iso(at).filter(|t| *t > now).map(format_iso)
        } else {
            next_weekly(now, &d.days, hh, mm).map(format_iso)
        };
        let project_name = d
            .project_id
            .as_deref()
            .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
            .map(|p| p.name.clone());
        let record = RoutineRecord {
            routine_id,
            name: d.name.text.trim().to_owned(),
            enabled,
            project_id: d.project_id.clone(),
            project_name,
            days: if run_at.is_some() { Vec::new() } else { d.days.clone() },
            time: format!("{hh:02}:{mm:02}"),
            timezone: existing
                .as_ref()
                .map(|r| r.timezone.clone())
                .unwrap_or_else(|| "Europe/London".into()),
            prompt: d.prompt.text.trim().to_owned(),
            harness: d.harness.as_str().to_owned(),
            preset: None,
            model: d.model.clone(),
            reasoning: None,
            service_tier: None,
            delivery: RoutineDelivery::Notification,
            delivery_bot_id: None,
            run_at,
            worktree_id: None,
            created_by: existing
                .as_ref()
                .map(|r| r.created_by.clone())
                .unwrap_or(RoutineCreator {
                    kind: RoutineCreatorType::User,
                    id: None,
                    name: None,
                }),
            next_run_at,
            last_run: existing.as_ref().and_then(|r| r.last_run.clone()),
            waiting_run: None,
            created_at: existing
                .as_ref()
                .map(|r| r.created_at.clone())
                .unwrap_or_else(|| format_iso(now)),
            updated_at: format_iso(now),
        };
        if existing.is_none() {
            self.routines.next_local_id += 1;
        }
        record
    }

    pub fn set_routine_enabled(&mut self, routine_id: &str, enabled: bool) {
        let now = self.routines.now();
        let Some(routine) = self
            .routines
            .routines
            .iter_mut()
            .find(|r| r.routine_id == routine_id)
        else {
            return;
        };
        routine.enabled = enabled;
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPut {
                    id: format!("routines:save:{routine_id}"),
                    path: format!("/api/routines/{}", url_encode_component(routine_id)),
                    body: Some(json!({ "enabled": enabled })),
                });
            }
            return;
        }
        routine.next_run_at = if !enabled {
            None
        } else if let Some(at) = &routine.run_at {
            parse_iso(at).filter(|t| *t > now).map(format_iso)
        } else {
            parse_hhmm(&routine.time)
                .and_then(|(hh, mm)| next_weekly(now, &routine.days, hh, mm))
                .map(format_iso)
        };
    }

    /// `routine_run_now` stays local (`AGENTS.md`): a paired-host routine never offers it.
    pub fn run_routine_now(&mut self, routine_id: &str) {
        let Some(routine) = self.routines.routine(routine_id) else {
            return;
        };
        if self.routine_host(routine).is_some() {
            return;
        }
        let project_id = routine.project_id.clone();
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPost {
                    id: format!("routines:run:{routine_id}"),
                    path: format!("/api/routines/{}/run", url_encode_component(routine_id)),
                    body: None,
                });
            }
            return;
        }
        let now = self.routines.now();
        let n = self.routines.next_local_id;
        self.routines.next_local_id += 1;
        let run = RoutineRunRecord {
            run_id: format!("run_local_{n}"),
            routine_id: routine_id.to_owned(),
            scheduled_for: format_iso(now),
            started_at: Some(format_iso(now)),
            reported_at: None,
            finished_at: None,
            status: RoutineRunStatus::Running,
            report_status: None,
            needs_you: false,
            excerpt: None,
            report: None,
            live: true,
            session_id: None,
            process_id: None,
            project_id,
        };
        let run_id = run.run_id.clone();
        self.routines.push_run(run);
        if self.routines.page == RoutinesPage::Log {
            self.routines.selected_run = Some(run_id);
        }
    }

    pub fn ask_delete_routine(&mut self, routine_id: &str) {
        self.routines.confirm_delete = Some(routine_id.to_owned());
    }

    pub fn cancel_delete_routine(&mut self) {
        self.routines.confirm_delete = None;
    }

    pub fn confirm_delete_routine(&mut self) {
        let Some(id) = self.routines.confirm_delete.take() else {
            return;
        };
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpDelete {
                    id: format!("routines:delete:{id}"),
                    path: format!("/api/routines/{}", url_encode_component(&id)),
                });
            }
            return;
        }
        self.remove_routine_locally(&id);
    }

    fn remove_routine_locally(&mut self, id: &str) {
        self.routines.routines.retain(|r| r.routine_id != id);
        self.routines.runs.remove(id);
        self.routines.log.retain(|r| r.routine_id != id);
        if self.routines.selected_routine.as_deref() == Some(id) {
            self.routines.selected_routine = None;
            self.routines.selected_run = None;
            self.routines.page = RoutinesPage::List;
        }
        if self.routines.draft.editing.as_deref() == Some(id) {
            self.close_routine_dialog();
        }
    }

    /// `data-changed` pushes name the topics to refetch.
    pub fn routines_on_data_changed(&mut self, payload: &Value) {
        let Some(topics) = payload.get("topics") else {
            return;
        };
        let topics: Vec<ChangeTopic> = serde_json::from_value(topics.clone()).unwrap_or_default();
        if topics.contains(&ChangeTopic::Routines) {
            self.routines.loaded = false;
            if self.tab == super::Tab::Routines {
                self.refresh_routines();
            }
        }
    }

    pub fn on_routines_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if self.conn != ConnState::Live {
            return;
        }
        let err = || error.clone().unwrap_or_else(|| "Request failed".into());
        match id {
            "routines:list" => {
                self.routines.loading = false;
                self.routines.loaded = true;
                match result.filter(|_| ok).map(serde_json::from_value::<RoutineList>) {
                    Some(Ok(list)) => {
                        self.routines.routines = list.routines;
                        self.routines.error = None;
                    }
                    Some(Err(e)) => self.routines.error = Some(format!("Bad routines reply: {e}")),
                    None => self.routines.error = Some(err()),
                }
            }
            "routines:log" => {
                if let Some(Ok(runs)) = result
                    .filter(|_| ok)
                    .map(serde_json::from_value::<RoutineRuns>)
                {
                    self.routines.log = runs.runs;
                }
            }
            _ => {
                if let Some(rid) = id.strip_prefix("routines:runs:") {
                    if let Some(Ok(runs)) = result
                        .filter(|_| ok)
                        .map(serde_json::from_value::<RoutineRuns>)
                    {
                        self.routines.runs.insert(rid.to_owned(), runs.runs);
                        if self.routines.selected_routine.as_deref() == Some(rid)
                            && self.routines.selected_run_record().is_none()
                        {
                            self.routines.selected_run = self
                                .routines
                                .visible_runs()
                                .first()
                                .map(|r| r.run_id.clone());
                        }
                    }
                } else if id.starts_with("routines:save:") {
                    self.routines.draft.pending = false;
                    match result.filter(|_| ok).map(serde_json::from_value::<RoutineRecord>) {
                        Some(Ok(record)) => {
                            let matches_draft = if id == "routines:save:new" {
                                self.routines.draft.editing.is_none()
                            } else {
                                self.routines.draft.editing.as_deref()
                                    == Some(record.routine_id.as_str())
                            };
                            self.routines.replace(record);
                            if self.routines.dialog_open && matches_draft {
                                self.close_routine_dialog();
                            }
                        }
                        _ => {
                            let message = err();
                            if self.routines.dialog_open {
                                self.routines.draft.error = Some(message);
                            } else {
                                self.routines.error = Some(message);
                                self.routines.loaded = false;
                                self.refresh_routines();
                            }
                        }
                    }
                } else if let Some(rid) = id.strip_prefix("routines:delete:") {
                    if ok {
                        let rid = rid.to_owned();
                        self.remove_routine_locally(&rid);
                    } else {
                        self.routines.error = Some(err());
                    }
                } else if id.starts_with("routines:run:") {
                    match result.filter(|_| ok).map(serde_json::from_value::<RoutineRunRecord>) {
                        Some(Ok(run)) => {
                            let run_id = run.run_id.clone();
                            self.routines.push_run(run);
                            if self.routines.page == RoutinesPage::Log {
                                self.routines.selected_run = Some(run_id);
                            }
                        }
                        _ => self.routines.error = Some(err()),
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Presentation helpers shared with `views::routines`
// ---------------------------------------------------------------------------

pub fn harness_id(h: RoutineHarness) -> HarnessId {
    match h {
        RoutineHarness::Claude => HarnessId::Claude,
        RoutineHarness::Codex => HarnessId::Codex,
        RoutineHarness::Opencode => HarnessId::OpenCode,
        RoutineHarness::Agy => HarnessId::Agy,
    }
}

pub fn harness_label(harness: &str) -> &'static str {
    match harness {
        "claude" => "Claude",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "agy" => "Antigravity",
        _ => "Agent",
    }
}

/// `runStatusLabel` from `lib/routines.ts`.
pub fn run_status_label(run: &RoutineRunRecord) -> &'static str {
    if run.needs_you {
        return "Needs you";
    }
    match run.status {
        RoutineRunStatus::Running => "Running",
        RoutineRunStatus::Skipped => "Skipped",
        RoutineRunStatus::Failed => "Failed",
        RoutineRunStatus::Reported => match run.report_status.unwrap_or_default() {
            RoutineReportStatus::Completed => "Done",
            RoutineReportStatus::Blocked => "Blocked",
            RoutineReportStatus::Failed => "Failed",
            RoutineReportStatus::NoFindings => "Nothing to report",
        },
    }
}

pub fn run_tone(run: &RoutineRunRecord) -> RunTone {
    if run.needs_you || run.report_status == Some(RoutineReportStatus::Blocked) {
        RunTone::Attention
    } else if run.status == RoutineRunStatus::Failed
        || run.report_status == Some(RoutineReportStatus::Failed)
    {
        RunTone::Danger
    } else if run.status == RoutineRunStatus::Running {
        RunTone::Active
    } else if run.status == RoutineRunStatus::Skipped
        || run.report_status == Some(RoutineReportStatus::NoFindings)
    {
        RunTone::Quiet
    } else {
        RunTone::Neutral
    }
}

const DAY_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn day_short(day: i64) -> &'static str {
    DAY_SHORT[day.rem_euclid(7) as usize]
}

pub fn describe_days(days: &[i64]) -> String {
    let mut sorted = days.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    match sorted.as_slice() {
        [] => "No days".into(),
        [0, 1, 2, 3, 4, 5, 6] => "Every day".into(),
        [1, 2, 3, 4, 5] => "Weekdays".into(),
        [0, 6] => "Weekends".into(),
        [d] => format!("{}s", day_long(*d)),
        many => many.iter().map(|d| day_short(*d)).collect::<Vec<_>>().join(", "),
    }
}

fn day_long(day: i64) -> &'static str {
    [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ][day.rem_euclid(7) as usize]
}

/// `describeSchedule` from `lib/routines.ts`.
pub fn describe_schedule(r: &RoutineRecord) -> String {
    match r.run_at.as_deref().and_then(parse_iso) {
        Some(at) => format!("Once on {}", format_when(at)),
        None => format!("{} at {}", describe_days(&r.days), r.time),
    }
}

/// The schedule as an equivalent cron line, shown in mono beside the sentence.
pub fn cron_line(r: &RoutineRecord) -> String {
    if let Some(at) = r.run_at.as_deref().and_then(parse_iso) {
        let local = at + local_offset_secs();
        let (_, m, d) = civil_from_days(local.div_euclid(86_400));
        let secs = local.rem_euclid(86_400);
        return format!("{} {} {d} {m} *", (secs / 60) % 60, secs / 3600);
    }
    let (hh, mm) = parse_hhmm(&r.time).unwrap_or((0, 0));
    let mut days = r.days.clone();
    days.sort_unstable();
    days.dedup();
    let dow = if days.len() == 7 || days.is_empty() {
        "*".to_owned()
    } else {
        compress_days(&days)
    };
    format!("{mm} {hh} * * {dow}")
}

fn compress_days(days: &[i64]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < days.len() {
        let start = days[i];
        let mut end = start;
        while i + 1 < days.len() && days[i + 1] == end + 1 {
            i += 1;
            end = days[i];
        }
        parts.push(if end - start >= 2 {
            format!("{start}-{end}")
        } else if end > start {
            format!("{start},{end}")
        } else {
            start.to_string()
        });
        i += 1;
    }
    parts.join(",")
}

/// `nextRunLabel` from `lib/routines.ts`, with absolute times.
pub fn next_run_label(r: &RoutineRecord, now: i64) -> String {
    let once_done = r.run_at.is_some()
        && r.next_run_at.is_none()
        && r.run_at.as_deref().and_then(parse_iso).is_some_and(|t| t <= now);
    if once_done {
        if let Some(run) = &r.last_run {
            return format!("Ran {}", format_when(run_time(run)));
        }
    }
    if !r.enabled {
        return "Paused".into();
    }
    match r.next_run_at.as_deref().and_then(parse_iso) {
        Some(at) if r.run_at.is_some() => format!("Runs {}", format_when(at)),
        Some(at) => format!("Next {}", format_when(at)),
        None if r.run_at.is_none() && r.days.is_empty() => "Pick at least one day".into(),
        None => "Not scheduled".into(),
    }
}

pub fn run_time(run: &RoutineRunRecord) -> i64 {
    run.reported_at
        .as_deref()
        .or(run.finished_at.as_deref())
        .or(run.started_at.as_deref())
        .and_then(parse_iso)
        .or_else(|| parse_iso(&run.scheduled_for))
        .unwrap_or(0)
}

/// `"4m 12s"`, `"1h 03m"`; running runs measure up to `now`.
pub fn run_duration(run: &RoutineRunRecord, now: i64) -> Option<String> {
    let start = run.started_at.as_deref().and_then(parse_iso)?;
    let end = run
        .finished_at
        .as_deref()
        .or(run.reported_at.as_deref())
        .and_then(parse_iso)
        .unwrap_or(now);
    Some(format_duration((end - start).max(0)))
}

pub fn format_duration(secs: i64) -> String {
    if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs / 60) % 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// `"Thu 11 Dec 16:30"` in the viewer's offset.
pub fn format_when(epoch: i64) -> String {
    let local = epoch + local_offset_secs();
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (_, m, d) = civil_from_days(days);
    format!(
        "{} {d} {} {:02}:{:02}",
        DAY_SHORT[(days + 4).rem_euclid(7) as usize],
        MONTH_SHORT[(m - 1) as usize],
        secs / 3600,
        (secs / 60) % 60
    )
}

// ---------------------------------------------------------------------------
// Clock & ISO-8601 helpers (no date crate needed on either target)
// ---------------------------------------------------------------------------

pub fn now_secs() -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        (js_sys::Date::now() / 1000.0) as i64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}

/// The viewer's UTC offset: the browser's on the web, UTC on native.
pub fn local_offset_secs() -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        -(js_sys::Date::new_0().get_timezone_offset() as i64) * 60
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

/// Best-effort client IANA timezone name (matches `Intl.DateTimeFormat().resolvedOptions().timeZone`
/// on web; reads `TZ` / `/etc/localtime` zoneinfo symlink on native Linux/macOS).
fn local_iana_timezone() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let opts = js_sys::Intl::DateTimeFormat::new(
            &js_sys::Array::new(),
            &js_sys::Object::new(),
        )
        .resolved_options();
        js_sys::Reflect::get(&opts, &wasm_bindgen::JsValue::from_str("timeZone"))
            .ok()
            .and_then(|v| v.as_string())
            .filter(|s| !s.trim().is_empty())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(tz) = std::env::var("TZ") {
            let trimmed = tz.trim().trim_start_matches(':');
            if !trimmed.is_empty() && trimmed.contains('/') {
                return Some(trimmed.to_owned());
            }
        }
        if let Ok(link) = std::fs::read_link("/etc/localtime") {
            let text = link.to_string_lossy();
            if let Some((_, zone)) = text.split_once("zoneinfo/") {
                if !zone.is_empty() {
                    return Some(zone.to_owned());
                }
            }
        }
        None
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Parses `YYYY-MM-DDTHH:MM[:SS[.fff]][Z|±HH:MM]` into Unix seconds.
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 16 {
        return None;
    }
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi) = (num(11, 13)?, num(14, 16)?);
    let mut rest = &s[16..];
    let mut sec = 0;
    if let Some(r) = rest.strip_prefix(':') {
        sec = r.get(0..2)?.parse::<i64>().ok()?;
        rest = &r[2..];
        if let Some(r) = rest.strip_prefix('.') {
            let digits = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
            rest = &r[digits..];
        }
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        tz => {
            let sign = match tz.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let oh = tz.get(1..3)?.parse::<i64>().ok()?;
            let om = tz.get(tz.len() - 2..)?.parse::<i64>().ok()?;
            sign * (oh * 3600 + om * 60)
        }
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset)
}

/// `YYYY-MM-DD` at midnight UTC.
pub fn parse_date(s: &str) -> Option<i64> {
    let mut parts = s.split('-');
    let y = parts.next()?.parse::<i64>().ok()?;
    let m = parts.next()?.parse::<i64>().ok()?;
    let d = parts.next()?.parse::<i64>().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400)
}

pub fn parse_hhmm(s: &str) -> Option<(u8, u8)> {
    let (h, m) = s.split_once(':')?;
    let h = h.parse::<u8>().ok().filter(|h| *h < 24)?;
    let m = m.parse::<u8>().ok().filter(|m| *m < 60)?;
    Some((h, m))
}

pub fn format_iso(epoch: i64) -> String {
    format_iso_offset(epoch, 0)
}

pub fn format_iso_offset(epoch: i64, offset: i64) -> String {
    let local = epoch + offset;
    let (y, m, d) = civil_from_days(local.div_euclid(86_400));
    let secs = local.rem_euclid(86_400);
    let base = format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    );
    if offset == 0 {
        format!("{base}Z")
    } else {
        let sign = if offset < 0 { '-' } else { '+' };
        let o = offset.abs();
        format!("{base}{sign}{:02}:{:02}", o / 3600, (o / 60) % 60)
    }
}

/// The next weekly occurrence strictly after `now` (UTC wall clock).
fn next_weekly(now: i64, days: &[i64], hh: u8, mm: u8) -> Option<i64> {
    if days.is_empty() {
        return None;
    }
    let today = now.div_euclid(86_400);
    (0..8)
        .map(|offset| today + offset)
        .filter(|day| days.contains(&(day + 4).rem_euclid(7)))
        .map(|day| day * 86_400 + i64::from(hh) * 3600 + i64::from(mm) * 60)
        .find(|at| *at > now)
}

// ---------------------------------------------------------------------------
// Demo fixtures (only reachable from `RoutinesUiState::demo`)
// ---------------------------------------------------------------------------

fn demo_fixtures() -> (Vec<RoutineRecord>, HashMap<String, Vec<RoutineRunRecord>>) {
    let iso = |offset: i64| format_iso(DEMO_NOW + offset);
    let h = 3600;
    let run = |routine: &str,
               id: &str,
               ago: i64,
               took: i64,
               status: RoutineRunStatus,
               report_status: Option<RoutineReportStatus>,
               report: Option<&str>| {
        let start = DEMO_NOW - ago;
        let finished = (status != RoutineRunStatus::Running).then(|| format_iso(start + took));
        RoutineRunRecord {
            run_id: id.into(),
            routine_id: routine.into(),
            scheduled_for: format_iso(start),
            started_at: (status != RoutineRunStatus::Skipped).then(|| format_iso(start)),
            reported_at: report.and(finished.clone()),
            finished_at: finished,
            status,
            report_status,
            needs_you: false,
            excerpt: report.map(|r| r.lines().next().unwrap_or_default().to_owned()),
            report: report.map(str::to_owned),
            live: status == RoutineRunStatus::Running,
            session_id: None,
            process_id: None,
            project_id: Some("proj_patterm".into()),
        }
    };

    let roundup_runs = vec![
        run(
            "routine_roundup",
            "run_roundup_3",
            22 * h + 35 * 60,
            4 * 60 + 12,
            RoutineRunStatus::Reported,
            Some(RoutineReportStatus::Completed),
            Some(
                "Daily roundup: 6 PRs merged, 2 waiting on review.\n\
                 \n\
                 - #412 Rune Wave 2 routines page (merged)\n\
                 - #409 Harvester key-expiry check (merged)\n\
                 - #407 Usage chart tooltips (needs review)\n\
                 \n\
                 $ gh pr list --state open --json number,title\n\
                 [{\"number\":407,\"title\":\"Usage chart tooltips\"}]\n\
                 \n\
                 Nothing is blocked. Next roundup Thu 11 Dec 16:30.",
            ),
        ),
        run(
            "routine_roundup",
            "run_roundup_2",
            46 * h + 35 * 60,
            3 * 60 + 48,
            RoutineRunStatus::Reported,
            Some(RoutineReportStatus::NoFindings),
            Some("Quiet day: no PRs merged and nothing waiting on you."),
        ),
        run(
            "routine_roundup",
            "run_roundup_1",
            70 * h + 35 * 60,
            9 * 60 + 3,
            RoutineRunStatus::Failed,
            Some(RoutineReportStatus::Failed),
            Some(
                "gh: authentication token expired.\n\
                 \n\
                 error: HTTP 401: Bad credentials (https://api.github.com/graphql)\n\
                 Run `gh auth login` to refresh the token, then re-run this routine.",
            ),
        ),
    ];
    let deps_runs = vec![
        run(
            "routine_deps",
            "run_deps_2",
            35 * 60,
            0,
            RoutineRunStatus::Running,
            None,
            None,
        ),
        run(
            "routine_deps",
            "run_deps_1",
            7 * 24 * h + 35 * 60,
            12 * 60 + 40,
            RoutineRunStatus::Reported,
            Some(RoutineReportStatus::Blocked),
            Some(
                "Blocked: `cargo update` wants `wgpu 27`, which breaks the WebGL fallback.\n\
                 \n\
                 $ cargo update --dry-run\n\
                     Updating wgpu v26.0.1 -> v27.0.0\n\
                 \n\
                 Holding the lockfile until the renderer is ported.",
            ),
        ),
    ];
    let audit_runs = vec![run(
        "routine_audit",
        "run_audit_1",
        3 * 24 * h,
        2 * 60 + 5,
        RoutineRunStatus::Reported,
        Some(RoutineReportStatus::Completed),
        Some("Safe-area audit passed on 390x844 and 430x932."),
    )];

    let user = RoutineCreator {
        kind: RoutineCreatorType::User,
        id: None,
        name: None,
    };
    let base = |id: &str, name: &str, project: Option<(&str, &str)>| RoutineRecord {
        routine_id: id.into(),
        name: name.into(),
        enabled: true,
        project_id: project.map(|(pid, _)| pid.to_owned()),
        project_name: project.map(|(_, n)| n.to_owned()),
        days: vec![1, 2, 3, 4, 5],
        time: "16:30".into(),
        timezone: "Europe/London".into(),
        prompt: String::new(),
        harness: "claude".into(),
        preset: None,
        model: None,
        reasoning: None,
        service_tier: None,
        delivery: RoutineDelivery::Notification,
        delivery_bot_id: None,
        run_at: None,
        worktree_id: None,
        created_by: user.clone(),
        next_run_at: None,
        last_run: None,
        waiting_run: None,
        created_at: iso(-30 * 24 * h),
        updated_at: iso(-2 * 24 * h),
    };

    let routines = vec![
        RoutineRecord {
            prompt: "Summarise today's merged PRs and anything waiting on review.".into(),
            model: Some("claude-opus-4-6".into()),
            next_run_at: Some(iso(h + 25 * 60)),
            last_run: roundup_runs.first().cloned(),
            ..base(
                "routine_roundup",
                "Daily PR roundup",
                Some(("proj_patterm", "patterm-desktop")),
            )
        },
        RoutineRecord {
            days: vec![1],
            time: "08:00".into(),
            harness: "codex".into(),
            model: Some("gpt-5.4".into()),
            prompt: "Run cargo update --dry-run and report breaking bumps.".into(),
            next_run_at: Some(iso(3 * 24 * h + 16 * h + 55 * 60)),
            last_run: deps_runs.first().cloned(),
            ..base(
                "routine_deps",
                "Weekly dependency sweep",
                Some(("proj_patterm", "patterm-desktop")),
            )
        },
        RoutineRecord {
            days: vec![2, 4],
            time: "10:00".into(),
            harness: "opencode".into(),
            model: Some("sonnet".into()),
            prompt: "Audit Android safe areas on the phone shell.".into(),
            next_run_at: Some(iso(4 * 24 * h + 18 * h + 55 * 60)),
            last_run: audit_runs.first().cloned(),
            ..base(
                "routine_audit",
                "Safe-area audit",
                Some(("proj_rune", "rune-ui")),
            )
        },
        RoutineRecord {
            days: Vec::new(),
            time: "09:00".into(),
            run_at: Some(iso(17 * h + 55 * 60)),
            next_run_at: Some(iso(17 * h + 55 * 60)),
            prompt: "Re-run the wasm check and post the result.".into(),
            created_by: RoutineCreator {
                kind: RoutineCreatorType::Agent,
                id: Some("sess_rune_spike".into()),
                name: Some("Rune Frontend Spike".into()),
            },
            ..base("routine_followup", "Follow up on wasm check", None)
        },
        RoutineRecord {
            enabled: false,
            days: vec![0, 6],
            time: "11:00".into(),
            harness: "agy".into(),
            prompt: "Tidy stale worktrees.".into(),
            ..base("routine_tidy", "Weekend worktree tidy", None)
        },
    ];

    let mut runs = HashMap::new();
    runs.insert("routine_roundup".to_owned(), roundup_runs);
    runs.insert("routine_deps".to_owned(), deps_runs);
    runs.insert("routine_audit".to_owned(), audit_runs);
    (routines, runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trips_and_formats() {
        assert_eq!(format_iso(DEMO_NOW), "2026-12-10T15:05:00Z");
        assert_eq!(parse_iso("2026-12-10T15:05:00Z"), Some(DEMO_NOW));
        assert_eq!(parse_iso("2026-12-10T16:05:00.123+01:00"), Some(DEMO_NOW));
        assert_eq!(format_when(DEMO_NOW), "Thu 10 Dec 15:05");
        assert_eq!(format_duration(252), "4m 12s");
        assert_eq!(format_duration(3_780), "1h 03m");
    }

    #[test]
    fn schedules_describe_as_sentences_and_cron() {
        let s = RoutinesUiState::demo();
        let roundup = s.routine("routine_roundup").unwrap();
        assert_eq!(describe_schedule(roundup), "Weekdays at 16:30");
        assert_eq!(cron_line(roundup), "30 16 * * 1-5");
        let audit = s.routine("routine_audit").unwrap();
        assert_eq!(cron_line(audit), "0 10 * * 2,4");
        assert_eq!(next_weekly(DEMO_NOW, &[4], 16, 30), Some(DEMO_NOW + 5_100));
    }
}
