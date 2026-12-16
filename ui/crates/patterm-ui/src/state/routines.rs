//! Automations (`RoutinesPage.vue`) and their run reports (`RoutineLogPage.vue`).
//!
//! An automation is either a zero-token Psychoscript check (`code`) or a scheduled
//! prompt, fired by an interval, a cron line or a one-shot time, and it wakes a bot,
//! a live session or a fresh agent. Live mode reads and writes `/api/automations` and
//! `/api/automation-runs` through `NetClient`; demo mode edits the same records locally
//! and never touches the network. Fixtures exist only in [`RoutinesUiState::demo`].
//!
//! The wire types are `patterm_protocol::automations`, shared with the server.

use std::collections::HashMap;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::routines::{
    RoutineCreator, RoutineCreatorType, RoutineDelivery, RoutineHarness, RoutineReportStatus,
    RoutineRunStatus,
};
use rune::TextEdit;
use rune_kit::ComboboxState;
use serde_json::{Value, json};

use super::hosts::{HostList, HostPin, HostScope};
use super::{AppState, ConnState, url_encode_component};
use crate::net::NetCommand;

/// Automations and their reports offer the hosts Vue's Routines page does: connected and
/// sharing their agents.
pub const ROUTINE_HOSTS: HostList = HostList::SharingAgents;

/// Fixed demo clock (`2026-12-10T15:05:00Z`) so offline snapshots stay deterministic.
pub const DEMO_NOW: i64 = 1_796_915_100;

/// Runs a list or log request asks for at once.
const PAGE: usize = 30;

// ---------------------------------------------------------------------------
// Wire types (`/api/automations`, `/api/automation-runs`)
// ---------------------------------------------------------------------------

pub use patterm_protocol::automations::{
    AutomationAction, AutomationList, AutomationOutcome, AutomationRecord, AutomationRunRecord,
    AutomationRuns, AutomationStatus, AutomationTarget, AutomationTrigger,
};

/// Whether an automation runs a zero-token Psychoscript check rather than a prompt.
pub fn is_code(action: &AutomationAction) -> bool {
    matches!(action, AutomationAction::Code { .. })
}

/// Title-case status label for badges.
pub fn status_label(status: AutomationStatus) -> &'static str {
    match status {
        AutomationStatus::Active => "Active",
        AutomationStatus::Paused => "Paused",
        AutomationStatus::Done => "Done",
    }
}

/// A listed automation: the server's record plus display fields derived from it.
/// Derefs to the record, so it reads like one.
#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    pub record: AutomationRecord,
    /// Wall-clock `HH:MM` the trigger fires at, for weekly cron lines and one-shots;
    /// empty for intervals and irregular cron lines. Never sent.
    pub time: String,
}

impl From<AutomationRecord> for Routine {
    fn from(record: AutomationRecord) -> Self {
        let time = trigger_time(&record.trigger);
        Self { record, time }
    }
}

impl std::ops::Deref for Routine {
    type Target = AutomationRecord;
    fn deref(&self) -> &AutomationRecord {
        &self.record
    }
}

impl std::ops::DerefMut for Routine {
    fn deref_mut(&mut self) -> &mut AutomationRecord {
        &mut self.record
    }
}

// ---------------------------------------------------------------------------
// UI state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutineScope {
    Project,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutinesPage {
    List,
    /// Run reports, for every automation or the selected one.
    Log,
}

/// What an automation does when it fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    /// A Psychoscript check: zero tokens until it returns something to report.
    Code,
    Prompt,
}

/// How the draft's trigger is edited. `Weekly` and `Once` are friendly editors that
/// compile to a cron line and an `at` timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerKind {
    Weekly,
    Every,
    Cron,
    Once,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    Bot,
    Session,
    Spawn,
}

/// Status colour roles: colour only where the user should look (`automationOutcomeTone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunTone {
    Neutral,
    Active,
    Attention,
    Danger,
    Quiet,
    Fired,
    Success,
}

/// The Create / Edit Automation form. There is deliberately no permission or approval
/// field: runs keep the harness's native prompts (`AGENTS.md`).
pub struct RoutineDraft {
    pub editing: Option<String>,
    /// The host the dialog opened for; its save goes there or nowhere.
    pub pin: HostPin,
    pub name: TextEdit,
    pub action: ActionKind,
    pub code: TextEdit,
    pub prompt: TextEdit,
    pub trigger: TriggerKind,
    pub days: Vec<i64>,
    pub time: TextEdit,
    pub date: TextEdit,
    pub every: TextEdit,
    pub cron: TextEdit,
    pub timezone: TextEdit,
    pub expires: TextEdit,
    /// Timezone and expiry sit behind a disclosure so the form fits a laptop screen.
    pub advanced: bool,
    pub target: TargetKind,
    pub bot_id: String,
    pub process_id: TextEdit,
    pub harness: RoutineHarness,
    pub model: Option<String>,
    pub delivery: RoutineDelivery,
    pub project_id: Option<String>,
    pub active: bool,
    pub error: Option<String>,
    pub pending: bool,
}

impl RoutineDraft {
    fn blank(project_id: Option<String>, now: i64) -> Self {
        let tomorrow = format_iso((local_day(now) + 1) * 86_400);
        Self {
            editing: None,
            pin: HostScope::default().pin(),
            name: TextEdit::new(""),
            action: ActionKind::Prompt,
            code: TextEdit::new(""),
            prompt: TextEdit::new(""),
            trigger: TriggerKind::Weekly,
            days: vec![1, 2, 3, 4, 5],
            time: TextEdit::new("09:00"),
            date: TextEdit::new(&tomorrow[..10]),
            every: TextEdit::new("5m"),
            cron: TextEdit::new("*/15 * * * *"),
            timezone: TextEdit::new(local_iana_timezone().unwrap_or_else(|| "UTC".into())),
            expires: TextEdit::new(""),
            advanced: false,
            target: TargetKind::Bot,
            bot_id: "assistant".into(),
            process_id: TextEdit::new(""),
            harness: RoutineHarness::Claude,
            model: None,
            delivery: RoutineDelivery::Notification,
            project_id,
            active: true,
            error: None,
            pending: false,
        }
    }

    fn from_record(r: &AutomationRecord, now: i64) -> Self {
        let mut d = Self::blank(r.project_id.clone(), now);
        d.editing = Some(r.id.clone());
        d.name = TextEdit::new(&r.name);
        d.active = r.status == AutomationStatus::Active;
        if !r.timezone.is_empty() {
            d.timezone = TextEdit::new(&r.timezone);
        }
        d.expires = TextEdit::new(r.expires_at.as_deref().unwrap_or(""));
        d.advanced = r.expires_at.is_some();
        match &r.action {
            AutomationAction::Code { code, .. } => {
                d.action = ActionKind::Code;
                d.code = TextEdit::new(code);
            }
            AutomationAction::Prompt { prompt } => {
                d.action = ActionKind::Prompt;
                d.prompt = TextEdit::new(prompt);
            }
        }
        match &r.trigger {
            AutomationTrigger::Every { every, .. } => {
                d.trigger = TriggerKind::Every;
                d.every = TextEdit::new(every);
            }
            AutomationTrigger::Cron { cron, .. } => match parse_weekly_cron(cron) {
                Some((days, hh, mm)) => {
                    d.trigger = TriggerKind::Weekly;
                    d.days = days;
                    d.time = TextEdit::new(format!("{hh:02}:{mm:02}"));
                    d.cron = TextEdit::new(cron);
                }
                None => {
                    d.trigger = TriggerKind::Cron;
                    d.cron = TextEdit::new(cron);
                }
            },
            AutomationTrigger::At { at, .. } => {
                d.trigger = TriggerKind::Once;
                if let Some(t) = parse_iso(at) {
                    let local = format_iso(t + offset_at(t, &d.timezone.text));
                    d.date = TextEdit::new(&local[..10]);
                    d.time = TextEdit::new(&local[11..16]);
                }
            }
        }
        match &r.target {
            AutomationTarget::WakeBot { bot_id } => {
                d.target = TargetKind::Bot;
                d.bot_id = bot_id.clone();
            }
            AutomationTarget::WakeSession { process_id } => {
                d.target = TargetKind::Session;
                d.process_id = TextEdit::new(process_id);
            }
            AutomationTarget::SpawnAgent {
                harness,
                model,
                delivery,
                ..
            } => {
                d.target = TargetKind::Spawn;
                d.harness = *harness;
                d.model = model.clone();
                d.delivery = *delivery;
            }
        }
        d
    }
}

pub struct RoutinesUiState {
    pub routines: Vec<Routine>,
    /// Run history per automation, newest first.
    pub runs: HashMap<String, Vec<AutomationRunRecord>>,
    /// Newest runs across every automation (`GET /api/automation-runs`).
    pub log: Vec<AutomationRunRecord>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub scope: RoutineScope,
    pub query: TextEdit,
    pub page: RoutinesPage,
    /// The Reports filter: one automation's runs, or every automation's when `None`.
    pub selected_routine: Option<String>,
    pub selected_run: Option<String>,
    /// A report fetched by id, such as from a notification for a run older than the cached
    /// page (`openRequestedReport` in `RoutinesPage.vue`). Until it arrives nothing else is
    /// selected, so a refreshed list never stands in for it.
    pub awaiting_run: Option<String>,
    pub dialog_open: bool,
    pub draft: RoutineDraft,
    pub project_combo: ComboboxState,
    /// The automation awaiting delete confirmation, with the host it was asked on.
    pub confirm_delete: Option<String>,
    confirm_pin: Option<HostPin>,
    /// This host or a connected paired host (`?host=` in `RoutinesPage.vue`). Every request
    /// is fenced to the choice, and every write is pinned to the host it was made on.
    pub host: HostScope,
    /// The chosen paired host's model catalogue, for the editor; `None` on this host,
    /// which uses Settings' catalogue.
    pub host_models: Option<patterm_protocol::harnesses::HarnessModelCatalog>,
    /// The automation whose Run now is awaiting the server: further presses wait for it,
    /// and nothing is sent again on its behalf.
    pub running_now: Option<String>,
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
            awaiting_run: None,
            dialog_open: false,
            draft: RoutineDraft::blank(None, now_secs()),
            project_combo: ComboboxState::default(),
            confirm_delete: None,
            confirm_pin: None,
            host: HostScope::default(),
            host_models: None,
            running_now: None,
            clock: None,
            next_local_id: 1,
        }
    }

    pub fn demo() -> Self {
        let (routines, runs) = demo_fixtures();
        let log = {
            let mut all: Vec<AutomationRunRecord> = runs
                .values()
                .flatten()
                .filter(|r| r.status != RoutineRunStatus::Skipped)
                .cloned()
                .collect();
            all.sort_by_key(|r| std::cmp::Reverse(run_time(r)));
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

    pub fn routine(&self, id: &str) -> Option<&Routine> {
        self.routines.iter().find(|r| r.id == id)
    }

    /// Runs shown on the Reports page: the selected automation's, or every automation's.
    pub fn visible_runs(&self) -> &[AutomationRunRecord] {
        match &self.selected_routine {
            Some(id) => self.runs.get(id).map(Vec::as_slice).unwrap_or(&[]),
            None => &self.log,
        }
    }

    pub fn selected_run_record(&self) -> Option<&AutomationRunRecord> {
        let id = self.selected_run.as_deref()?;
        self.visible_runs().iter().find(|r| r.id == id)
    }

    fn replace(&mut self, record: AutomationRecord) {
        let record = Routine::from(record);
        if let Some(slot) = self.routines.iter_mut().find(|r| r.id == record.id) {
            *slot = record;
        } else {
            self.routines.insert(0, record);
        }
    }

    /// The open report when a refreshed page of runs no longer holds it: an older run opened
    /// by id stays open rather than giving way to the newest.
    fn selected_outside(&self, fresh: &[AutomationRunRecord]) -> Option<AutomationRunRecord> {
        self.selected_run_record()
            .filter(|run| fresh.iter().all(|r| r.id != run.id))
            .cloned()
    }

    fn push_run(&mut self, run: AutomationRunRecord) {
        let list = self.runs.entry(run.automation_id.clone()).or_default();
        list.retain(|r| r.id != run.id);
        list.insert(0, run.clone());
        self.log.retain(|r| r.id != run.id);
        self.log.insert(0, run.clone());
        if let Some(a) = self.routines.iter_mut().find(|r| r.id == run.automation_id) {
            a.run_count += 1;
            a.last_outcome = run.outcome;
            a.last_run_at = Some(run.scheduled_for.clone());
            a.last_run = Some(run);
        }
    }

    /// `attention` in `RoutinesPage.vue`: waiting runs, failures, and runs from the last
    /// day that need a look.
    pub fn attention(&self) -> Vec<(&Routine, Option<&AutomationRunRecord>)> {
        let now = self.now();
        self.routines
            .iter()
            .filter_map(|a| {
                if let Some(run) = &a.waiting_run {
                    return Some((a, Some(run)));
                }
                let run = a.last_run.as_ref();
                let needs = run.is_some_and(run_needs_attention);
                if !needs && a.consecutive_failures <= 0 {
                    return None;
                }
                let at = run
                    .map(run_time)
                    .unwrap_or_else(|| parse_iso(&a.updated_at).unwrap_or(0));
                (run.is_some_and(|r| r.needs_you)
                    || a.consecutive_failures > 0
                    || now - at < 86_400)
                    .then_some((a, run))
            })
            .collect()
    }
}

impl Default for RoutinesUiState {
    fn default() -> Self {
        Self::live()
    }
}

impl AppState {
    /// Automations in the current scope and search.
    pub fn visible_routines(&self) -> Vec<&Routine> {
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
                    || r.project_name
                        .as_deref()
                        .is_some_and(|p| p.to_lowercase().contains(&q))
            })
            .collect()
    }

    /// The paired host an automation belongs to: the host the page lists, or for this
    /// host's list, the paired host of its project.
    pub fn routine_host(&self, r: &AutomationRecord) -> Option<String> {
        if let Some(host) = self.routines.host.selected() {
            return Some(host.to_owned());
        }
        let pid = r.project_id.as_deref()?;
        self.projects
            .iter()
            .find(|p| p.id == pid)
            .and_then(|p| p.host.clone())
    }

    /// Bots on the page's host as `(id the host knows, name)`. A paired host's bots are
    /// listed here as `host:id`; its automations name them by their own id (`hostBots`).
    pub fn routine_bots(&self) -> Vec<(String, String)> {
        let host = self.routines.host.selected();
        self.bots
            .bots
            .iter()
            .filter(|b| b.host.as_deref() == host)
            .map(|b| {
                let id = match host {
                    Some(h) => b
                        .id
                        .strip_prefix(h)
                        .and_then(|rest| rest.strip_prefix(':'))
                        .unwrap_or(&b.id),
                    None => &b.id,
                };
                (id.to_owned(), b.name.clone())
            })
            .collect()
    }

    /// Projects an automation on the page's host may be scoped to (`projectList`): this
    /// host's own; or on a paired host's page, that host's projects as the relay names them
    /// (`host:project`) and this host's projects linked to it. A linked project is sent by
    /// its local id, as Vue sends it; the relay maps it to the paired host's project and
    /// names it locally again in replies.
    pub fn routine_projects(&self) -> Vec<&super::ProjectEntry> {
        let Some(host) = self.routines.host.selected() else {
            return self.projects.iter().filter(|p| p.host.is_none()).collect();
        };
        let linked = |id: &str| {
            self.held_workbench.as_ref().is_some_and(|held| {
                held.snapshot.projects.iter().any(|pw| {
                    pw.project.project.id == id && pw.project.remotes.iter().any(|r| r.host == host)
                })
            })
        };
        self.projects
            .iter()
            .filter(|p| match p.host.as_deref() {
                Some(h) => h == host,
                None => linked(&p.id),
            })
            .collect()
    }

    /// The editor's models for `harness` from the page's host's catalogue.
    pub fn routine_models(&self, harness: HarnessId) -> &[patterm_protocol::harnesses::HarnessModel] {
        if self.routines.host.selected().is_none() {
            return self.settings.local_catalog().providers.get(harness)
                .map(|p| p.models.as_slice()).unwrap_or_default();
        }
        self.routines
            .host_models
            .as_ref()
            .and_then(|c| c.providers.get(harness))
            .map(|p| p.models.as_slice())
            .unwrap_or(&[])
    }

    /// `describeTarget`, with bot names from the page's host's bots.
    pub fn describe_target(&self, target: &AutomationTarget) -> String {
        match target {
            AutomationTarget::WakeBot { bot_id } => {
                let name = self
                    .routine_bots()
                    .into_iter()
                    .find(|(id, _)| id == bot_id)
                    .map(|(_, name)| name)
                    .unwrap_or_else(|| {
                        if bot_id == "assistant" {
                            "Assistant".into()
                        } else {
                            bot_id.clone()
                        }
                    });
                format!("Wake {name}")
            }
            AutomationTarget::WakeSession { process_id } => {
                let name = self
                    .sessions
                    .iter()
                    .find(|s| s.process_id == *process_id)
                    .map(|s| s.title.clone())
                    .unwrap_or_else(|| process_id.clone());
                format!("Wake {name}")
            }
            AutomationTarget::SpawnAgent {
                harness,
                preset,
                model,
                ..
            } => {
                let launch = model
                    .clone()
                    .or_else(|| preset.as_ref().map(|p| format!("preset {p}")))
                    .unwrap_or_else(|| "default".into());
                format!("{} ({launch})", harness_label(harness.as_str()))
            }
        }
    }

    pub fn ensure_routines_loaded(&mut self) {
        self.ensure_hosts_loaded();
        if self.conn != ConnState::Live || self.routines.loaded || self.routines.loading {
            return;
        }
        self.refresh_routines();
    }

    /// A read on the page's host, fenced to the current host choice.
    fn routines_get(&self, id: &str, path: &str) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = &self.net else { return };
        net.send(NetCommand::HttpGet {
            id: self.routines.host.fence(id),
            path: self.routines.host.path(path),
        });
    }

    pub fn refresh_routines(&mut self) {
        if self.conn != ConnState::Live || self.net.is_none() {
            return;
        }
        self.routines.loading = true;
        self.routines_get("routines:list", "/api/automations");
        self.routines_get("routines:log", &format!("/api/automation-runs?limit={PAGE}"));
        if let Some(id) = self.routines.selected_routine.clone() {
            self.fetch_routine_runs(&id);
        }
        // A paired host's editor offers that host's models (`loadLaunchOptions`).
        if self.routines.host.selected().is_some() && self.routines.host_models.is_none() {
            self.routines_get("routines:models", "/api/harnesses/models");
        }
    }

    fn fetch_routine_runs(&self, automation_id: &str) {
        self.routines_get(
            &format!("routines:runs:{automation_id}"),
            &format!(
                "/api/automation-runs?automation_id={}&limit={PAGE}",
                url_encode_component(automation_id)
            ),
        );
    }

    /// Show another host's automations (`selectHost`): nothing from the previous host stays
    /// on screen, its open dialog and confirmation close, and replies to its requests,
    /// writes included, are dropped. Returns whether the host changed.
    pub fn select_routines_host(&mut self, host: Option<String>) -> bool {
        if !self.routines.host.select(host) {
            return false;
        }
        let r = &mut self.routines;
        r.routines.clear();
        r.runs.clear();
        r.log.clear();
        r.loaded = false;
        r.loading = false;
        r.error = None;
        r.selected_routine = None;
        r.selected_run = None;
        r.awaiting_run = None;
        r.confirm_delete = None;
        r.confirm_pin = None;
        r.host_models = None;
        r.running_now = None;
        self.close_routine_dialog();
        self.ensure_hosts_loaded();
        self.refresh_routines();
        true
    }

    /// The socket closed: replies still owed are dropped, so a late one cannot land after
    /// the reconnect; the page reads its host again when it next shows.
    pub(crate) fn routines_on_disconnect(&mut self) {
        self.routines.host.refence();
        // A Run now still owed is not sent again; the list shows whether it started.
        self.routines.running_now = None;
        self.routines.loading = false;
        self.routines.loaded = false;
        if self.routines.draft.pending {
            self.routines.draft.pending = false;
            self.routines.draft.error =
                Some("The connection dropped before the server answered. Check the list before saving again.".into());
        }
    }

    /// Where a write goes: the pinned host's `path`, or `None` with the page's error set
    /// when that host changed or went offline. Local data is left as it is then.
    fn routines_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let target = self.host_write_path(ROUTINE_HOSTS, &self.routines.host, pin, path);
        if target.is_none() {
            let message = match &pin.host {
                Some(h) if self.routines.host.holds(pin) => format!("{h} is offline. Nothing was changed."),
                _ => "The page moved to another host. Nothing was changed.".into(),
            };
            if self.routines.dialog_open {
                self.routines.draft.error = Some(message);
            } else {
                self.routines.error = Some(message);
            }
        }
        target
    }

    pub fn open_routines_list(&mut self) {
        self.routines.page = RoutinesPage::List;
        self.routines.selected_run = None;
        self.routines.awaiting_run = None;
    }

    /// The toolbar's Reports toggle.
    pub fn toggle_routine_reports(&mut self) {
        match self.routines.page {
            RoutinesPage::List => self.open_routine_log(None),
            RoutinesPage::Log => self.open_routines_list(),
        }
    }

    /// Opens an automation's run reports, or every automation's when `routine_id` is `None`.
    pub fn open_routine_log(&mut self, routine_id: Option<&str>) {
        self.routines.page = RoutinesPage::Log;
        self.routines.awaiting_run = None;
        self.routines.selected_routine = routine_id.map(str::to_owned);
        self.routines.selected_run = self.routines.visible_runs().first().map(|r| r.id.clone());
        if let Some(id) = routine_id {
            self.fetch_routine_runs(id);
        }
    }

    /// Opens Reports on one run, such as from the Needs attention list.
    pub fn open_routine_run(&mut self, automation_id: &str, run_id: &str) {
        self.open_routine_log(Some(automation_id));
        if self.routines.visible_runs().iter().all(|r| r.id != run_id) {
            self.open_routine_log(None);
        }
        self.routines.selected_run = Some(run_id.to_owned());
    }

    pub fn select_routine_run(&mut self, run_id: &str) {
        self.routines.awaiting_run = None;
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
        let project = project.filter(|id| self.routine_projects().iter().any(|p| p.id == *id));
        self.routines.draft = RoutineDraft::blank(project, self.routines.now());
        self.routines.draft.pin = self.routines.host.pin();
        if let Some((id, _)) = self.routine_bots().into_iter().next() {
            self.routines.draft.bot_id = id;
        }
        self.routines.project_combo.close();
        self.routines.dialog_open = true;
    }

    pub fn open_edit_routine(&mut self, routine_id: &str) {
        let now = self.routines.now();
        let Some(record) = self.routines.routine(routine_id) else {
            return;
        };
        self.routines.draft = RoutineDraft::from_record(record, now);
        self.routines.draft.pin = self.routines.host.pin();
        self.routines.project_combo.close();
        self.routines.dialog_open = true;
        self.fetch_routine_runs(routine_id);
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

    /// Switches the trigger editor, carrying a weekly schedule into the cron field.
    pub fn set_draft_trigger(&mut self, kind: TriggerKind) {
        let d = &mut self.routines.draft;
        if d.trigger == TriggerKind::Weekly
            && kind == TriggerKind::Cron
            && !d.days.is_empty()
            && let Some((hh, mm)) = parse_hhmm(d.time.text.trim())
        {
            d.cron = TextEdit::new(weekly_cron(&d.days, hh, mm));
        }
        d.trigger = kind;
    }

    /// Validates the draft and builds its trigger.
    fn draft_trigger(&self) -> Result<AutomationTrigger, String> {
        let d = &self.routines.draft;
        let tz = Some(d.timezone.text.trim())
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        match d.trigger {
            TriggerKind::Weekly => {
                let Some((hh, mm)) = parse_hhmm(d.time.text.trim()) else {
                    return Err("Use a 24-hour time such as 16:30.".into());
                };
                if d.days.is_empty() {
                    return Err("Pick at least one day.".into());
                }
                Ok(AutomationTrigger::Cron {
                    cron: weekly_cron(&d.days, hh, mm),
                    tz,
                })
            }
            TriggerKind::Once => {
                let Some((hh, mm)) = parse_hhmm(d.time.text.trim()) else {
                    return Err("Use a 24-hour time such as 16:30.".into());
                };
                let zone = tz
                    .clone()
                    .or_else(local_iana_timezone)
                    .ok_or("Choose a time zone.")?;
                let local = format!("{}T{hh:02}:{mm:02}:00", d.date.text.trim())
                    .parse::<jiff::civil::DateTime>()
                    .map_err(|_| "Use a valid date such as 2026-12-11.")?;
                let at = schedule_zone(&zone)?.to_ambiguous_timestamp(local)
                    .unambiguous()
                    .map_err(|_| "This time is skipped or occurs twice. Choose another time or specify a UTC offset.")?;
                Ok(AutomationTrigger::At {
                    at: at.to_string(),
                    tz,
                })
            }
            TriggerKind::Every => {
                let every = d.every.text.trim();
                if parse_interval(every).is_none() {
                    return Err("Use an interval such as 30s, 5m, 1h or 1d.".into());
                }
                Ok(AutomationTrigger::Every {
                    every: every.to_owned(),
                    tz,
                })
            }
            TriggerKind::Cron => {
                let cron = d.cron.text.split_whitespace().collect::<Vec<_>>().join(" ");
                if cron.split(' ').count() != 5 {
                    return Err("A cron line has five fields, such as */15 * * * *.".into());
                }
                Ok(AutomationTrigger::Cron { cron, tz })
            }
        }
    }

    fn draft_target(&self) -> Result<AutomationTarget, String> {
        let d = &self.routines.draft;
        Ok(match d.target {
            TargetKind::Bot => AutomationTarget::WakeBot {
                bot_id: if d.bot_id.is_empty() {
                    "assistant".into()
                } else {
                    d.bot_id.clone()
                },
            },
            TargetKind::Session => {
                let pid = d.process_id.text.trim();
                if pid.is_empty() {
                    return Err("Name the agent session to wake, such as process_12.".into());
                }
                AutomationTarget::WakeSession {
                    process_id: pid.to_owned(),
                }
            }
            TargetKind::Spawn => AutomationTarget::SpawnAgent {
                harness: d.harness,
                preset: None,
                model: d.model.clone(),
                reasoning: None,
                service_tier: None,
                worktree_id: None,
                delivery: d.delivery,
                delivery_bot_id: None,
            },
        })
    }

    /// The draft's action. Scripts are immutable once created, so an edit keeps the
    /// saved code and pinned capability approvals.
    fn draft_action(&self) -> AutomationAction {
        let d = &self.routines.draft;
        if let Some(existing) = d
            .editing
            .as_deref()
            .and_then(|id| self.routines.routine(id))
            .filter(|r| is_code(&r.action))
        {
            return existing.action.clone();
        }
        match d.action {
            ActionKind::Code => AutomationAction::Code {
                code: d.code.text.clone(),
                args: None,
            },
            ActionKind::Prompt => AutomationAction::Prompt {
                prompt: d.prompt.text.trim().to_owned(),
            },
        }
    }

    /// Validates the draft and returns the `AutomationCreate` / `AutomationUpdate` body.
    fn draft_changes(&self) -> Result<Value, String> {
        let d = &self.routines.draft;
        let name = d.name.text.trim();
        if name.is_empty() {
            return Err("Give the automation a name.".into());
        }
        let trigger = self.draft_trigger()?;
        let target = self.draft_target()?;
        let action = self.draft_action();
        let timezone = Some(d.timezone.text.trim().to_owned())
            .filter(|t| !t.is_empty())
            .or_else(local_iana_timezone)
            .unwrap_or_else(|| "UTC".into());
        let expires = d.expires.text.trim();
        let mut body = json!({
            "name": name,
            "trigger": trigger,
            "timezone": timezone,
            "target": target,
        });
        match d
            .editing
            .as_deref()
            .and_then(|id| self.routines.routine(id))
        {
            None => {
                body["action"] = json!(action);
                body["enabled"] = json!(d.active);
                if let Some(pid) = &d.project_id {
                    body["project_id"] = json!(pid);
                }
                if !expires.is_empty() {
                    body["expires"] = json!(expires);
                }
            }
            Some(existing) => {
                body["project_id"] = json!(d.project_id);
                body["expires"] = if expires.is_empty() {
                    Value::Null
                } else {
                    json!(expires)
                };
                if !is_code(&action) {
                    body["action"] = json!(action);
                }
                if existing.status != AutomationStatus::Done {
                    body["status"] = json!(if d.active {
                        AutomationStatus::Active
                    } else {
                        AutomationStatus::Paused
                    });
                }
            }
        }
        Ok(body)
    }

    pub fn save_routine(&mut self) {
        if !self.can_mutate() {
            return;
        }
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
            let pin = self.routines.draft.pin.clone();
            let path = match &editing {
                Some(id) => format!("/api/automations/{}", url_encode_component(id)),
                None => "/api/automations".into(),
            };
            let Some(path) = self.routines_write_path(&pin, &path) else {
                return;
            };
            let Some(net) = self.net.clone() else {
                self.routines.draft.error = Some("No connection to the server.".into());
                return;
            };
            self.routines.draft.pending = true;
            match editing {
                Some(id) => net.send(NetCommand::HttpPut {
                    id: self.routines.host.fence(&format!("routines:save:{id}")),
                    path,
                    body: Some(body),
                }),
                None => net.send(NetCommand::HttpPost {
                    id: self.routines.host.fence("routines:save:new"),
                    path,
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

    fn demo_record_from_draft(&mut self, now: i64) -> AutomationRecord {
        let trigger = self.draft_trigger().unwrap_or(AutomationTrigger::Every {
            every: "1h".into(),
            tz: None,
        });
        let target = self.draft_target().unwrap_or(AutomationTarget::WakeBot {
            bot_id: "assistant".into(),
        });
        let action = self.draft_action();
        let d = &self.routines.draft;
        let existing = d
            .editing
            .as_deref()
            .and_then(|id| self.routines.routine(id))
            .cloned();
        let id = existing
            .as_ref()
            .map(|r| r.id.clone())
            .unwrap_or_else(|| format!("automation_local_{}", self.routines.next_local_id));
        let status = match existing.as_ref().map(|r| r.status) {
            Some(AutomationStatus::Done) => AutomationStatus::Done,
            _ if d.active => AutomationStatus::Active,
            _ => AutomationStatus::Paused,
        };
        let project_name = d
            .project_id
            .as_deref()
            .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
            .map(|p| p.name.clone());
        let expires = d.expires.text.trim();
        let record = AutomationRecord {
            id,
            project_id: d.project_id.clone(),
            project_name,
            name: d.name.text.trim().to_owned(),
            status,
            next_run_at: if status == AutomationStatus::Active {
                next_fire(&trigger, now).map(format_iso)
            } else {
                None
            },
            trigger,
            timezone: d.timezone.text.trim().to_owned(),
            expires_at: (!expires.is_empty()).then(|| expires.to_owned()),
            script_hash: existing.as_ref().and_then(|r| r.script_hash.clone()),
            approved_capabilities: existing
                .as_ref()
                .map(|r| r.approved_capabilities.clone())
                .unwrap_or_default(),
            state: existing.as_ref().and_then(|r| r.state.clone()),
            run_count: existing.as_ref().map_or(0, |r| r.run_count),
            consecutive_failures: existing.as_ref().map_or(0, |r| r.consecutive_failures),
            last_run_at: existing.as_ref().and_then(|r| r.last_run_at.clone()),
            last_outcome: existing.as_ref().and_then(|r| r.last_outcome),
            last_output: existing.as_ref().and_then(|r| r.last_output.clone()),
            created_by: existing
                .as_ref()
                .map(|r| r.created_by.clone())
                .unwrap_or(RoutineCreator {
                    kind: RoutineCreatorType::User,
                    id: None,
                    name: None,
                }),
            last_run: existing.as_ref().and_then(|r| r.last_run.clone()),
            waiting_run: existing.as_ref().and_then(|r| r.waiting_run.clone()),
            created_at: existing
                .as_ref()
                .map(|r| r.created_at.clone())
                .unwrap_or_else(|| format_iso(now)),
            updated_at: format_iso(now),
            action,
            target,
        };
        if existing.is_none() {
            self.routines.next_local_id += 1;
        }
        record
    }

    /// The row switch: `active` ⇄ `paused`. A finished one-shot stays `done`.
    pub fn set_routine_enabled(&mut self, routine_id: &str, enabled: bool) {
        if !self.can_mutate() {
            return;
        }
        let now = self.routines.now();
        if self.routines.routine(routine_id).is_none_or(|a| a.status == AutomationStatus::Done) {
            return;
        }
        let live = self.conn == ConnState::Live;
        let path = if live {
            let pin = self.routines.host.pin();
            let path = format!("/api/automations/{}", url_encode_component(routine_id));
            match self.routines_write_path(&pin, &path) {
                Some(path) => Some(path),
                None => return,
            }
        } else {
            None
        };
        let Some(a) = self
            .routines
            .routines
            .iter_mut()
            .find(|r| r.id == routine_id)
        else {
            return;
        };
        let status = if enabled {
            AutomationStatus::Active
        } else {
            AutomationStatus::Paused
        };
        a.status = status;
        if self.routines.draft.editing.as_deref() == Some(routine_id) {
            self.routines.draft.active = enabled;
        }
        if let Some(path) = path {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPut {
                    id: self.routines.host.fence(&format!("routines:toggle:{routine_id}")),
                    path,
                    body: Some(json!({ "status": status })),
                });
            }
            return;
        }
        a.next_run_at = if enabled {
            next_fire(&a.trigger, now).map(format_iso)
        } else {
            None
        };
    }

    /// Whether the user may start `a` now from this page. On a connected host's own page the
    /// owner's explicit Run now goes to that host (`automation_run_now` in the relay's owner
    /// UI allowlist, as Vue's dialog sends it). Agents' `routine_run_now` stays local
    /// (`AGENTS.md`), and this host's page never runs an automation of a paired host's project.
    pub fn can_run_routine_now(&self, a: &AutomationRecord) -> bool {
        self.routines.host.selected().is_some() || self.routine_host(a).is_none()
    }

    /// One explicit Run now, pinned to the page's host. It is sent once: presses while it is
    /// in flight do nothing, and a failure is shown rather than retried.
    pub fn run_routine_now(&mut self, routine_id: &str) {
        if !self.can_mutate() || self.routines.running_now.is_some() {
            return;
        }
        let Some(a) = self.routines.routine(routine_id) else {
            return;
        };
        if !self.can_run_routine_now(a) {
            return;
        }
        let project_id = a.project_id.clone();
        let is_code = is_code(&a.action);
        if self.conn == ConnState::Live {
            let pin = self.routines.host.pin();
            let path = format!("/api/automations/{}/run", url_encode_component(routine_id));
            let Some(path) = self.routines_write_path(&pin, &path) else {
                return;
            };
            if let Some(net) = &self.net {
                self.routines.running_now = Some(routine_id.to_owned());
                net.send(NetCommand::HttpPost {
                    id: self.routines.host.fence(&format!("routines:run:{routine_id}")),
                    path,
                    body: None,
                });
            }
            return;
        }
        let now = self.routines.now();
        let n = self.routines.next_local_id;
        self.routines.next_local_id += 1;
        // A demo script check returns null at once; a prompt wakes its target.
        let run = AutomationRunRecord {
            id: format!("run_local_{n}"),
            automation_id: routine_id.to_owned(),
            scheduled_for: format_iso(now),
            started_at: Some(format_iso(now)),
            reported_at: None,
            finished_at: is_code.then(|| format_iso(now)),
            duration_ms: is_code.then_some(42),
            status: if is_code {
                RoutineRunStatus::Reported
            } else {
                RoutineRunStatus::Running
            },
            outcome: is_code.then_some(AutomationOutcome::Quiet),
            output: is_code.then(|| "null (quiet, 0 tokens)".to_owned()),
            state_changed: false,
            report_status: None,
            needs_you: false,
            excerpt: None,
            report: None,
            live: !is_code,
            session_id: None,
            process_id: None,
            project_id,
        };
        let run_id = run.id.clone();
        self.routines.push_run(run);
        if self.routines.page == RoutinesPage::Log {
            self.routines.selected_run = Some(run_id);
        }
    }

    pub fn ask_delete_routine(&mut self, routine_id: &str) {
        self.routines.confirm_delete = Some(routine_id.to_owned());
        self.routines.confirm_pin = Some(self.routines.host.pin());
    }

    pub fn cancel_delete_routine(&mut self) {
        self.routines.confirm_delete = None;
        self.routines.confirm_pin = None;
    }

    pub fn confirm_delete_routine(&mut self) {
        if !self.can_mutate() {
            return;
        }
        let Some(id) = self.routines.confirm_delete.take() else {
            return;
        };
        let pin = self.routines.confirm_pin.take();
        if self.conn == ConnState::Live {
            let Some(pin) = pin else { return };
            let path = format!("/api/automations/{}", url_encode_component(&id));
            let Some(path) = self.routines_write_path(&pin, &path) else {
                return;
            };
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpDelete {
                    id: self.routines.host.fence(&format!("routines:delete:{id}")),
                    path,
                });
            }
            return;
        }
        self.remove_routine_locally(&id);
    }

    fn remove_routine_locally(&mut self, id: &str) {
        self.routines.routines.retain(|r| r.id != id);
        self.routines.runs.remove(id);
        self.routines.log.retain(|r| r.automation_id != id);
        if self.routines.selected_routine.as_deref() == Some(id) {
            self.routines.selected_routine = None;
            self.routines.selected_run = None;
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
        // This host's change topics say nothing about a paired host's automations (Vue
        // refreshes on `routines` only for this host).
        if topics.contains(&ChangeTopic::Routines) && self.routines.host.selected().is_none() {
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
        // A reply for an earlier host choice or connection is dropped, writes included.
        let Some(id) = self.routines.host.admit(id) else {
            return;
        };
        let err = || error.clone().unwrap_or_else(|| "Request failed".into());
        match id {
            "routines:models" => {
                self.routines.host_models = result.filter(|_| ok).and_then(|v| serde_json::from_value(v).ok());
            }
            "routines:list" => {
                self.routines.loading = false;
                self.routines.loaded = true;
                match result
                    .filter(|_| ok)
                    .map(serde_json::from_value::<AutomationList>)
                {
                    Some(Ok(list)) => {
                        self.routines.routines =
                            list.automations.into_iter().map(Routine::from).collect();
                        self.routines.error = None;
                    }
                    Some(Err(e)) => {
                        self.routines.error = Some(format!("Bad automations reply: {e}"))
                    }
                    None => self.routines.error = Some(err()),
                }
            }
            "routines:log" => {
                if let Some(Ok(runs)) = result
                    .filter(|_| ok)
                    .map(serde_json::from_value::<AutomationRuns>)
                {
                    let kept = self
                        .routines
                        .selected_routine
                        .is_none()
                        .then(|| self.routines.selected_outside(&runs.runs))
                        .flatten();
                    self.routines.log = runs.runs;
                    self.routines.log.extend(kept);
                    if self.routines.page == RoutinesPage::Log
                        && self.routines.awaiting_run.is_none()
                        && self.routines.selected_routine.is_none()
                        && self.routines.selected_run_record().is_none()
                    {
                        self.routines.selected_run =
                            self.routines.log.first().map(|r| r.id.clone());
                    }
                }
            }
            _ => {
                if let Some(rid) = id.strip_prefix("routines:runs:") {
                    if let Some(Ok(runs)) = result
                        .filter(|_| ok)
                        .map(serde_json::from_value::<AutomationRuns>)
                    {
                        let mut list = runs.runs;
                        if self.routines.selected_routine.as_deref() == Some(rid) {
                            let kept = self.routines.selected_outside(&list);
                            list.extend(kept);
                        }
                        self.routines.runs.insert(rid.to_owned(), list);
                        if self.routines.page == RoutinesPage::Log
                            && self.routines.awaiting_run.is_none()
                            && self.routines.selected_routine.as_deref() == Some(rid)
                            && self.routines.selected_run_record().is_none()
                        {
                            self.routines.selected_run =
                                self.routines.visible_runs().first().map(|r| r.id.clone());
                        }
                    }
                } else if id.starts_with("routines:save:") {
                    self.routines.draft.pending = false;
                    match result
                        .filter(|_| ok)
                        .map(serde_json::from_value::<AutomationRecord>)
                    {
                        Some(Ok(record)) => {
                            let matches_draft = if id == "routines:save:new" {
                                self.routines.draft.editing.is_none()
                            } else {
                                self.routines.draft.editing.as_deref() == Some(record.id.as_str())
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
                } else if id.starts_with("routines:toggle:") {
                    // A row switch never closes or rewrites an open dialog.
                    match result
                        .filter(|_| ok)
                        .map(serde_json::from_value::<AutomationRecord>)
                    {
                        Some(Ok(record)) => self.routines.replace(record),
                        _ => {
                            self.routines.error = Some(err());
                            self.routines.loaded = false;
                            self.refresh_routines();
                        }
                    }
                } else if let Some(rid) = id.strip_prefix("routines:delete:") {
                    if ok {
                        let rid = rid.to_owned();
                        self.remove_routine_locally(&rid);
                    } else {
                        self.routines.error = Some(err());
                    }
                } else if let Some(rid) = id.strip_prefix("routines:run:") {
                    if self.routines.running_now.as_deref() == Some(rid) {
                        self.routines.running_now = None;
                    }
                    match result
                        .filter(|_| ok)
                        .map(serde_json::from_value::<AutomationRunRecord>)
                    {
                        Some(Ok(run)) => {
                            let run_id = run.id.clone();
                            self.routines.push_run(run);
                            if self.routines.page == RoutinesPage::Log {
                                self.routines.selected_run = Some(run_id);
                            }
                        }
                        _ => {
                            let message = err();
                            if self.routines.dialog_open {
                                self.routines.draft.error = Some(message);
                            } else {
                                self.routines.error = Some(message);
                            }
                        }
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

/// `automationOutcomeLabel` from `lib/automations.ts`.
pub fn outcome_label(
    outcome: Option<AutomationOutcome>,
    run: Option<&AutomationRunRecord>,
) -> &'static str {
    if run.is_some_and(|r| r.needs_you) {
        return "Needs you";
    }
    if run.is_some_and(|r| r.status == RoutineRunStatus::Running) {
        return "Running";
    }
    match outcome {
        Some(AutomationOutcome::Quiet) => return "Quiet",
        Some(AutomationOutcome::Fired) => return "Fired",
        Some(AutomationOutcome::Skipped) => return "Skipped",
        Some(AutomationOutcome::Failed) => return "Failed",
        None => {}
    }
    let Some(run) = run else { return "Never run" };
    match run.status {
        RoutineRunStatus::Skipped => "Skipped",
        RoutineRunStatus::Failed => "Failed",
        _ => match run.report_status {
            Some(RoutineReportStatus::Blocked) => "Blocked",
            Some(RoutineReportStatus::NoFindings) => "Quiet",
            Some(RoutineReportStatus::Failed) => "Failed",
            _ => "Done",
        },
    }
}

/// `automationOutcomeTone` from `lib/automations.ts`.
pub fn outcome_tone(
    outcome: Option<AutomationOutcome>,
    run: Option<&AutomationRunRecord>,
) -> RunTone {
    if outcome == Some(AutomationOutcome::Failed) || run.is_some_and(run_needs_attention) {
        RunTone::Danger
    } else if run.is_some_and(|r| r.status == RoutineRunStatus::Running) {
        RunTone::Active
    } else if outcome == Some(AutomationOutcome::Fired) {
        RunTone::Fired
    } else if outcome == Some(AutomationOutcome::Skipped)
        || run.is_some_and(|r| r.status == RoutineRunStatus::Skipped)
    {
        RunTone::Attention
    } else {
        RunTone::Neutral
    }
}

pub fn status_tone(status: AutomationStatus) -> RunTone {
    match status {
        AutomationStatus::Active => RunTone::Success,
        AutomationStatus::Paused => RunTone::Neutral,
        AutomationStatus::Done => RunTone::Quiet,
    }
}

/// `automationRunNeedsAttention` from `lib/automations.ts`.
pub fn run_needs_attention(run: &AutomationRunRecord) -> bool {
    run.needs_you
        || run.outcome == Some(AutomationOutcome::Failed)
        || run.status == RoutineRunStatus::Failed
        || matches!(
            run.report_status,
            Some(RoutineReportStatus::Blocked | RoutineReportStatus::Failed)
        )
}

/// `describeTrigger`, with weekly cron lines read out as a sentence.
pub fn describe_trigger(trigger: &AutomationTrigger) -> String {
    match trigger {
        AutomationTrigger::At { at, .. } => match parse_iso(at) {
            Some(t) => format!("Once · {}", format_when(t)),
            None => format!("Once · {at}"),
        },
        AutomationTrigger::Every { every, .. } => format!("Every {every}"),
        AutomationTrigger::Cron { cron, .. } => match parse_weekly_cron(cron) {
            Some((days, hh, mm)) => format!("{} at {hh:02}:{mm:02}", describe_days(&days)),
            None => format!("Cron · {cron}"),
        },
    }
}

/// The trigger in its raw form, shown in mono beside the sentence.
pub fn trigger_code(trigger: &AutomationTrigger) -> String {
    match trigger {
        AutomationTrigger::At { at, .. } => at.clone(),
        AutomationTrigger::Every { every, .. } => format!("every {every}"),
        AutomationTrigger::Cron { cron, .. } => cron.clone(),
    }
}

/// `nextAutomationLabel` from `lib/automations.ts`, with absolute times.
pub fn next_run_label(a: &AutomationRecord) -> String {
    match a.status {
        AutomationStatus::Done => match &a.last_run {
            Some(run) => format!("Finished {}", format_when(run_time(run))),
            None => "Done".into(),
        },
        AutomationStatus::Paused => "Paused".into(),
        AutomationStatus::Active => match a.next_run_at.as_deref() {
            None => "Not scheduled".into(),
            Some(at) => match parse_iso(at) {
                Some(t) => format!("Next · {}", format_when(t)),
                None => "Scheduled".into(),
            },
        },
    }
}

pub fn run_time(run: &AutomationRunRecord) -> i64 {
    run.reported_at
        .as_deref()
        .or(run.finished_at.as_deref())
        .or(run.started_at.as_deref())
        .and_then(parse_iso)
        .or_else(|| parse_iso(&run.scheduled_for))
        .unwrap_or(0)
}

/// `formatDurationMs`, falling back to the run's timestamps; running runs measure to `now`.
pub fn run_duration(run: &AutomationRunRecord, now: i64) -> Option<String> {
    if let Some(ms) = run.duration_ms {
        return Some(format_duration_ms(ms));
    }
    let start = run.started_at.as_deref().and_then(parse_iso)?;
    let end = run
        .finished_at
        .as_deref()
        .or(run.reported_at.as_deref())
        .and_then(parse_iso)
        .unwrap_or(now);
    Some(format_duration((end - start).max(0)))
}

pub fn format_duration_ms(ms: i64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        format_duration(ms / 1_000)
    }
}

/// What a run printed or reported: script output first, then the agent's report.
pub fn run_text(run: &AutomationRunRecord) -> Option<&str> {
    run.output
        .as_deref()
        .or(run.report.as_deref())
        .or(run.excerpt.as_deref())
}

/// `"5m"`, `"1h"`, `"30s"`, `"1d"` into seconds.
pub fn parse_interval(s: &str) -> Option<i64> {
    let s = s.trim();
    let unit = s.chars().last()?;
    let n = s[..s.len() - unit.len_utf8()].trim().parse::<i64>().ok()?;
    let mult = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => return None,
    };
    (n > 0).then_some(n * mult)
}

/// Reads `"M H * * DOW"` as a weekly schedule: days (0 = Sunday), hour, minute.
pub fn parse_weekly_cron(cron: &str) -> Option<(Vec<i64>, u8, u8)> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [m, h, "*", "*", dow] = fields.as_slice() else {
        return None;
    };
    let mm = m.parse::<u8>().ok().filter(|m| *m < 60)?;
    let hh = h.parse::<u8>().ok().filter(|h| *h < 24)?;
    let mut days = Vec::new();
    if *dow == "*" {
        days.extend(0..7);
    } else {
        for part in dow.split(',') {
            match part.split_once('-') {
                Some((a, b)) => {
                    let (a, b) = (a.parse::<i64>().ok()?, b.parse::<i64>().ok()?);
                    if a > b || b > 7 {
                        return None;
                    }
                    days.extend(a..=b);
                }
                None => days.push(part.parse::<i64>().ok().filter(|d| *d <= 7)?),
            }
        }
    }
    let mut days: Vec<i64> = days.into_iter().map(|d| d % 7).collect();
    days.sort_unstable();
    days.dedup();
    Some((days, hh, mm))
}

pub fn weekly_cron(days: &[i64], hh: u8, mm: u8) -> String {
    let mut days = days.to_vec();
    days.sort_unstable();
    days.dedup();
    let dow = if days.len() == 7 || days.is_empty() {
        "*".to_owned()
    } else {
        compress_days(&days)
    };
    format!("{mm} {hh} * * {dow}")
}

fn trigger_time(trigger: &AutomationTrigger) -> String {
    match trigger {
        AutomationTrigger::Cron { cron, .. } => parse_weekly_cron(cron)
            .map(|(_, hh, mm)| format!("{hh:02}:{mm:02}"))
            .unwrap_or_default(),
        AutomationTrigger::At { at, tz } => parse_iso(at)
            .map(|t| {
                format_iso(
                    t + tz
                        .as_deref()
                        .map_or_else(|| local_offset_at(t), |z| offset_at(t, z)),
                )[11..16]
                    .to_owned()
            })
            .unwrap_or_default(),
        AutomationTrigger::Every { .. } => String::new(),
    }
}

/// The next time a trigger fires strictly after `now`, where the client can tell.
fn next_fire(trigger: &AutomationTrigger, now: i64) -> Option<i64> {
    match trigger {
        AutomationTrigger::At { at, .. } => parse_iso(at).filter(|t| *t > now),
        AutomationTrigger::Every { every, .. } => parse_interval(every).map(|s| now + s),
        AutomationTrigger::Cron { cron, tz } => {
            let (days, hh, mm) = parse_weekly_cron(cron)?;
            let zone = schedule_zone(tz.as_deref().unwrap_or("UTC")).ok()?;
            let local = zone.to_datetime(jiff::Timestamp::from_second(now).ok()?);
            let seconds = jiff::tz::TimeZone::UTC
                .to_timestamp(local)
                .ok()?
                .as_second();
            let next = next_weekly(seconds, &days, hh, mm)?;
            let target =
                jiff::tz::TimeZone::UTC.to_datetime(jiff::Timestamp::from_second(next).ok()?);
            Some(zone.to_timestamp(target).ok()?.as_second())
        }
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
        many => many
            .iter()
            .map(|d| day_short(*d))
            .collect::<Vec<_>>()
            .join(", "),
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
    format_calendar(epoch + local_offset_at(epoch))
}

pub fn format_calendar(local: i64) -> String {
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

fn schedule_zone(zone: &str) -> Result<jiff::tz::TimeZone, String> {
    let name = zone.trim();
    if name.starts_with(['+', '-']) {
        let digits = name[1..].replace(':', "");
        if (matches!(name.len(), 3 | 5) && !name.contains(':')
            || name.len() == 6 && name.as_bytes()[3] == b':')
            && matches!(digits.len(), 2 | 4)
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            let h = digits[..2].parse::<i32>().unwrap();
            let m = digits[2..].parse::<i32>().unwrap_or(0);
            if h < 24 && m < 60 {
                let sign = if name.starts_with('-') { -1 } else { 1 };
                return jiff::tz::Offset::from_seconds(sign * (h * 3600 + m * 60))
                    .map(jiff::tz::TimeZone::fixed)
                    .map_err(|e| e.to_string());
            }
        }
        return Err("Use a UTC offset such as +02:00.".into());
    }
    jiff::tz::TimeZone::get(name).map_err(|_| format!("Unknown time zone: {name}"))
}

fn offset_at(epoch: i64, zone: &str) -> i64 {
    let Ok(ts) = jiff::Timestamp::from_second(epoch) else {
        return 0;
    };
    schedule_zone(zone).map_or(0, |z| i64::from(z.to_offset(ts).seconds()))
}

pub fn local_offset_at(epoch: i64) -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(epoch as f64 * 1000.0));
        -(date.get_timezone_offset() as i64) * 60
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        jiff::Timestamp::from_second(epoch).map_or(0, |ts| {
            i64::from(jiff::tz::TimeZone::system().to_offset(ts).seconds())
        })
    }
}

pub fn local_offset_secs() -> i64 {
    local_offset_at(now_secs())
}

pub fn local_day(epoch: i64) -> i64 {
    (epoch + local_offset_at(epoch)).div_euclid(86_400)
}

/// Best-effort client IANA timezone name (matches `Intl.DateTimeFormat().resolvedOptions().timeZone`
/// on web; reads `TZ` / `/etc/localtime` zoneinfo symlink on native Linux/macOS).
pub(super) fn local_iana_timezone() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let opts = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new())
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

/// The next weekly occurrence strictly after `now` (both represented as wall clock seconds).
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

fn demo_fixtures() -> (Vec<Routine>, HashMap<String, Vec<AutomationRunRecord>>) {
    let iso = |offset: i64| format_iso(DEMO_NOW + offset);
    let h = 3600;
    #[allow(clippy::too_many_arguments)]
    let run = |automation: &str,
               id: &str,
               ago: i64,
               took: i64,
               status: RoutineRunStatus,
               outcome: Option<AutomationOutcome>,
               report_status: Option<RoutineReportStatus>,
               text: Option<&str>| {
        let start = DEMO_NOW - ago;
        let finished = (status != RoutineRunStatus::Running).then(|| format_iso(start + took));
        let is_script = outcome.is_some();
        AutomationRunRecord {
            id: id.into(),
            automation_id: automation.into(),
            scheduled_for: format_iso(start),
            started_at: (status != RoutineRunStatus::Skipped).then(|| format_iso(start)),
            reported_at: (!is_script).then_some(()).and(text).and(finished.clone()),
            finished_at: finished,
            duration_ms: (status != RoutineRunStatus::Running).then_some(took * 1_000),
            status,
            outcome,
            output: if is_script {
                text.map(str::to_owned)
            } else {
                None
            },
            state_changed: is_script && outcome == Some(AutomationOutcome::Fired),
            report_status,
            needs_you: false,
            excerpt: if is_script {
                None
            } else {
                text.map(|r| r.lines().next().unwrap_or_default().to_owned())
            },
            report: if is_script {
                None
            } else {
                text.map(str::to_owned)
            },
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
            None,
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
            None,
            Some(RoutineReportStatus::NoFindings),
            Some("Quiet day: no PRs merged and nothing waiting on you."),
        ),
        run(
            "routine_roundup",
            "run_roundup_1",
            70 * h + 35 * 60,
            9 * 60 + 3,
            RoutineRunStatus::Failed,
            None,
            Some(RoutineReportStatus::Failed),
            Some(
                "gh: authentication token expired.\n\
                 \n\
                 error: HTTP 401: Bad credentials (https://api.github.com/graphql)\n\
                 Run `gh auth login` to refresh the token, then re-run this automation.",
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
            None,
        ),
        run(
            "routine_deps",
            "run_deps_1",
            7 * 24 * h + 35 * 60,
            12 * 60 + 40,
            RoutineRunStatus::Reported,
            None,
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
    let audit_runs = vec![
        run(
            "routine_audit",
            "run_audit_2",
            5 * 60,
            1,
            RoutineRunStatus::Reported,
            Some(AutomationOutcome::Quiet),
            None,
            Some("null"),
        ),
        run(
            "routine_audit",
            "run_audit_1",
            3 * h,
            2,
            RoutineRunStatus::Reported,
            Some(AutomationOutcome::Fired),
            None,
            Some("\"CI failed on main: wasm32 check (run 8812)\""),
        ),
    ];
    let ci_runs = vec![run(
        "routine_ci",
        "run_ci_1",
        40 * 60,
        1,
        RoutineRunStatus::Failed,
        Some(AutomationOutcome::Failed),
        None,
        Some("TypeError: fetch failed (api.github.com unreachable)"),
    )];

    let user = RoutineCreator {
        kind: RoutineCreatorType::User,
        id: None,
        name: None,
    };
    let spawn = |harness: RoutineHarness, model: Option<&str>| AutomationTarget::SpawnAgent {
        harness,
        preset: None,
        model: model.map(str::to_owned),
        reasoning: None,
        service_tier: None,
        worktree_id: None,
        delivery: RoutineDelivery::Notification,
        delivery_bot_id: None,
    };
    let cron = |c: &str| AutomationTrigger::Cron {
        cron: c.into(),
        tz: Some("Europe/London".into()),
    };
    let prompt = |p: &str| AutomationAction::Prompt { prompt: p.into() };
    let base = |id: &str, name: &str, project: Option<(&str, &str)>| AutomationRecord {
        id: id.into(),
        project_id: project.map(|(pid, _)| pid.to_owned()),
        project_name: project.map(|(_, n)| n.to_owned()),
        name: name.into(),
        status: AutomationStatus::Active,
        trigger: cron("30 16 * * 1-5"),
        timezone: "Europe/London".into(),
        expires_at: None,
        action: prompt(""),
        target: AutomationTarget::WakeBot {
            bot_id: "assistant".into(),
        },
        script_hash: None,
        approved_capabilities: Vec::new(),
        state: None,
        run_count: 0,
        consecutive_failures: 0,
        next_run_at: None,
        last_run_at: None,
        last_outcome: None,
        last_output: None,
        created_by: user.clone(),
        last_run: None,
        waiting_run: None,
        created_at: iso(-30 * 24 * h),
        updated_at: iso(-2 * 24 * h),
    };
    let last = |runs: &[AutomationRunRecord]| runs.first().cloned();

    let routines = vec![
        AutomationRecord {
            action: prompt("Summarise today's merged PRs and anything waiting on review."),
            target: spawn(RoutineHarness::Claude, Some("claude-opus-4-6")),
            next_run_at: Some(iso(h + 25 * 60)),
            run_count: 3,
            last_run: last(&roundup_runs),
            ..base(
                "routine_roundup",
                "Daily PR roundup",
                Some(("proj_patterm", "patterm-desktop")),
            )
        },
        AutomationRecord {
            trigger: cron("0 8 * * 1"),
            action: prompt("Run cargo update --dry-run and report breaking bumps."),
            target: spawn(RoutineHarness::Codex, Some("gpt-5.4")),
            next_run_at: Some(iso(3 * 24 * h + 16 * h + 55 * 60)),
            run_count: 2,
            last_run: last(&deps_runs),
            ..base(
                "routine_deps",
                "Weekly dependency sweep",
                Some(("proj_patterm", "patterm-desktop")),
            )
        },
        AutomationRecord {
            trigger: AutomationTrigger::Every {
                every: "5m".into(),
                tz: None,
            },
            action: AutomationAction::Code {
                code: "const runs = await fetch('https://api.github.com/repos/o/r/actions/runs');\n\
                       const failed = runs.workflow_runs.find((r) => r.conclusion === 'failure');\n\
                       if (!failed || failed.id === state.last) return null;\n\
                       return { prompt: `CI failed on main: ${failed.name}`, state: { last: failed.id } };"
                    .into(),
                args: None,
            },
            script_hash: Some("9f2c4be17a03d4c5e6f7a8b9".into()),
            approved_capabilities: vec!["fetch".into()],
            state: Some(json!({ "last": 8812 })),
            next_run_at: Some(iso(5 * 60)),
            run_count: 214,
            last_outcome: Some(AutomationOutcome::Quiet),
            last_run: last(&audit_runs),
            ..base(
                "routine_audit",
                "Watch CI on main",
                Some(("proj_rune", "rune-ui")),
            )
        },
        AutomationRecord {
            trigger: AutomationTrigger::Every {
                every: "15m".into(),
                tz: None,
            },
            action: AutomationAction::Code {
                code: "const pr = await patterm.reference_list({ target_type: 'session' });\n\
                       return pr.items.length ? null : 'No PR linked yet';"
                    .into(),
                args: None,
            },
            approved_capabilities: vec!["fetch".into(), "patterm.reference_list".into()],
            next_run_at: Some(iso(14 * 60)),
            run_count: 31,
            consecutive_failures: 2,
            last_outcome: Some(AutomationOutcome::Failed),
            last_output: Some("TypeError: fetch failed".into()),
            last_run: last(&ci_runs),
            ..base(
                "routine_ci",
                "Nudge when a PR is missing",
                Some(("proj_patterm", "patterm-desktop")),
            )
        },
        AutomationRecord {
            trigger: AutomationTrigger::At {
                at: iso(17 * h + 55 * 60),
                tz: Some("Europe/London".into()),
            },
            action: prompt("Re-run the wasm check and post the result."),
            target: AutomationTarget::WakeSession {
                process_id: "process_7".into(),
            },
            next_run_at: Some(iso(17 * h + 55 * 60)),
            created_by: RoutineCreator {
                kind: RoutineCreatorType::Agent,
                id: Some("sess_rune_spike".into()),
                name: Some("Rune Frontend Spike".into()),
            },
            ..base("routine_followup", "Follow up on wasm check", None)
        },
        AutomationRecord {
            status: AutomationStatus::Paused,
            trigger: cron("0 11 * * 0,6"),
            action: prompt("Tidy stale worktrees."),
            target: spawn(RoutineHarness::Agy, None),
            ..base("routine_tidy", "Weekend worktree tidy", None)
        },
    ];
    let routines = routines.into_iter().map(Routine::from).collect();

    let mut runs = HashMap::new();
    runs.insert("routine_roundup".to_owned(), roundup_runs);
    runs.insert("routine_deps".to_owned(), deps_runs);
    runs.insert("routine_audit".to_owned(), audit_runs);
    runs.insert("routine_ci".to_owned(), ci_runs);
    (routines, runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correctness_wall_clock_uses_scheduled_zone_and_date() {
        let mut app = AppState::demo();
        app.routines.draft.trigger = TriggerKind::Once;
        app.routines.draft.timezone = TextEdit::new("Europe/Berlin");
        for (day, time, expected) in [
            ("2027-01-14", "09:00", Some("2027-01-14T08:00:00Z")),
            ("2027-07-14", "09:00", Some("2027-07-14T07:00:00Z")),
            ("2027-02-29", "09:00", None),
            ("2027-03-28", "02:30", None),
            ("2027-10-31", "02:30", None),
        ] {
            app.routines.draft.date = TextEdit::new(day);
            app.routines.draft.time = TextEdit::new(time);
            let actual = app.draft_trigger().ok().map(|trigger| {
                assert_eq!(trigger_time(&trigger), time);
                let AutomationTrigger::At { at, .. } = trigger else {
                    panic!()
                };
                at
            });
            assert_eq!(actual.as_deref(), expected, "{day}");
        }
        app.routines.draft.timezone = TextEdit::new("+02:00");
        let AutomationTrigger::At { at, .. } = app.draft_trigger().unwrap() else {
            panic!()
        };
        assert_eq!(at, "2027-10-31T00:30:00Z");
        assert!(schedule_zone("+0::2").is_err());
    }

    #[test]
    fn iso_round_trips_and_formats() {
        assert_eq!(format_iso(DEMO_NOW), "2026-12-10T15:05:00Z");
        assert_eq!(parse_iso("2026-12-10T15:05:00Z"), Some(DEMO_NOW));
        assert_eq!(parse_iso("2026-12-10T16:05:00.123+01:00"), Some(DEMO_NOW));
        assert_eq!(format_calendar(DEMO_NOW), "Thu 10 Dec 15:05");
        assert_eq!(format_duration(252), "4m 12s");
        assert_eq!(format_duration(3_780), "1h 03m");
        assert_eq!(format_duration_ms(420), "420ms");
        assert_eq!(format_duration_ms(1_500), "1.5s");
    }

    #[test]
    fn triggers_describe_as_sentences_and_round_trip_weekly_cron() {
        let s = RoutinesUiState::demo();
        let roundup = s.routine("routine_roundup").unwrap();
        assert_eq!(describe_trigger(&roundup.trigger), "Weekdays at 16:30");
        assert_eq!(roundup.time, "16:30");
        let audit = s.routine("routine_audit").unwrap();
        assert_eq!(describe_trigger(&audit.trigger), "Every 5m");
        assert_eq!(audit.time, "");
        assert_eq!(parse_weekly_cron("0 10 * * 2,4"), Some((vec![2, 4], 10, 0)));
        assert_eq!(parse_weekly_cron("*/15 * * * *"), None);
        assert_eq!(weekly_cron(&[1, 2, 3, 4, 5], 16, 30), "30 16 * * 1-5");
        assert_eq!(weekly_cron(&[0, 6], 11, 0), "0 11 * * 0,6");
        assert_eq!(
            describe_trigger(&AutomationTrigger::Cron {
                cron: "*/15 * * * *".into(),
                tz: None
            }),
            "Cron · */15 * * * *"
        );
        assert_eq!(parse_interval("5m"), Some(300));
        assert_eq!(parse_interval("1d"), Some(86_400));
        assert_eq!(parse_interval("soon"), None);
        assert_eq!(next_weekly(DEMO_NOW, &[4], 16, 30), Some(DEMO_NOW + 5_100));
    }

    /// A paired host's automations (`?host=` in `RoutinesPage.vue`): choosing it clears
    /// this host's records and dialog; replies from before the choice, or from before a
    /// disconnect, are dropped, writes included; a write goes only to the host its dialog
    /// or confirmation opened on and is refused, leaving local data alone, once that host
    /// is offline or the page moved; the editor offers that host's bots and projects; and
    /// this host's change pushes do not refresh it.
    #[test]
    fn paired_host_automations_are_fenced_and_pinned() {
        let hosts = |state: &str| {
            serde_json::from_value(json!({
                "self": { "host_id": "h_me", "name": "desk" },
                "accepts_pairing": false, "pairing_blocked": null, "password_set": false,
                "peers": [{
                    "host_id": "h_work", "name": "work", "direction": "outbound", "url": null,
                    "grant_id": null, "show_agents": true, "created_at": "2026-12-01T00:00:00Z",
                    "last_connected_at": null, "last_error": null,
                    "link": { "state": state, "error": null, "since": "2026-12-01T00:00:00Z" },
                    "projects": [],
                }],
            }))
            .ok()
        };
        let (fixtures, _) = demo_fixtures();
        let record = |id: &str| {
            let mut r = fixtures[0].record.clone();
            r.id = id.into();
            r
        };
        let list = |ids: &[&str]| {
            serde_json::to_value(AutomationList { automations: ids.iter().map(|i| record(i)).collect() }).unwrap()
        };
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.settings.hosts = hosts("connected");
        s.projects.push(super::super::ProjectEntry {
            id: "work:proj_w".into(),
            name: "Remote project".into(),
            path: "/srv/w".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: Some("work".into()),
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        });
        assert!(s.host_options(ROUTINE_HOSTS, None).len() == 2, "This host and work");

        // A local reply still owed when the user picks `work`.
        let stale_list = s.routines.host.fence("routines:list");
        let stale_save = s.routines.host.fence("routines:save:new");
        s.open_new_routine();
        assert!(s.routines.dialog_open);
        assert!(s.select_routines_host(Some("work".into())));
        assert!(!s.select_routines_host(Some("work".into())), "the same host changes nothing");
        assert!(s.routines.routines.is_empty() && s.routines.log.is_empty());
        assert!(!s.routines.dialog_open, "the local dialog closes");
        assert_eq!(s.routines.host.path("/api/automations"), "/api/automations?host=work");
        s.on_routines_reply(&stale_list, true, Some(list(&["local_a"])), None);
        s.on_routines_reply(&stale_save, true, Some(serde_json::to_value(record("local_b")).unwrap()), None);
        assert!(s.routines.routines.is_empty(), "late local replies never land on work's page");
        s.on_routines_reply(&s.routines.host.fence("routines:list"), true, Some(list(&["work_a"])), None);
        assert_eq!(s.routines.routines.len(), 1);
        assert_eq!(s.routine_host(&s.routines.routines[0]).as_deref(), Some("work"));

        // The editor offers work's projects only, and its bots by work's own ids.
        assert_eq!(s.routine_projects().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["work:proj_w"]);
        // A local project linked to work is offered too, by its local id, which the relay
        // maps to work's project (`remotes` in `projectList`); unlinked ones are not.
        let linked = s.projects.iter().find(|p| p.host.is_none()).unwrap().id.clone();
        s.held_workbench = Some(super::super::HeldWorkbench {
            epoch: "e".into(),
            version: 1,
            snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                projects: vec![serde_json::from_value(json!({
                    "project": { "id": linked, "name": "Linked", "path": "/l", "logo": null,
                        "kind": "workspace", "contextRevision": 0,
                        "remotes": [{ "host": "work", "projectId": "work:proj_l", "contextRevision": 0 }] },
                    "processes": [], "worktrees": [], "timers": [],
                }))
                .unwrap()],
                harnesses: vec![],
                sidebar_state: Default::default(),
                terminal_available: true,
            },
        });
        let offered: Vec<&str> = s.routine_projects().iter().map(|p| p.id.as_str()).collect();
        assert!(offered.contains(&linked.as_str()) && offered.contains(&"work:proj_w"), "{offered:?}");
        assert_eq!(offered.len(), 2, "unlinked local projects stay off work's page: {offered:?}");
        s.selected_project_id = Some(linked.clone());
        s.routines.scope = RoutineScope::Project;
        s.open_new_routine();
        assert_eq!(s.routines.draft.project_id.as_deref(), Some(linked.as_str()), "a linked project stays selected");
        s.close_routine_dialog();
        s.routines.scope = RoutineScope::All;
        s.bots.bots.retain(|b| b.host.is_none());
        let mut remote = s.bots.bots[0].clone();
        remote.id = "work:assistant".into();
        remote.name = "Work assistant".into();
        remote.host = Some("work".into());
        s.bots.bots.push(remote);
        assert_eq!(s.routine_bots(), [("assistant".to_owned(), "Work assistant".to_owned())]);
        assert_eq!(
            s.describe_target(&AutomationTarget::WakeBot { bot_id: "assistant".into() }),
            "Wake Work assistant"
        );

        // A dialog opened on work: the page moving away drops its save and its reply.
        s.open_edit_routine("work_a");
        let pin = s.routines.draft.pin.clone();
        assert_eq!(pin.host.as_deref(), Some("work"));
        assert_eq!(
            s.host_write_path(ROUTINE_HOSTS, &s.routines.host, &pin, "/api/automations/work_a"),
            Some("/api/automations/work_a?host=work".into())
        );
        let work_toggle = s.routines.host.fence("routines:toggle:work_a");
        // Work going offline refuses writes rather than sending them to this host.
        s.settings.hosts = hosts("offline");
        assert!(s.host_options(ROUTINE_HOSTS, Some("work")).contains(&rune_kit::SelectOption::new("work", "work (offline)")), "the offline host stays chosen and visible");
        assert_eq!(s.routines.host.selected(), Some("work"), "never falls back to this host");
        let before = s.routines.routines[0].status;
        s.set_routine_enabled("work_a", before != AutomationStatus::Active);
        assert_eq!(s.routines.routines[0].status, before, "a refused write changes nothing here");
        s.save_routine();
        assert!(!s.routines.draft.pending);
        assert!(s.routines.draft.error.as_deref().is_some_and(|e| e.contains("work is offline")), "{:?}", s.routines.draft.error);
        s.ask_delete_routine("work_a");
        s.confirm_delete_routine();
        assert_eq!(s.routines.routines.len(), 1, "no delete on an offline host");
        // Run now on work's own page is the owner's explicit request to work, refused
        // while work is offline; nothing is queued to send later.
        let work_a = s.routines.routines[0].record.clone();
        assert!(s.can_run_routine_now(&work_a), "work's page offers Run now");
        // The edit dialog is still open, so messages show there.
        assert!(s.routines.dialog_open);
        s.routines.draft.error = None;
        s.run_routine_now("work_a");
        assert!(s.routines.running_now.is_none());
        assert!(s.routines.draft.error.as_deref().is_some_and(|e| e.contains("work is offline")));
        // One run in flight: more presses send nothing; its reply settles it, and a stale
        // reply from before a host change or disconnect does not.
        s.settings.hosts = hosts("connected");
        let run_reply = s.routines.host.fence("routines:run:work_a");
        s.routines.running_now = Some("work_a".into());
        s.routines.draft.error = None;
        s.run_routine_now("work_a");
        assert!(s.routines.draft.error.is_none(), "a second press while running does nothing");
        s.on_routines_reply(&run_reply, false, None, Some("boom".into()));
        assert!(s.routines.running_now.is_none(), "the reply settles it");
        assert_eq!(s.routines.draft.error.as_deref(), Some("boom"), "a failure is shown, not retried");
        s.routines.running_now = Some("work_a".into());
        s.routines_on_disconnect();
        assert!(s.routines.running_now.is_none(), "a disconnect never resends it");
        s.routines.running_now = Some("work_a".into());
        s.settings.hosts = hosts("connected");
        s.ask_delete_routine("work_a");
        assert!(s.select_routines_host(None));
        assert!(s.routines.confirm_delete.is_none(), "a confirmation closes with its host");
        assert!(s.routines.running_now.is_none(), "a host change forgets a pending run");
        // This host's page still never runs an automation of a paired host's project.
        let mut paired_project = record("local_on_work_project");
        paired_project.project_id = Some("work:proj_w".into());
        assert!(!s.can_run_routine_now(&paired_project));
        s.on_routines_reply(&work_toggle, true, Some(serde_json::to_value(record("work_a")).unwrap()), None);
        assert!(s.routines.routines.is_empty(), "work's late toggle reply is dropped");

        // A disconnect drops replies still owed on the same host.
        let owed = s.routines.host.fence("routines:list");
        s.routines.draft.pending = true;
        s.routines_on_disconnect();
        assert!(!s.routines.draft.pending && s.routines.draft.error.is_some());
        s.on_routines_reply(&owed, true, Some(list(&["local_a"])), None);
        assert!(s.routines.routines.is_empty(), "a reply from the old socket is dropped");

        // This host's `routines` push refreshes this host only.
        assert!(s.select_routines_host(Some("work".into())));
        s.routines.loaded = true;
        s.routines_on_data_changed(&json!({ "topics": ["routines"] }));
        assert!(s.routines.loaded, "a local change push leaves work's page alone");
        s.select_routines_host(None);
        s.routines.loaded = true;
        s.routines_on_data_changed(&json!({ "topics": ["routines"] }));
        assert!(!s.routines.loaded);
    }

    #[test]
    fn live_list_reply_takes_protocol_records_and_derives_times() {
        // Records serialised by the server's own `patterm_protocol::automations` types.
        let (fixtures, _) = demo_fixtures();
        let records: Vec<AutomationRecord> = fixtures.into_iter().map(|r| r.record).collect();
        let payload = serde_json::to_value(AutomationList {
            automations: records.clone(),
        })
        .unwrap();
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.routines.routines.clear();
        s.on_routines_reply(&s.routines.host.fence("routines:list"), true, Some(payload), None);
        assert!(s.routines.error.is_none(), "{:?}", s.routines.error);
        let got: Vec<&AutomationRecord> = s.routines.routines.iter().map(|r| &r.record).collect();
        assert_eq!(got, records.iter().collect::<Vec<_>>());
        let roundup = s.routines.routine("routine_roundup").unwrap();
        assert_eq!(roundup.time, "16:30");
        assert_eq!(status_label(roundup.status), "Active");
    }

    #[test]
    fn automations_and_runs_deserialize_from_the_api() {
        let list: AutomationList = serde_json::from_value(json!({
            "automations": [
                {
                    "id": "auto_1", "project_id": null, "project_name": null,
                    "name": "Watch CI", "status": "active",
                    "trigger": { "type": "every", "every": "5m" },
                    "timezone": "Europe/London", "expires_at": null,
                    "action": { "type": "code", "code": "return null;" },
                    "target": { "type": "wake_bot", "bot_id": "assistant" },
                    "script_hash": "abc", "approved_capabilities": ["fetch"],
                    "state": { "n": 1 }, "run_count": 4, "consecutive_failures": 0,
                    "next_run_at": "2026-12-10T15:10:00Z", "last_run_at": null,
                    "last_outcome": "quiet", "last_output": null,
                    "created_by": { "type": "user", "id": null, "name": null },
                    "last_run": null, "waiting_run": null,
                    "created_at": "2026-12-01T09:00:00Z", "updated_at": "2026-12-10T09:00:00Z"
                },
                {
                    "id": "auto_2", "project_id": "proj_patterm", "project_name": "patterm",
                    "name": "Roundup", "status": "paused",
                    "trigger": { "type": "cron", "cron": "30 16 * * 1-5", "tz": "Europe/London" },
                    "timezone": "Europe/London", "expires_at": "2027-01-01T00:00:00Z",
                    "action": { "type": "prompt", "prompt": "Summarise the day." },
                    "target": { "type": "spawn_agent", "harness": "claude", "model": "opus",
                                "delivery": "assistant" },
                    "script_hash": null, "approved_capabilities": [], "state": null,
                    "run_count": 0, "consecutive_failures": 0, "next_run_at": null,
                    "last_run_at": null, "last_outcome": null, "last_output": null,
                    "created_by": { "type": "agent", "id": "s1", "name": "Spike" },
                    "last_run": null, "waiting_run": null,
                    "created_at": "2026-12-01T09:00:00Z", "updated_at": "2026-12-10T09:00:00Z"
                }
            ]
        }))
        .expect("automation list parses");
        assert_eq!(list.automations.len(), 2);
        let code = &list.automations[0];
        assert!(is_code(&code.action));
        assert_eq!(code.last_outcome, Some(AutomationOutcome::Quiet));
        let prompt = Routine::from(list.automations[1].clone());
        assert_eq!(prompt.status, AutomationStatus::Paused);
        assert_eq!(prompt.time, "16:30");
        assert!(matches!(
            prompt.target,
            AutomationTarget::SpawnAgent {
                harness: RoutineHarness::Claude,
                delivery: RoutineDelivery::Assistant,
                ..
            }
        ));

        let runs: AutomationRuns = serde_json::from_value(json!({
            "runs": [{
                "id": "run_1", "automation_id": "auto_1",
                "scheduled_for": "2026-12-10T15:00:00Z",
                "started_at": "2026-12-10T15:00:00Z", "reported_at": null,
                "finished_at": "2026-12-10T15:00:01Z", "duration_ms": 42,
                "status": "reported", "outcome": "fired",
                "output": "CI failed", "state_changed": true,
                "report_status": null, "needs_you": false, "excerpt": null,
                "report": null, "live": false, "session_id": null,
                "process_id": null, "project_id": null
            }]
        }))
        .expect("automation runs parse");
        let run = &runs.runs[0];
        assert_eq!(outcome_label(run.outcome, Some(run)), "Fired");
        assert_eq!(outcome_tone(run.outcome, Some(run)), RunTone::Fired);
        assert_eq!(run_duration(run, DEMO_NOW).as_deref(), Some("42ms"));
        assert_eq!(run_text(run), Some("CI failed"));
    }

    #[test]
    fn attention_lists_failures_and_blocked_runs() {
        let s = RoutinesUiState::demo();
        let ids: Vec<&str> = s.attention().iter().map(|(a, _)| a.id.as_str()).collect();
        assert!(
            ids.contains(&"routine_ci"),
            "consecutive failures need attention"
        );
        assert!(
            !ids.contains(&"routine_audit"),
            "quiet checks stay out of the way"
        );
    }

    #[test]
    fn demo_creates_prompt_and_code_automations_and_toggles_them() {
        let mut s = AppState::demo();
        let before = s.routines.routines.len();

        // A scheduled prompt that wakes a fresh agent once a week.
        s.open_new_routine();
        s.routines.draft.name = TextEdit::new("Friday wrap-up");
        s.routines.draft.action = ActionKind::Prompt;
        s.routines.draft.prompt = TextEdit::new("Summarise the week.");
        s.routines.draft.days = vec![5];
        s.routines.draft.time = TextEdit::new("17:00");
        s.routines.draft.target = TargetKind::Spawn;
        s.set_draft_harness(RoutineHarness::Codex);
        s.save_routine();
        assert!(!s.routines.dialog_open, "{:?}", s.routines.draft.error);
        let wrap = s
            .routines
            .routines
            .iter()
            .find(|r| r.name == "Friday wrap-up")
            .expect("prompt automation listed");
        assert_eq!(
            wrap.trigger,
            AutomationTrigger::Cron {
                cron: "0 17 * * 5".into(),
                tz: Some(s.routines.draft.timezone.text.clone()),
            }
        );
        assert_eq!(wrap.time, "17:00");
        assert!(
            matches!(wrap.action, AutomationAction::Prompt { ref prompt } if prompt == "Summarise the week.")
        );
        assert!(matches!(
            wrap.target,
            AutomationTarget::SpawnAgent {
                harness: RoutineHarness::Codex,
                ..
            }
        ));

        // A Psychoscript check on an interval; a bad interval is refused first.
        s.open_new_routine();
        s.routines.draft.name = TextEdit::new("Disk watch");
        s.routines.draft.action = ActionKind::Code;
        s.routines.draft.code = TextEdit::new("return null;");
        s.set_draft_trigger(TriggerKind::Every);
        s.routines.draft.every = TextEdit::new("often");
        s.save_routine();
        assert!(s.routines.dialog_open);
        assert!(s.routines.draft.error.is_some());
        s.routines.draft.every = TextEdit::new("10m");
        s.save_routine();
        assert!(!s.routines.dialog_open);
        assert_eq!(s.routines.routines.len(), before + 2);
        let id = s
            .routines
            .routines
            .iter()
            .find(|r| r.name == "Disk watch")
            .map(|r| r.id.clone())
            .expect("code automation listed");
        let watch = s.routines.routine(&id).unwrap();
        assert!(is_code(&watch.action));
        assert_eq!(watch.next_run_at, Some(format_iso(DEMO_NOW + 600)));

        // Pausing clears the next run; resuming schedules it again.
        s.set_routine_enabled(&id, false);
        let watch = s.routines.routine(&id).unwrap();
        assert_eq!(watch.status, AutomationStatus::Paused);
        assert_eq!(next_run_label(watch), "Paused");
        s.set_routine_enabled(&id, true);
        assert_eq!(
            s.routines.routine(&id).unwrap().status,
            AutomationStatus::Active
        );

        // Run now on a script records a quiet zero-token run.
        s.run_routine_now(&id);
        let watch = s.routines.routine(&id).unwrap();
        assert_eq!(watch.last_outcome, Some(AutomationOutcome::Quiet));
        assert_eq!(s.routines.runs[&id].len(), 1);

        // Editing a script keeps its code: scripts are immutable once created.
        s.open_edit_routine(&id);
        s.routines.draft.code = TextEdit::new("return 'changed';");
        s.routines.draft.name = TextEdit::new("Disk watch (edited)");
        s.save_routine();
        let watch = s.routines.routine(&id).unwrap();
        assert_eq!(watch.name, "Disk watch (edited)");
        assert!(
            matches!(watch.action, AutomationAction::Code { ref code, .. } if code == "return null;")
        );
    }

    #[test]
    fn edit_bodies_follow_the_update_contract() {
        let mut s = AppState::demo();
        s.open_edit_routine("routine_audit");
        let body = s.draft_changes().expect("valid edit");
        assert!(body.get("action").is_none(), "script code is never resent");
        assert_eq!(body["status"], json!("active"));
        assert_eq!(
            body["trigger"],
            json!({ "type": "every", "every": "5m", "tz": s.routines.draft.timezone.text })
        );
        assert!(body.get("enabled").is_none());

        s.open_new_routine();
        s.routines.draft.name = TextEdit::new("New one");
        let body = s.draft_changes().expect("valid create");
        assert_eq!(body["enabled"], json!(true));
        assert_eq!(body["action"]["type"], json!("prompt"));
        assert_eq!(
            body["target"],
            json!({ "type": "wake_bot", "bot_id": s.routines.draft.bot_id })
        );
        assert!(body["timezone"].as_str().is_some_and(|tz| !tz.is_empty()));
    }
}
