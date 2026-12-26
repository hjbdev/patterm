//! Automations and their runs, on one page: a list beside the open automation, whose newest
//! run shows first. Creating or editing one takes the open automation's place.
//!
//! An automation is either a zero-token Psychoscript check (`code`) or a scheduled
//! prompt, fired by an interval, a cron line or a one-shot time, and it wakes a bot,
//! a live session or a fresh agent. Live mode reads and writes `/api/automations` and
//! `/api/automation-runs` through `NetClient`; demo mode edits the same records locally
//! and never touches the network. Fixtures exist only in [`RoutinesUiState::demo`].
//!
//! The wire types are `patterm_protocol::automations`, shared with the server.

use std::collections::{HashMap, HashSet};

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::routines::{
    RoutineCreator, RoutineCreatorType, RoutineDelivery, RoutineHarness, RoutineReportStatus,
    RoutineRunStatus,
};
use rune::TextEdit;
use rune_kit::{ComboboxState, SelectState};
use serde_json::{Value, json};

use super::hosts::{HostList, HostPin, HostScope};
use super::{AppState, ConnState, url_encode_component};
use crate::net::NetCommand;

/// Automations and their reports offer the hosts Vue's Routines page does: connected and
/// sharing their agents.
pub const ROUTINE_HOSTS: HostList = HostList::SharingAgents;

/// Fixed demo clock (`2026-12-10T15:05:00Z`) so offline snapshots stay deterministic.
pub const DEMO_NOW: i64 = 1_796_915_100;

/// Runs a request for the newest runs, or for one automation's, asks for at once.
const PAGE: usize = 30;

/// Runs the strip beside each automation draws.
pub const STRIP_RUNS: usize = 10;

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

/// The list's sections, in the order they show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutineGroup {
    /// Failing, blocked, or waiting for an answer.
    NeedsYou,
    ComingUp,
    Paused,
    Finished,
}

impl RoutineGroup {
    pub const ALL: [Self; 4] = [Self::NeedsYou, Self::ComingUp, Self::Paused, Self::Finished];

    pub fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::ComingUp => "Coming up",
            Self::Paused => "Paused",
            Self::Finished => "Finished",
        }
    }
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

/// Whom the draft's automation starts, as one choice: a new agent, a bot or a running agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftTarget {
    Spawn(RoutineHarness),
    Bot(String),
    Session(String),
}

impl DraftTarget {
    /// The picker's option id.
    pub fn key(&self) -> String {
        match self {
            Self::Spawn(h) => format!("spawn:{}", h.as_str()),
            Self::Bot(id) => format!("bot:{id}"),
            Self::Session(pid) => format!("session:{pid}"),
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        let (kind, id) = key.split_once(':')?;
        match kind {
            "spawn" => RoutineHarness::parse(id).map(Self::Spawn),
            "bot" => Some(Self::Bot(id.to_owned())),
            "session" => Some(Self::Session(id.to_owned())),
            _ => None,
        }
    }
}

/// What a new agent starts with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DraftLaunch {
    #[default]
    Default,
    Preset(String),
    Model(String),
}

impl DraftLaunch {
    /// What a saved target starts with; a model set over a preset shows as the model.
    fn of(preset: Option<&String>, model: Option<&String>) -> Self {
        match (model, preset) {
            (Some(model), _) => Self::Model(model.clone()),
            (None, Some(preset)) => Self::Preset(preset.clone()),
            (None, None) => Self::Default,
        }
    }

    pub fn key(&self) -> String {
        match self {
            Self::Default => "default".into(),
            Self::Preset(name) => format!("preset:{name}"),
            Self::Model(id) => format!("model:{id}"),
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key.split_once(':') {
            Some(("preset", name)) => Self::Preset(name.to_owned()),
            Some(("model", id)) => Self::Model(id.to_owned()),
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntervalUnit {
    Seconds,
    Minutes,
    Hours,
    Days,
}

impl IntervalUnit {
    pub const ALL: [Self; 4] = [Self::Seconds, Self::Minutes, Self::Hours, Self::Days];

    pub fn label(self) -> &'static str {
        match self {
            Self::Seconds => "seconds",
            Self::Minutes => "minutes",
            Self::Hours => "hours",
            Self::Days => "days",
        }
    }

    fn secs(self) -> i64 {
        match self {
            Self::Seconds => 1,
            Self::Minutes => 60,
            Self::Hours => 3_600,
            Self::Days => 86_400,
        }
    }

    /// The largest unit that holds `secs` whole, with how many of it there are.
    fn split(secs: i64) -> (i64, Self) {
        Self::ALL
            .into_iter()
            .rev()
            .find(|u| secs % u.secs() == 0)
            .map_or((secs, Self::Seconds), |u| (secs / u.secs(), u))
    }
}

/// The weekly editor's day choices; `Chosen` shows a toggle for each day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaySet {
    Every,
    Weekdays,
    Weekends,
    Chosen,
}

impl DaySet {
    pub const ALL: [Self; 4] = [Self::Every, Self::Weekdays, Self::Weekends, Self::Chosen];

    pub fn label(self) -> &'static str {
        match self {
            Self::Every => "every day",
            Self::Weekdays => "weekdays",
            Self::Weekends => "weekends",
            Self::Chosen => "chosen days",
        }
    }

    fn days(self) -> Option<&'static [i64]> {
        match self {
            Self::Every => Some(&[0, 1, 2, 3, 4, 5, 6]),
            Self::Weekdays => Some(&[1, 2, 3, 4, 5]),
            Self::Weekends => Some(&[0, 6]),
            Self::Chosen => None,
        }
    }

    fn of(days: &[i64]) -> Self {
        Self::ALL.into_iter().find(|s| s.days() == Some(days)).unwrap_or(Self::Chosen)
    }
}

/// Status colour roles: colour only where the user should look (`automationOutcomeTone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunTone {
    /// Ran with nothing to say, or was skipped.
    Quiet,
    /// Reported, or woke its target.
    Reported,
    /// Running now, or blocked until someone answers.
    Active,
    Danger,
}

/// The create and edit form. There is deliberately no permission or approval
/// field: runs keep the harness's native prompts (`AGENTS.md`).
pub struct RoutineDraft {
    pub editing: Option<String>,
    /// The host the form opened for; its save goes there or nowhere.
    pub pin: HostPin,
    pub name: TextEdit,
    pub action: ActionKind,
    pub code: TextEdit,
    pub prompt: TextEdit,
    pub trigger: TriggerKind,
    pub day_set: DaySet,
    pub days: Vec<i64>,
    pub time: TextEdit,
    pub date: TextEdit,
    pub every: TextEdit,
    pub every_unit: IntervalUnit,
    pub cron: TextEdit,
    pub timezone: TextEdit,
    pub expires: TextEdit,
    /// Model, report delivery, time zone and expiry sit behind a disclosure.
    pub advanced: bool,
    pub target: DraftTarget,
    pub launch: DraftLaunch,
    pub delivery: RoutineDelivery,
    /// The bot a new agent's report goes to when `delivery` is a bot.
    pub delivery_bot: Option<String>,
    /// The saved target, whose reasoning, service tier and worktree an edit keeps.
    saved_target: Option<AutomationTarget>,
    pub project_id: Option<String>,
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
            day_set: DaySet::Weekdays,
            days: vec![1, 2, 3, 4, 5],
            time: TextEdit::new("09:00"),
            date: TextEdit::new(&tomorrow[..10]),
            every: TextEdit::new("15"),
            every_unit: IntervalUnit::Minutes,
            cron: TextEdit::new("*/15 * * * *"),
            timezone: TextEdit::new(local_iana_timezone().unwrap_or_else(|| "UTC".into())),
            expires: TextEdit::new(""),
            advanced: false,
            target: DraftTarget::Bot("assistant".into()),
            launch: DraftLaunch::Default,
            delivery: RoutineDelivery::Notification,
            delivery_bot: None,
            saved_target: None,
            project_id,
            error: None,
            pending: false,
        }
    }

    fn from_record(r: &AutomationRecord, now: i64) -> Self {
        let mut d = Self::blank(r.project_id.clone(), now);
        d.editing = Some(r.id.clone());
        d.name = TextEdit::new(&r.name);
        if !r.timezone.is_empty() {
            d.timezone = TextEdit::new(&r.timezone);
        }
        d.expires = TextEdit::new(r.expires_at.as_deref().unwrap_or(""));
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
                if let Some(secs) = parse_interval(every) {
                    let (n, unit) = IntervalUnit::split(secs);
                    d.every = TextEdit::new(n.to_string());
                    d.every_unit = unit;
                }
            }
            AutomationTrigger::Cron { cron, .. } => {
                d.cron = TextEdit::new(cron);
                match parse_weekly_cron(cron) {
                    Some((days, hh, mm)) => {
                        d.trigger = TriggerKind::Weekly;
                        d.day_set = DaySet::of(&days);
                        d.days = days;
                        d.time = TextEdit::new(format!("{hh:02}:{mm:02}"));
                    }
                    None => d.trigger = TriggerKind::Cron,
                }
            }
            AutomationTrigger::At { at, .. } => {
                d.trigger = TriggerKind::Once;
                if let Some(t) = parse_iso(at) {
                    let local = format_iso(t + offset_at(t, &d.timezone.text));
                    d.date = TextEdit::new(&local[..10]);
                    d.time = TextEdit::new(&local[11..16]);
                }
            }
        }
        d.saved_target = Some(r.target.clone());
        match &r.target {
            AutomationTarget::WakeBot { bot_id } => d.target = DraftTarget::Bot(bot_id.clone()),
            AutomationTarget::WakeSession { process_id } => {
                d.target = DraftTarget::Session(process_id.clone());
            }
            AutomationTarget::SpawnAgent {
                harness,
                preset,
                model,
                delivery,
                delivery_bot_id,
                ..
            } => {
                d.target = DraftTarget::Spawn(*harness);
                d.launch = DraftLaunch::of(preset.as_ref(), model.as_ref());
                d.delivery = *delivery;
                d.delivery_bot = delivery_bot_id.clone();
            }
        }
        d
    }
}

/// Where a run's conversation opens.
enum RunConversation {
    Session(String),
    Bot(String),
}

/// The editor's open lists.
#[derive(Default)]
pub struct RoutinePickers {
    pub project: ComboboxState,
    pub target: ComboboxState,
    pub launch: ComboboxState,
    pub days: SelectState,
    pub unit: SelectState,
    pub delivery: SelectState,
}

impl RoutinePickers {
    fn close(&mut self) {
        *self = Self::default();
    }

    fn any_open(&self) -> bool {
        self.project.is_open()
            || self.target.is_open()
            || self.launch.is_open()
            || self.days.is_open()
            || self.unit.is_open()
            || self.delivery.is_open()
    }
}

pub struct RoutinesUiState {
    pub routines: Vec<Routine>,
    /// The runs held for each automation, newest first.
    pub runs: HashMap<String, Vec<AutomationRunRecord>>,
    /// Automations whose older runs were asked for since the page opened, to fill strips that
    /// busier automations crowded out of the newest runs.
    filled: HashSet<String>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// The open automation. A phone shows the list while it is `None`; a desktop shows the
    /// first one listed (`shown_routine`).
    pub selected_routine: Option<String>,
    /// The run picked by hand or by a link; `None` follows the newest.
    pub selected_run: Option<String>,
    /// A report fetched by id, such as from a notification for a run not held here
    /// (`openRequestedReport` in `RoutinesPage.vue`). Until it arrives nothing else shows,
    /// so no other report stands in for it.
    pub awaiting_run: Option<String>,
    /// The agent of a run to open once the page has read the latest runs.
    awaiting_process: Option<String>,
    /// That report could not be read. It stays until the user opens something else.
    pub report_missing: bool,
    /// The form is open in the automation's place.
    pub editor_open: bool,
    /// The draft was left by opening something else, so the form opens on it again.
    draft_kept: bool,
    pub draft: RoutineDraft,
    pub pickers: RoutinePickers,
    /// The automation awaiting delete confirmation, with the host it was asked on.
    pub confirm_delete: Option<String>,
    confirm_pin: Option<HostPin>,
    /// When relative times were last redrawn, in the frame clock.
    ticked_at: f64,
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
            filled: HashSet::new(),
            loaded: false,
            loading: false,
            error: None,
            selected_routine: None,
            selected_run: None,
            awaiting_run: None,
            awaiting_process: None,
            report_missing: false,
            editor_open: false,
            draft_kept: false,
            draft: RoutineDraft::blank(None, now_secs()),
            pickers: RoutinePickers::default(),
            confirm_delete: None,
            confirm_pin: None,
            ticked_at: 0.0,
            host: HostScope::default(),
            host_models: None,
            running_now: None,
            clock: None,
            next_local_id: 1,
        }
    }

    pub fn demo() -> Self {
        let (routines, runs) = demo_fixtures();
        Self {
            routines,
            runs,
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

    /// The runs held for an automation, newest first.
    pub fn runs_of(&self, id: &str) -> &[AutomationRunRecord] {
        self.runs.get(id).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The run the open automation shows: the picked one, or the newest. A picked run that is
    /// not held shows nothing rather than another run.
    pub fn shown_run<'a>(&'a self, a: &'a AutomationRecord) -> Option<&'a AutomationRunRecord> {
        match self.selected_run.as_deref() {
            Some(id) => self.runs_of(&a.id).iter().find(|r| r.id == id),
            None => self.followed_run(a),
        }
    }

    fn followed_run<'a>(&'a self, a: &'a AutomationRecord) -> Option<&'a AutomationRunRecord> {
        self.runs_of(&a.id).first().or(a.last_run.as_ref())
    }

    fn replace(&mut self, record: AutomationRecord) {
        let record = Routine::from(record);
        if let Some(slot) = self.routines.iter_mut().find(|r| r.id == record.id) {
            *slot = record;
        } else {
            self.routines.insert(0, record);
        }
    }

    /// Adds runs to their automations' lists, replacing older copies of the same run.
    fn merge_runs(&mut self, fresh: Vec<AutomationRunRecord>) {
        let mut touched = HashSet::new();
        for run in fresh {
            let list = self.runs.entry(run.automation_id.clone()).or_default();
            touched.insert(run.automation_id.clone());
            match list.iter_mut().find(|r| r.id == run.id) {
                Some(slot) => *slot = run,
                None => list.push(run),
            }
        }
        for id in touched {
            let picked = self.selected_run.clone();
            let Some(list) = self.runs.get_mut(&id) else {
                continue;
            };
            list.sort_by_key(|r| std::cmp::Reverse(parse_iso(&r.scheduled_for).unwrap_or(0)));
            let mut kept = 0;
            list.retain(|r| {
                kept += 1;
                kept <= PAGE || picked.as_deref() == Some(r.id.as_str())
            });
        }
    }

    /// Replaces an automation's runs with the server's newest page. The picked run stays even
    /// when that page no longer reaches back to it.
    fn replace_runs(&mut self, automation: &str, fresh: Vec<AutomationRunRecord>) {
        let picked = self
            .selected_run
            .as_deref()
            .and_then(|id| self.runs_of(automation).iter().find(|r| r.id == id))
            .cloned();
        self.runs.insert(automation.to_owned(), picked.into_iter().collect());
        self.merge_runs(fresh);
    }

    /// Adds a run the user just started, ahead of the server's next read of the list.
    fn push_run(&mut self, run: AutomationRunRecord) {
        if let Some(a) = self.routines.iter_mut().find(|r| r.id == run.automation_id) {
            a.run_count += 1;
            a.last_outcome = run.outcome;
            a.last_run_at = Some(run.scheduled_for.clone());
            a.last_run = Some(run.clone());
        }
        self.merge_runs(vec![run]);
    }

    /// Which section an automation shows in. Repeated failures need the user until the
    /// automation is paused, and a failed last run does for a day. A blocked one does until
    /// its agent reports again or another run follows. The server's `waiting_run` is left out:
    /// it names the last run ever blocked, even after others went well.
    pub fn group(&self, a: &AutomationRecord) -> RoutineGroup {
        let attention = a.last_run.as_ref().is_some_and(|r| {
            let recent = self.now() - run_time(r) < 86_400;
            r.report_status == Some(RoutineReportStatus::Blocked)
                || run_needs_attention(r) && recent
        });
        match a.status {
            AutomationStatus::Paused => RoutineGroup::Paused,
            AutomationStatus::Active if attention || a.consecutive_failures > 0 => {
                RoutineGroup::NeedsYou
            }
            AutomationStatus::Active => RoutineGroup::ComingUp,
            AutomationStatus::Done if attention => RoutineGroup::NeedsYou,
            AutomationStatus::Done => RoutineGroup::Finished,
        }
    }

    /// The list: each section that holds something, soonest run first, and the most recently
    /// finished first.
    pub fn groups(&self) -> Vec<(RoutineGroup, Vec<&Routine>)> {
        RoutineGroup::ALL
            .into_iter()
            .filter_map(|group| {
                let mut list: Vec<&Routine> =
                    self.routines.iter().filter(|a| self.group(a) == group).collect();
                list.sort_by_key(|a| match group {
                    RoutineGroup::Finished => -a.last_run.as_ref().map_or(0, run_time),
                    _ if a.last_run.as_ref().is_some_and(running) => i64::MIN,
                    _ => a.next_run_at.as_deref().and_then(parse_iso).unwrap_or(i64::MAX),
                });
                (!list.is_empty()).then_some((group, list))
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
    /// The automation the page has open. With none chosen a desktop shows the first one listed,
    /// so the pane beside the list is never empty; a phone stays on its list.
    pub fn shown_routine(&self, phone: bool) -> Option<&Routine> {
        let r = &self.routines;
        match &r.selected_routine {
            Some(id) => r.routine(id),
            None if phone || r.awaiting_run.is_some() || r.report_missing => None,
            None => r.groups().first().and_then(|(_, list)| list.first().copied()),
        }
    }

    /// The paired host an automation belongs to: the host the page lists, or for this
    /// host's list, the paired host of its project.
    pub fn routine_host(&self, r: &AutomationRecord) -> Option<String> {
        if let Some(host) = self.routines.host.selected() {
            return Some(host.to_owned());
        }
        let pid = r.project_id.as_deref()?;
        self.projects.iter().find(|p| p.id == pid).and_then(|p| p.host.clone())
    }

    /// Bots on the page's host as `(id, name)`. A paired host's bots keep the `host:id` this
    /// host knows them by: the relay qualifies the ids in replies and strips them from writes
    /// (`relay/ids.rs`), so a bare id would name this host's bot instead.
    pub fn routine_bots(&self) -> Vec<(String, String)> {
        let host = self.routines.host.selected();
        self.bots
            .bots
            .iter()
            .filter(|b| b.host.as_deref() == host)
            .map(|b| (b.id.clone(), b.name.clone()))
            .collect()
    }

    /// The bots a new agent's report may go to, by the ids `delivery_bot_id` takes. The relay
    /// passes that field on as it is, so a paired host's bots go by their own ids here.
    pub fn routine_report_bots(&self) -> Vec<(String, String)> {
        let own = |id: String| id.split_once(':').map(|(_, own)| own.to_owned()).unwrap_or(id);
        self.routine_bots().into_iter().map(|(id, name)| (own(id), name)).collect()
    }

    /// Agents running on the page's host, which an automation may wake.
    pub fn routine_sessions(&self) -> Vec<&super::SessionEntry> {
        let host = self.routines.host.selected();
        self.sessions
            .iter()
            .filter(|x| x.status == "running" && x.host.as_deref() == host)
            .filter(|x| self.workspace_run.as_ref() != Some(&x.id))
            .collect()
    }

    /// The saved presets a new agent on the page's host may start with. A paired host's are
    /// not read here; an automation that already names one keeps it.
    pub fn routine_presets(&self, harness: RoutineHarness) -> Vec<String> {
        if self.routines.host.selected().is_some() {
            return Vec::new();
        }
        let harness = harness_id(harness);
        self.settings
            .local_presets()
            .presets
            .iter()
            .filter(|p| p.harness == harness)
            .map(|p| p.name.clone())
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
    pub fn routine_models(
        &self,
        harness: HarnessId,
    ) -> &[patterm_protocol::harnesses::HarnessModel] {
        if self.routines.host.selected().is_none() {
            return self
                .settings
                .local_catalog()
                .providers
                .get(harness)
                .map(|p| p.models.as_slice())
                .unwrap_or_default();
        }
        self.routines
            .host_models
            .as_ref()
            .and_then(|c| c.providers.get(harness))
            .map(|p| p.models.as_slice())
            .unwrap_or(&[])
    }

    /// A bot's name, for an id on the page's host.
    pub fn routine_bot_name(&self, id: &str) -> String {
        self.routine_bots()
            .into_iter()
            .find(|(bot, _)| bot == id)
            .map(|(_, name)| name)
            .unwrap_or_else(|| match id.rsplit(':').next() {
                Some("assistant") => "Assistant".into(),
                _ => id.to_owned(),
            })
    }

    /// Whom an automation starts, as it reads in a sentence: "a new Claude agent".
    pub fn target_name(&self, target: &AutomationTarget) -> String {
        match target {
            AutomationTarget::WakeBot { bot_id } => self.routine_bot_name(bot_id),
            AutomationTarget::WakeSession { process_id } => self
                .sessions
                .iter()
                .find(|s| s.process_id == *process_id)
                .map(|s| s.title.clone())
                .unwrap_or_else(|| format!("an agent that has closed ({process_id})")),
            AutomationTarget::SpawnAgent { harness, .. } => new_agent(*harness),
        }
    }

    /// What an automation does, as a sentence.
    pub fn describe_routine(&self, a: &AutomationRecord) -> String {
        let when = describe_trigger(&a.trigger, &a.timezone);
        let target = self.target_name(&a.target);
        match (&a.action, &a.target) {
            (AutomationAction::Code { .. }, AutomationTarget::SpawnAgent { .. }) => {
                format!("{when}, run a script. If it returns something, start {target} with it.")
            }
            (AutomationAction::Code { .. }, _) => {
                format!("{when}, run a script. If it returns something, send it to {target}.")
            }
            (AutomationAction::Prompt { .. }, AutomationTarget::SpawnAgent { .. }) => {
                format!("{when}, start {target} with this prompt.")
            }
            (AutomationAction::Prompt { .. }, _) => format!("{when}, send {target} this prompt."),
        }
    }

    /// The model or preset a new agent starts with, where the automation names one.
    pub fn routine_launch(&self, target: &AutomationTarget) -> Option<String> {
        let AutomationTarget::SpawnAgent {
            harness,
            preset,
            model,
            ..
        } = target
        else {
            return None;
        };
        match (model, preset) {
            (Some(model), _) => Some(
                self.routine_models(harness_id(*harness))
                    .iter()
                    .find(|m| m.id == *model)
                    .map_or_else(|| model.clone(), |m| m.label.clone()),
            ),
            (None, Some(preset)) => Some(format!("{preset} preset")),
            (None, None) => None,
        }
    }

    /// Whom a run's conversation is with, while this window can still open it.
    fn run_conversation(&self, run: &AutomationRunRecord) -> Option<RunConversation> {
        let process = run.process_id.as_deref()?;
        if let Some(session) = self.session_for_process(process) {
            return Some(RunConversation::Session(session));
        }
        let session = run.session_id.as_deref()?;
        self.bots
            .bots
            .iter()
            .find(|b| b.session_id.as_deref() == Some(session))
            .map(|b| RunConversation::Bot(b.id.clone()))
    }

    pub fn can_open_run_conversation(&self, run: &AutomationRunRecord) -> bool {
        self.run_conversation(run).is_some()
    }

    /// Leaves the page for the conversation a run started or woke.
    pub fn open_run_conversation(&mut self, run_id: &str) {
        let r = &self.routines;
        let latest = r.routines.iter().filter_map(|a| a.last_run.as_ref());
        let conversation = r
            .runs
            .values()
            .flatten()
            .chain(latest)
            .find(|run| run.id == run_id)
            .and_then(|run| self.run_conversation(run));
        match conversation {
            Some(RunConversation::Session(id)) => {
                self.shell.mobile_section = super::shell::MobileSection::Threads;
                self.select_session(&id);
            }
            Some(RunConversation::Bot(id)) => self.open_bot(&id),
            None => {}
        }
    }

    pub fn ensure_routines_loaded(&mut self) {
        self.ensure_hosts_loaded();
        if self.conn != ConnState::Live || self.routines.loaded || self.routines.loading {
            return;
        }
        // Runs may have passed unseen while the page was closed, so strips fill again.
        self.routines.filled.clear();
        self.refresh_routines();
    }

    /// Keeps relative times ("in 5m", "Running for 35m") current while the page is open.
    pub(crate) fn routines_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        const EVERY: f64 = 30.0;
        if self.tab != super::Tab::Routines || self.routines.clock.is_some() || !tx.window_visible()
        {
            return false;
        }
        let due = self.routines.ticked_at + EVERY;
        let ticked = now >= due;
        if ticked {
            self.routines.ticked_at = now;
        }
        let next = if ticked { EVERY } else { due - now };
        tx.wake_after(std::time::Duration::from_secs_f64(next));
        ticked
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

    fn fetch_routine_runs(&mut self, automation_id: &str) {
        self.routines.filled.insert(automation_id.to_owned());
        self.fetch_runs_page("runs", automation_id, PAGE);
    }

    fn fetch_runs_page(&self, reply: &str, automation_id: &str, limit: usize) {
        self.routines_get(
            &format!("routines:{reply}:{automation_id}"),
            &format!(
                "/api/automation-runs?automation_id={}&limit={limit}",
                url_encode_component(automation_id)
            ),
        );
    }

    /// The newest runs come from every automation at once, so a frequent one can leave the
    /// others with none. Each automation short of a full strip asks for its own runs, once.
    fn fill_run_strips(&mut self) {
        let r = &mut self.routines;
        let short: Vec<String> = r
            .routines
            .iter()
            .filter(|a| a.status != AutomationStatus::Done)
            .filter(|a| {
                let held = r.runs.get(&a.id).map_or(0, Vec::len);
                held < STRIP_RUNS && (held as i64) < a.run_count
            })
            .map(|a| a.id.clone())
            .filter(|id| !r.filled.contains(id))
            .collect();
        for id in short {
            self.fetch_runs_page("strip", &id, STRIP_RUNS);
            self.routines.filled.insert(id);
        }
    }

    /// On a desktop, holds on to the automation shown by default, so the list reordering never
    /// swaps it for another while it is being read.
    fn settle_routine_selection(&mut self) {
        if self.startup.phone.get() != Some(false) || self.routines.selected_routine.is_some() {
            return;
        }
        if let Some(id) = self.shown_routine(false).map(|a| a.id.clone()) {
            self.fetch_routine_runs(&id);
            self.routines.selected_routine = Some(id);
        }
    }

    /// Show another host's automations (`selectHost`): nothing from the previous host stays
    /// on screen, its open form and confirmation close, and replies to its requests,
    /// writes included, are dropped. Returns whether the host changed.
    pub fn select_routines_host(&mut self, host: Option<String>) -> bool {
        if !self.routines.host.select(host) {
            return false;
        }
        let r = &mut self.routines;
        r.routines.clear();
        r.runs.clear();
        r.filled.clear();
        r.loaded = false;
        r.loading = false;
        r.error = None;
        r.selected_routine = None;
        r.selected_run = None;
        r.awaiting_run = None;
        r.awaiting_process = None;
        r.report_missing = false;
        r.confirm_delete = None;
        r.confirm_pin = None;
        r.host_models = None;
        r.running_now = None;
        self.close_routine_editor();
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
                Some(h) if self.routines.host.holds(pin) => {
                    format!("{h} is offline. Nothing was changed.")
                }
                _ => "The page moved to another host. Nothing was changed.".into(),
            };
            if self.routines.editor_open {
                self.routines.draft.error = Some(message);
            } else {
                self.routines.error = Some(message);
            }
        }
        target
    }

    /// Shows the list with nothing opened by hand.
    pub fn open_routines_list(&mut self) {
        self.leave_routine_editor();
        let r = &mut self.routines;
        r.selected_routine = None;
        r.selected_run = None;
        r.awaiting_run = None;
        r.awaiting_process = None;
        r.report_missing = false;
    }

    /// Opens an automation a link names, which the page may not have read yet.
    pub fn open_linked_routine(&mut self, id: &str) {
        self.open_routine(id);
        if self.routines.loaded && self.routines.routine(id).is_none() {
            self.refresh_routines();
        }
    }

    /// Opens the run an agent worked on, once the page has read it.
    pub fn await_routine_process(&mut self, process: &str) {
        self.open_routines_list();
        self.routines.awaiting_process = Some(process.to_owned());
        if self.routines.loaded {
            self.refresh_routines();
        }
    }

    /// Opens an automation on its newest run.
    pub fn open_routine(&mut self, id: &str) {
        self.open_routines_list();
        self.routines.selected_routine = Some(id.to_owned());
        self.fetch_routine_runs(id);
    }

    /// Opens a run already in hand, such as one a notification names. It joins its
    /// automation's runs, so a run known only as `last_run` never gives way to the newest.
    pub fn open_routine_report(&mut self, run: AutomationRunRecord) {
        self.open_routine(&run.automation_id);
        self.routines.selected_run = Some(run.id.clone());
        self.routines.merge_runs(vec![run]);
    }

    /// Waits for a report fetched by id. Nothing else shows in its place meanwhile.
    pub fn await_routine_report(&mut self, report: &str) {
        self.open_routines_list();
        self.routines.awaiting_run = Some(report.to_owned());
    }

    /// The awaited report could not be read: say so rather than show another.
    pub fn routine_report_failed(&mut self) {
        self.routines.awaiting_run = None;
        self.routines.report_missing = true;
    }

    /// Picks one of an automation's runs. The one it opens on is followed rather than held, so
    /// the next run takes its place.
    pub fn select_routine_run(&mut self, automation: &str, run_id: &str) {
        let r = &self.routines;
        let followed = r.routine(automation).and_then(|a| r.followed_run(a));
        let follow = followed.is_some_and(|r| r.id == run_id);
        self.routines.awaiting_process = None;
        self.routines.selected_routine = Some(automation.to_owned());
        self.routines.selected_run = (!follow).then(|| run_id.to_owned());
    }

    /// One step back within the page: the form closes, then a phone returns to the list.
    /// `false` leaves the page to the caller.
    pub fn routines_step_back(&mut self) -> bool {
        if self.tab != super::Tab::Routines {
            return false;
        }
        if self.routines.editor_open {
            self.close_routine_editor();
            return true;
        }
        let r = &self.routines;
        let opened = r.selected_routine.is_some() || r.awaiting_run.is_some() || r.report_missing;
        if opened && self.startup.phone.get() == Some(true) {
            self.open_routines_list();
            return true;
        }
        false
    }

    /// Whether a list or menu on the page handles Escape itself.
    pub fn routines_picker_open(&self) -> bool {
        self.routines.pickers.any_open()
    }

    /// Opens the form on a new automation, or on the one left unfinished.
    pub fn open_new_routine(&mut self) {
        if !self.reopen_draft(None) {
            let project = self
                .selected_project_id
                .clone()
                .filter(|id| self.routine_projects().iter().any(|p| p.id == *id));
            self.routines.draft = RoutineDraft::blank(project, self.routines.now());
            self.routines.draft.pin = self.routines.host.pin();
            if let Some((id, _)) = self.routine_bots().into_iter().next() {
                self.routines.draft.target = DraftTarget::Bot(id);
            }
        }
        self.show_routine_editor();
    }

    pub fn open_edit_routine(&mut self, routine_id: &str) {
        let now = self.routines.now();
        let Some(record) = self.routines.routine(routine_id) else {
            return;
        };
        let draft = RoutineDraft::from_record(record, now);
        if !self.reopen_draft(Some(routine_id)) {
            self.routines.draft = draft;
            self.routines.draft.pin = self.routines.host.pin();
        }
        self.routines.selected_routine = Some(routine_id.to_owned());
        self.show_routine_editor();
    }

    fn show_routine_editor(&mut self) {
        let r = &mut self.routines;
        r.pickers.close();
        r.awaiting_run = None;
        r.report_missing = false;
        r.draft_kept = false;
        r.editor_open = true;
    }

    /// Whether the draft in hand is this automation's, left unfinished on this host.
    fn reopen_draft(&self, editing: Option<&str>) -> bool {
        let r = &self.routines;
        (r.draft_kept || r.editor_open)
            && r.draft.editing.as_deref() == editing
            && r.host.holds(&r.draft.pin)
    }

    /// Closes the form and drops its draft.
    pub fn close_routine_editor(&mut self) {
        self.routines.editor_open = false;
        self.routines.draft_kept = false;
        self.routines.draft.pending = false;
        self.routines.pickers.close();
    }

    /// Opening something else closes the form but keeps its draft.
    fn leave_routine_editor(&mut self) {
        let r = &mut self.routines;
        if std::mem::take(&mut r.editor_open) {
            r.draft_kept = true;
            r.pickers.close();
        }
    }

    pub fn set_draft_days(&mut self, set: DaySet) {
        let d = &mut self.routines.draft;
        d.day_set = set;
        if let Some(days) = set.days() {
            d.days = days.to_vec();
        }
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

    /// Chooses whom the automation starts. Another CLI's model or preset does not carry over,
    /// and a running agent can only be woken by an automation of its own project.
    pub fn set_draft_target(&mut self, target: DraftTarget) {
        if self.routines.draft.target == target {
            return;
        }
        if let DraftTarget::Session(pid) = &target
            && !self.draft_scope_fixed()
            && let Some(project) = self
                .sessions
                .iter()
                .find(|s| s.process_id == *pid)
                .map(|s| s.project_id.clone())
            && self.routines.draft.project_id.is_some()
        {
            self.routines.draft.project_id = Some(project);
        }
        self.routines.draft.launch = DraftLaunch::Default;
        self.routines.draft.target = target;
    }

    /// A saved script's project cannot change: its approvals were given for that project.
    pub fn draft_scope_fixed(&self) -> bool {
        let d = &self.routines.draft;
        d.editing.is_some() && d.action == ActionKind::Code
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

    /// Validates the draft's schedule and builds its trigger.
    pub fn draft_schedule(&self) -> Result<AutomationTrigger, String> {
        let d = &self.routines.draft;
        let tz = Some(d.timezone.text.trim()).filter(|t| !t.is_empty()).map(str::to_owned);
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
                let zone = tz.clone().or_else(local_iana_timezone).ok_or("Choose a time zone.")?;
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
                let text = d.every.text.trim();
                let secs = match text.parse::<i64>() {
                    Ok(n) => n.checked_mul(d.every_unit.secs()),
                    Err(_) => parse_interval(text),
                }
                .ok_or("Use a whole number, such as 15.")?;
                // The server's own bounds (`automations/schedule.rs`).
                if !(10..=30 * 86_400).contains(&secs) {
                    return Err("Choose an interval between 10 seconds and 30 days.".into());
                }
                let (n, unit) = IntervalUnit::split(secs);
                Ok(AutomationTrigger::Every {
                    every: format!("{n}{}", &unit.label()[..1]),
                    tz,
                })
            }
            TriggerKind::Cron => {
                let cron = d.cron.text.split_whitespace().collect::<Vec<_>>().join(" ");
                if Cron::parse(&cron).is_none() {
                    return Err("Use five cron fields, such as */15 * * * *.".into());
                }
                Ok(AutomationTrigger::Cron { cron, tz })
            }
        }
    }

    /// When the draft ends: a saved instant, or the start of a typed date in its time zone.
    pub fn draft_ends(&self) -> Option<i64> {
        let d = &self.routines.draft;
        let text = d.expires.text.trim();
        parse_iso(text).or_else(|| {
            let local = parse_iso(&format!("{text}T00:00"))?;
            Some(local - offset_at(local, &d.timezone.text))
        })
    }

    pub fn draft_target(&self) -> AutomationTarget {
        let d = &self.routines.draft;
        let harness = match &d.target {
            DraftTarget::Bot(id) => return AutomationTarget::WakeBot { bot_id: id.clone() },
            DraftTarget::Session(pid) => {
                return AutomationTarget::WakeSession {
                    process_id: pid.clone(),
                };
            }
            DraftTarget::Spawn(harness) => *harness,
        };
        let (mut preset, mut model) = match &d.launch {
            DraftLaunch::Default => (None, None),
            DraftLaunch::Preset(name) => (Some(name.clone()), None),
            DraftLaunch::Model(id) => (None, Some(id.clone())),
        };
        // Settings the form does not show stay as saved while what they belong to does: the
        // preset under a model, reasoning and service tier with the choice of either, the
        // worktree with the project.
        let (mut reasoning, mut service_tier, mut worktree_id) = (None, None, None);
        if let Some(AutomationTarget::SpawnAgent {
            harness: was,
            preset: was_preset,
            model: was_model,
            reasoning: was_reasoning,
            service_tier: was_tier,
            worktree_id: was_worktree,
            ..
        }) = &d.saved_target
        {
            let was_launch = DraftLaunch::of(was_preset.as_ref(), was_model.as_ref());
            if *was == harness && was_launch == d.launch {
                preset = was_preset.clone();
                model = was_model.clone();
                reasoning = was_reasoning.clone();
                service_tier = was_tier.clone();
            }
            let saved = d.editing.as_deref().and_then(|id| self.routines.routine(id));
            if saved.is_some_and(|a| a.project_id == d.project_id) {
                worktree_id = was_worktree.clone();
            }
        }
        AutomationTarget::SpawnAgent {
            harness,
            preset,
            model,
            reasoning,
            service_tier,
            worktree_id,
            delivery: d.delivery,
            delivery_bot_id: d.delivery_bot.clone().filter(|_| d.delivery == RoutineDelivery::Bot),
        }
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
        let trigger = self.draft_schedule()?;
        let target = self.draft_target();
        let action = self.draft_action();
        match &action {
            AutomationAction::Prompt { prompt } if prompt.is_empty() => {
                return Err("Write the prompt to send.".into());
            }
            AutomationAction::Code { code, .. } if code.trim().is_empty() => {
                return Err("Write the script to run.".into());
            }
            _ => {}
        }
        let now = self.routines.now();
        let saved = d.editing.as_deref().and_then(|id| self.routines.routine(id));
        let passed = matches!(trigger, AutomationTrigger::At { .. })
            && next_runs(&trigger, &d.timezone.text, now, 1).is_empty();
        // One already finished or paused may keep a time gone by, such as for a rename.
        if passed && saved.is_none_or(|a| a.status == AutomationStatus::Active) {
            return Err("That time has passed. Choose a later one.".into());
        }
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
        match saved {
            None => {
                body["action"] = json!(action);
                body["enabled"] = json!(true);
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
                // Pause and Resume are their own writes. Only a finished automation given a
                // time still to come starts again with the edit.
                if existing.status == AutomationStatus::Done && !passed {
                    body["status"] = json!(AutomationStatus::Active);
                }
            }
        }
        Ok(body)
    }

    pub fn save_routine(&mut self) {
        if !self.can_change() {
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
        self.routines.selected_routine = Some(record.id.clone());
        self.routines.replace(record);
        self.close_routine_editor();
    }

    fn demo_record_from_draft(&mut self, now: i64) -> AutomationRecord {
        let trigger = self.draft_schedule().unwrap_or(AutomationTrigger::Every {
            every: "1h".into(),
            tz: None,
        });
        let target = self.draft_target();
        let action = self.draft_action();
        let d = &self.routines.draft;
        let existing = d.editing.as_deref().and_then(|id| self.routines.routine(id)).cloned();
        let id = existing
            .as_ref()
            .map(|r| r.id.clone())
            .unwrap_or_else(|| format!("automation_local_{}", self.routines.next_local_id));
        let status = match existing.as_ref().map(|r| r.status) {
            Some(AutomationStatus::Paused) => AutomationStatus::Paused,
            _ => AutomationStatus::Active,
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
                next_runs(&trigger, &d.timezone.text, now, 1).first().copied().map(format_iso)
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
            created_by: existing.as_ref().map(|r| r.created_by.clone()).unwrap_or(RoutineCreator {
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
        if !self.can_change() {
            return;
        }
        let now = self.routines.now();
        if self
            .routines
            .routine(routine_id)
            .is_none_or(|a| a.status == AutomationStatus::Done)
        {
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
        let Some(a) = self.routines.routines.iter_mut().find(|r| r.id == routine_id) else {
            return;
        };
        let status = if enabled {
            AutomationStatus::Active
        } else {
            AutomationStatus::Paused
        };
        a.status = status;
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
            next_runs(&a.trigger, &a.timezone, now, 1).first().copied().map(format_iso)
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
        if !self.can_change() || self.routines.running_now.is_some() {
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
            output: is_code.then(|| "null".to_owned()),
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
        self.routines.push_run(run);
        self.follow_newest_run(routine_id);
    }

    /// Shows the run just started, unless another automation is open.
    fn follow_newest_run(&mut self, routine_id: &str) {
        if self.routines.selected_routine.as_deref() == Some(routine_id) {
            self.routines.selected_run = None;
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
        if !self.can_change() {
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
        if self.routines.selected_routine.as_deref() == Some(id) {
            self.routines.selected_routine = None;
            self.routines.selected_run = None;
        }
        if self.routines.draft.editing.as_deref() == Some(id) {
            self.close_routine_editor();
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
                self.routines.host_models =
                    result.filter(|_| ok).and_then(|v| serde_json::from_value(v).ok());
            }
            "routines:list" => {
                self.routines.loading = false;
                self.routines.loaded = true;
                match result.filter(|_| ok).map(serde_json::from_value::<AutomationList>) {
                    Some(Ok(list)) => {
                        self.routines.routines =
                            list.automations.into_iter().map(Routine::from).collect();
                        self.routines.error = None;
                        let r = &self.routines;
                        // A deleted automation closes, unless a report of it is being read.
                        if r.selected_run.is_none()
                            && r.selected_routine
                                .as_deref()
                                .is_some_and(|id| r.routine(id).is_none())
                        {
                            self.routines.selected_routine = None;
                        }
                        self.settle_routine_selection();
                        if !self.routines.runs.is_empty() {
                            self.fill_run_strips();
                        }
                    }
                    Some(Err(e)) => {
                        self.routines.error = Some(format!("Bad automations reply: {e}"))
                    }
                    None => self.routines.error = Some(err()),
                }
            }
            "routines:log" => {
                if let Some(Ok(runs)) =
                    result.filter(|_| ok).map(serde_json::from_value::<AutomationRuns>)
                {
                    let process = self.routines.awaiting_process.take();
                    let linked = process.as_ref().and_then(|process| {
                        runs.runs.iter().find(|r| r.process_id.as_ref() == Some(process)).cloned()
                    });
                    self.routines.merge_runs(runs.runs);
                    self.fill_run_strips();
                    if let Some(run) = linked {
                        self.open_routine_report(run);
                    } else if self.tab == super::Tab::Routines {
                        // The log holds only the newest runs. An older one's agent may still be open.
                        let session = process.and_then(|id| self.session_for_process(&id));
                        if let Some(id) = session {
                            self.shell.mobile_section = super::shell::MobileSection::Threads;
                            self.select_session(&id);
                        }
                    }
                }
            }
            _ => {
                if let Some(rid) = id.strip_prefix("routines:runs:") {
                    if let Some(Ok(runs)) =
                        result.filter(|_| ok).map(serde_json::from_value::<AutomationRuns>)
                    {
                        self.routines.replace_runs(rid, runs.runs);
                    }
                } else if id.starts_with("routines:strip:") {
                    if let Some(Ok(runs)) =
                        result.filter(|_| ok).map(serde_json::from_value::<AutomationRuns>)
                    {
                        self.routines.merge_runs(runs.runs);
                    }
                } else if id.starts_with("routines:save:") {
                    let pending = std::mem::take(&mut self.routines.draft.pending);
                    match result.filter(|_| ok).map(serde_json::from_value::<AutomationRecord>) {
                        Some(Ok(record)) => {
                            let matches_draft = pending
                                && if id == "routines:save:new" {
                                    self.routines.draft.editing.is_none()
                                } else {
                                    self.routines.draft.editing.as_deref()
                                        == Some(record.id.as_str())
                                };
                            let saved = record.id.clone();
                            self.routines.replace(record);
                            if matches_draft {
                                if self.routines.editor_open {
                                    self.routines.selected_routine = Some(saved);
                                    self.routines.selected_run = None;
                                }
                                self.close_routine_editor();
                            }
                        }
                        _ => {
                            let message = err();
                            if pending {
                                self.routines.draft.error = Some(message.clone());
                            }
                            if !self.routines.editor_open {
                                self.routines.error = Some(message);
                                self.routines.loaded = false;
                                self.refresh_routines();
                            }
                        }
                    }
                } else if id.starts_with("routines:toggle:") {
                    // Pause and Resume never close or rewrite an open form.
                    match result.filter(|_| ok).map(serde_json::from_value::<AutomationRecord>) {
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
                    match result.filter(|_| ok).map(serde_json::from_value::<AutomationRunRecord>) {
                        Some(Ok(run)) => {
                            let automation = run.automation_id.clone();
                            self.routines.push_run(run);
                            self.follow_newest_run(&automation);
                        }
                        _ => {
                            let message = err();
                            if self.routines.editor_open {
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

/// "a new Claude agent".
pub fn new_agent(harness: RoutineHarness) -> String {
    format!("a new {} agent", harness_id(harness).short_label())
}

pub fn running(run: &AutomationRunRecord) -> bool {
    run.status == RoutineRunStatus::Running
}

/// How a run went, in a word, and how it is coloured.
pub fn run_result(run: &AutomationRunRecord) -> (&'static str, RunTone) {
    if running(run) {
        return ("Running", RunTone::Active);
    }
    if run.outcome == Some(AutomationOutcome::Failed) || run.status == RoutineRunStatus::Failed {
        return ("Failed", RunTone::Danger);
    }
    match run.report_status {
        Some(RoutineReportStatus::Blocked) => return ("Blocked", RunTone::Active),
        Some(RoutineReportStatus::Failed) => return ("Failed", RunTone::Danger),
        Some(RoutineReportStatus::NoFindings) => return ("Quiet", RunTone::Quiet),
        Some(RoutineReportStatus::Completed) => return ("Reported", RunTone::Reported),
        None => {}
    }
    if run.outcome == Some(AutomationOutcome::Skipped) || run.status == RoutineRunStatus::Skipped {
        return ("Skipped", RunTone::Quiet);
    }
    match run.outcome {
        Some(AutomationOutcome::Quiet) => ("Quiet", RunTone::Quiet),
        _ if run.report.is_some() => ("Reported", RunTone::Reported),
        _ => ("Sent", RunTone::Reported),
    }
}

/// The open run's heading: how it went, when, and how long it took.
pub fn run_heading(run: &AutomationRunRecord, now: i64) -> String {
    let (result, _) = run_result(run);
    let started = run.started_at.as_deref().and_then(parse_iso);
    if running(run) {
        return match started {
            Some(t) => format!("Running for {}", short_span(now - t)),
            None => "Running".into(),
        };
    }
    let mut heading = format!("{result} {}", ago(run_time(run), now));
    if let Some(took) = run_duration(run, now).filter(|_| started.is_some()) {
        heading.push_str(&format!(", took {took}"));
    }
    heading
}

/// The line under an automation's name in the list.
pub fn routine_line(a: &AutomationRecord, group: RoutineGroup, now: i64) -> String {
    let next = (a.status == AutomationStatus::Active)
        .then(|| a.next_run_at.as_deref().and_then(parse_iso))
        .flatten();
    if let Some(run) = a.last_run.as_ref().filter(|r| running(r)) {
        let started = run.started_at.as_deref().and_then(parse_iso);
        return match started {
            Some(t) => format!("Running now, {}", short_span(now - t)),
            None => "Running now".into(),
        };
    }
    match group {
        RoutineGroup::NeedsYou => {
            let reported = a.last_run.as_ref().and_then(|r| r.report_status);
            if reported == Some(RoutineReportStatus::Blocked) {
                return "Waiting for you".into();
            }
            let what = match a.consecutive_failures {
                ..=0 => a.last_run.as_ref().map_or("Failed", |r| run_result(r).0).to_owned(),
                1 => "Failed".into(),
                2 => "Failed twice".into(),
                n => format!("Failed {n} times"),
            };
            match next {
                Some(t) => format!("{what} · runs again {}", until(t, now)),
                None => what,
            }
        }
        RoutineGroup::ComingUp => {
            next.map_or_else(|| "Not scheduled".into(), |t| capital(&until(t, now)))
        }
        RoutineGroup::Paused => describe_trigger(&a.trigger, &a.timezone),
        RoutineGroup::Finished => match &a.last_run {
            Some(run) => {
                let how = match run_result(run) {
                    (result, RunTone::Danger) => result,
                    _ => "Finished",
                };
                format!("{how} {}", ago(run_time(run), now))
            }
            None => "Finished".into(),
        },
    }
}

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// "today 16:30", "Mon 08:00" within a week, else "14 Jan 08:00", in the viewer's time.
pub fn day_and_time(epoch: i64, now: i64) -> String {
    let local = epoch + local_offset_at(epoch);
    let (day, today) = (local.div_euclid(86_400), local_day(now));
    let clock = &format_iso(local)[11..16];
    let name = match day - today {
        0 => "today".to_owned(),
        1 => "tomorrow".to_owned(),
        -1 => "yesterday".to_owned(),
        -6..=6 => day_short(day + 4).to_owned(),
        _ => {
            let (y, m, d) = civil_from_days(day);
            let month = MONTH_SHORT[(m - 1) as usize];
            if y == civil_from_days(today).0 {
                format!("{d} {month}")
            } else {
                format!("{d} {month} {y}")
            }
        }
    };
    format!("{name} {clock}")
}

/// When something happened: "5 min ago" within the hour, then the day and time.
pub fn ago(epoch: i64, now: i64) -> String {
    match now - epoch {
        ..60 => "just now".into(),
        s @ 60..3_600 => format!("{} min ago", s / 60),
        _ => day_and_time(epoch, now),
    }
}

/// When something will happen: "in 5m" within the hour, then the day and time.
pub fn until(epoch: i64, now: i64) -> String {
    match epoch - now {
        ..=0 => "now".into(),
        s @ 1..3_600 => format!("in {}", short_span(s)),
        _ => day_and_time(epoch, now),
    }
}

/// "Next: today 16:30, tomorrow 16:30, Mon 16:30", in the viewer's time, naming a day once.
/// `None` when nothing is left to run before `ends`.
pub fn next_line(
    trigger: &AutomationTrigger,
    zone: &str,
    now: i64,
    ends: Option<i64>,
) -> Option<String> {
    let mut runs = next_runs(trigger, zone, now, 3);
    runs.retain(|at| ends.is_none_or(|ends| *at <= ends));
    let times: Vec<String> = runs.iter().map(|at| day_and_time(*at, now)).collect();
    let (first, rest) = times.split_first()?;
    let mut line = format!("Next: {first}");
    let mut day = first.rsplit_once(' ')?.0;
    for time in rest {
        let (next, clock) = time.rsplit_once(' ')?;
        line.push_str(&format!(", {}", if next == day { clock } else { time }));
        day = next;
    }
    Some(line)
}

/// "35m", "2h 10m", "3d".
fn short_span(secs: i64) -> String {
    let mins = secs.max(0) / 60;
    match mins {
        0 => "under a minute".into(),
        1..60 => format!("{mins}m"),
        60..1_440 if mins % 60 == 0 => format!("{}h", mins / 60),
        60..1_440 => format!("{}h {}m", mins / 60, mins % 60),
        _ => format!("{}d", mins / 1_440),
    }
}

/// `automationRunNeedsAttention` from `lib/automations.ts`.
pub fn run_needs_attention(run: &AutomationRunRecord) -> bool {
    run.outcome == Some(AutomationOutcome::Failed)
        || run.status == RoutineRunStatus::Failed
        || matches!(
            run.report_status,
            Some(RoutineReportStatus::Blocked | RoutineReportStatus::Failed)
        )
}

/// When a trigger fires, as the start of a sentence, in the automation's own time zone.
pub fn describe_trigger(trigger: &AutomationTrigger, zone: &str) -> String {
    match trigger {
        AutomationTrigger::At { at, .. } => match parse_iso(at) {
            Some(t) => format!("Once, on {}", format_calendar(t + offset_at(t, zone))),
            None => format!("Once, at {at}"),
        },
        AutomationTrigger::Every { every, .. } => {
            match parse_interval(every).map(IntervalUnit::split) {
                Some((1, unit)) => format!("Every {}", unit.label().trim_end_matches('s')),
                Some((n, unit)) => format!("Every {n} {}", unit.label()),
                None => format!("Every {every}"),
            }
        }
        AutomationTrigger::Cron { cron, .. } => match parse_weekly_cron(cron) {
            Some((days, hh, mm)) => format!("{} at {hh:02}:{mm:02}", describe_days(&days)),
            None => format!("On the cron schedule {cron}"),
        },
    }
}

/// Says both clocks when a set time is in a zone the viewer is not in.
pub fn zone_note(trigger: &AutomationTrigger, zone: &str, now: i64) -> Option<String> {
    if matches!(trigger, AutomationTrigger::Every { .. }) {
        return None;
    }
    let next = next_runs(trigger, zone, now, 1).first().copied().unwrap_or(now);
    let (there, here) = (next + offset_at(next, zone), next + local_offset_at(next));
    if there == here {
        return None;
    }
    let place = zone.rsplit('/').next().unwrap_or(zone).replace('_', " ");
    let clock = |t: i64| format_iso(t)[11..16].to_owned();
    Some(format!("{} in {place} is {} for you", clock(there), clock(here)))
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

/// `"5m"`, `"1h30m"`, `"1d"` or plain seconds into seconds, as the server reads them
/// (`parse_interval_secs` in `automations/schedule.rs`).
pub fn parse_interval(s: &str) -> Option<i64> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if let Ok(secs) = s.parse::<i64>() {
        return (secs > 0).then_some(secs);
    }
    let (mut total, mut count) = (0_i64, String::new());
    for c in s.chars() {
        if c.is_ascii_digit() {
            count.push(c);
            continue;
        }
        let unit = match c.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            'w' => 7 * 86_400,
            _ => return None,
        };
        total = total.checked_add(count.parse::<i64>().ok()?.checked_mul(unit)?)?;
        count.clear();
    }
    (count.is_empty() && total > 0).then_some(total)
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
                    t + tz.as_deref().map_or_else(|| local_offset_at(t), |z| offset_at(t, z)),
                )[11..16]
                    .to_owned()
            })
            .unwrap_or_default(),
        AutomationTrigger::Every { .. } => String::new(),
    }
}

/// The next `count` times a trigger fires after `now`. An interval counts from now, as the
/// server does when one is saved.
pub fn next_runs(trigger: &AutomationTrigger, zone: &str, now: i64, count: usize) -> Vec<i64> {
    match trigger {
        AutomationTrigger::At { at, .. } => {
            parse_iso(at).filter(|t| *t > now).into_iter().take(count).collect()
        }
        AutomationTrigger::Every { every, .. } => parse_interval(every)
            .map(|secs| (1..=count as i64).map(|n| now + n * secs).collect())
            .unwrap_or_default(),
        AutomationTrigger::Cron { cron, .. } => match (Cron::parse(cron), schedule_zone(zone)) {
            (Some(cron), Ok(zone)) => cron.next(&zone, now, count),
            _ => Vec::new(),
        },
    }
}

/// A five-field cron line, read as the server reads it (`CronExpr` in
/// `automations/schedule.rs`), to show its next runs before it is saved.
struct Cron {
    minute: Vec<i8>,
    hour: Vec<i8>,
    day: Vec<i8>,
    month: Vec<i8>,
    weekday: Vec<i8>,
    /// Both day fields are set: either one matching is enough.
    either_day: bool,
}

impl Cron {
    fn parse(line: &str) -> Option<Self> {
        let line = match line.trim() {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            other => other,
        };
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields.as_slice() else {
            return None;
        };
        Some(Self {
            minute: cron_field(minute, 0, 59, &[])?,
            hour: cron_field(hour, 0, 23, &[])?,
            day: cron_field(day, 1, 31, &[])?,
            month: cron_field(month, 1, 12, &MONTH_SHORT)?,
            weekday: cron_field(weekday, 0, 6, &DAY_SHORT)?,
            either_day: *day != "*" && *weekday != "*",
        })
    }

    fn next(&self, zone: &jiff::tz::TimeZone, now: i64, count: usize) -> Vec<i64> {
        let mut runs = Vec::new();
        let Ok(from) = jiff::Timestamp::from_second(now) else {
            return runs;
        };
        let mut date = zone.to_datetime(from).date();
        // Four years reaches the next 29 February.
        for _ in 0..4 * 366 {
            let (day, weekday) = (
                self.day.contains(&date.day()),
                self.weekday.contains(&date.weekday().to_sunday_zero_offset()),
            );
            let day_matches = if self.either_day {
                day || weekday
            } else {
                day && weekday
            };
            if day_matches && self.month.contains(&date.month()) {
                let mut day = Vec::new();
                for hour in &self.hour {
                    for minute in &self.minute {
                        // A time the clocks skip does not run; one they repeat runs twice.
                        let local = date.at(*hour, *minute, 0, 0);
                        let at = zone.to_ambiguous_timestamp(local);
                        let both = [at.earlier(), at.later()];
                        day.extend(
                            both.into_iter()
                                .flatten()
                                .filter(|t| zone.to_datetime(*t) == local)
                                .map(|t| t.as_second())
                                .filter(|t| *t > now),
                        );
                    }
                }
                day.sort_unstable();
                day.dedup();
                runs.extend(day);
                if runs.len() >= count {
                    runs.truncate(count);
                    return runs;
                }
            }
            let Ok(next) = date.tomorrow() else { break };
            date = next;
        }
        runs
    }
}

/// The values a cron field allows: `*`, lists, ranges, steps and English names.
fn cron_field(field: &str, min: i8, max: i8, names: &[&str]) -> Option<Vec<i8>> {
    let atom = |raw: &str| {
        let named = names.iter().position(|n| n.eq_ignore_ascii_case(raw));
        let value = match named {
            Some(i) => i as i8 + min,
            None => raw.parse::<i8>().ok()?,
        };
        // Sunday is 0 or 7.
        Some(if max == 6 && value == 7 { 0 } else { value })
    };
    let mut allowed = Vec::new();
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<usize>().ok().filter(|n| *n > 0)?),
            None => (part, 1),
        };
        let (from, to) = match range.split_once('-') {
            _ if range == "*" => (min, max),
            Some((a, b)) => (atom(a)?, atom(b)?),
            None if step > 1 => (atom(range)?, max),
            None => (atom(range)?, atom(range)?),
        };
        if from < min || to > max || from > to {
            return None;
        }
        allowed.extend((from..=to).step_by(step));
    }
    allowed.sort_unstable();
    allowed.dedup();
    Some(allowed)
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

/// `"Thu 11 Dec 16:30"`, of seconds already in the wanted offset.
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
            if let Some((_, zone)) = text.split_once("zoneinfo/")
                && !zone.is_empty()
            {
                return Some(zone.to_owned());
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

// ---------------------------------------------------------------------------
// Demo fixtures (only reachable from `RoutinesUiState::demo`)
// ---------------------------------------------------------------------------

fn demo_fixtures() -> (Vec<Routine>, HashMap<String, Vec<AutomationRunRecord>>) {
    let iso = |offset: i64| format_iso(DEMO_NOW + offset);
    let h = 3600;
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
    // Checks that found nothing, as far apart as the automation runs.
    let quiet = |automation: &str, from: i64, every: i64, count: i64| {
        (0..count)
            .map(|n| {
                run(
                    automation,
                    &format!("run_{automation}_quiet_{n}"),
                    from + n * every,
                    1,
                    RoutineRunStatus::Reported,
                    Some(AutomationOutcome::Quiet),
                    None,
                    Some("null"),
                )
            })
            .collect::<Vec<_>>()
    };
    let mut audit_runs = vec![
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
    audit_runs.extend(quiet("routine_audit", 3 * h + 5 * 60, 5 * 60, 8));
    let failed = |id: &str, ago: i64| {
        run(
            "routine_ci",
            id,
            ago,
            1,
            RoutineRunStatus::Failed,
            Some(AutomationOutcome::Failed),
            None,
            Some("TypeError: fetch failed (api.github.com unreachable)"),
        )
    };
    let mut ci_runs = vec![failed("run_ci_2", 60), failed("run_ci_1", 16 * 60)];
    ci_runs.extend(quiet("routine_ci", 31 * 60, 15 * 60, 8));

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
            let actual = app.draft_schedule().ok().map(|trigger| {
                assert_eq!(trigger_time(&trigger), time);
                let AutomationTrigger::At { at, .. } = trigger else {
                    panic!()
                };
                at
            });
            assert_eq!(actual.as_deref(), expected, "{day}");
        }
        app.routines.draft.timezone = TextEdit::new("+02:00");
        let AutomationTrigger::At { at, .. } = app.draft_schedule().unwrap() else {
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
        let describe = |trigger: &AutomationTrigger| describe_trigger(trigger, "Europe/London");
        assert_eq!(describe(&roundup.trigger), "Weekdays at 16:30");
        assert_eq!(roundup.time, "16:30");
        let audit = s.routine("routine_audit").unwrap();
        assert_eq!(describe(&audit.trigger), "Every 5 minutes");
        assert_eq!(audit.time, "");
        assert_eq!(parse_weekly_cron("0 10 * * 2,4"), Some((vec![2, 4], 10, 0)));
        assert_eq!(parse_weekly_cron("*/15 * * * *"), None);
        assert_eq!(weekly_cron(&[1, 2, 3, 4, 5], 16, 30), "30 16 * * 1-5");
        assert_eq!(weekly_cron(&[0, 6], 11, 0), "0 11 * * 0,6");
        assert_eq!(
            describe(&AutomationTrigger::Cron {
                cron: "*/15 * * * *".into(),
                tz: None
            }),
            "On the cron schedule */15 * * * *"
        );
        assert_eq!(parse_interval("5m"), Some(300));
        assert_eq!(parse_interval("1d"), Some(86_400));
        assert_eq!(parse_interval("1h30m"), Some(5_400));
        assert_eq!(parse_interval("90"), Some(90));
        assert_eq!(parse_interval("soon"), None);
        assert_eq!(parse_interval("5"), Some(5));
        assert_eq!(parse_interval("1h30"), None);
    }

    #[test]
    fn next_runs_follow_the_server_rules_and_the_schedule_zone() {
        let next = |cron: &str, zone: &str, now: &str, count| {
            let trigger = AutomationTrigger::Cron {
                cron: cron.into(),
                tz: None,
            };
            next_runs(&trigger, zone, parse_iso(now).unwrap(), count)
                .into_iter()
                .map(format_iso)
                .collect::<Vec<_>>()
        };
        // DEMO_NOW is a Thursday, 15:05 UTC.
        let now = "2026-12-10T15:05:00Z";
        assert_eq!(
            next("30 16 * * 1-5", "Europe/London", now, 3),
            [
                "2026-12-10T16:30:00Z",
                "2026-12-11T16:30:00Z",
                "2026-12-14T16:30:00Z"
            ]
        );
        assert_eq!(
            next("*/15 9-17 * * *", "UTC", now, 2),
            ["2026-12-10T15:15:00Z", "2026-12-10T15:30:00Z"]
        );
        assert_eq!(
            next("0 9 * * mon", "America/New_York", now, 1),
            ["2026-12-14T14:00:00Z"]
        );
        // Either day field is enough when both are set; Sunday is 0 or 7.
        assert_eq!(
            next("0 0 15 * 7", "UTC", now, 2),
            ["2026-12-13T00:00:00Z", "2026-12-15T00:00:00Z"]
        );
        assert_eq!(next("0 0 29 2 *", "UTC", now, 1), ["2028-02-29T00:00:00Z"]);
        // 02:30 comes twice on the night Berlin's clocks go back, as on the server.
        assert_eq!(
            next("30 2 * * *", "Europe/Berlin", "2026-10-24T12:00:00Z", 3),
            [
                "2026-10-25T00:30:00Z",
                "2026-10-25T01:30:00Z",
                "2026-10-26T01:30:00Z"
            ]
        );
        // 02:30 does not exist on the night Berlin's clocks go forward.
        assert_eq!(
            next("30 2 * * *", "Europe/Berlin", "2027-03-27T12:00:00Z", 1),
            ["2027-03-29T00:30:00Z"]
        );
        for bad in [
            "* * * *",
            "60 * * * *",
            "5-1 * * * *",
            "*/0 * * * *",
            "x * * * *",
        ] {
            assert!(Cron::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn relative_times_read_plainly() {
        assert_eq!(ago(DEMO_NOW - 30, DEMO_NOW), "just now");
        assert_eq!(ago(DEMO_NOW - 300, DEMO_NOW), "5 min ago");
        assert_eq!(until(DEMO_NOW + 840, DEMO_NOW), "in 14m");
        assert!(until(DEMO_NOW + 86_400, DEMO_NOW).starts_with("tomorrow "));
        assert!(
            ago(DEMO_NOW - 40 * 86_400, DEMO_NOW).contains("Oct"),
            "{}",
            ago(DEMO_NOW - 40 * 86_400, DEMO_NOW)
        );
        assert_eq!(short_span(2 * 3_600 + 600), "2h 10m");
        let daily = AutomationTrigger::Cron {
            cron: "0 12 * * *".into(),
            tz: None,
        };
        let next = |ends| next_line(&daily, "UTC", DEMO_NOW, ends);
        assert_eq!(next(None).unwrap().matches(',').count(), 2);
        assert_eq!(
            next(Some(DEMO_NOW + 86_400)).unwrap().matches(',').count(),
            0,
            "one before it ends"
        );
        assert_eq!(next(Some(DEMO_NOW)), None);
        let often = AutomationTrigger::Every {
            every: "5m".into(),
            tz: None,
        };
        let line = next_line(&often, "UTC", DEMO_NOW, None).unwrap();
        assert_eq!(line.matches("today").count(), 1, "{line}");
    }

    /// A paired host's automations (`?host=` in `RoutinesPage.vue`): choosing it clears
    /// this host's records and form; replies from before the choice, or from before a
    /// disconnect, are dropped, writes included; a write goes only to the host its form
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
            serde_json::to_value(AutomationList {
                automations: ids.iter().map(|i| record(i)).collect(),
            })
            .unwrap()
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
        assert!(s.routines.editor_open);
        assert!(s.select_routines_host(Some("work".into())));
        assert!(
            !s.select_routines_host(Some("work".into())),
            "the same host changes nothing"
        );
        assert!(s.routines.routines.is_empty() && s.routines.runs.is_empty());
        assert!(!s.routines.editor_open, "the local form closes");
        assert_eq!(s.routines.host.path("/api/automations"), "/api/automations?host=work");
        s.on_routines_reply(&stale_list, true, Some(list(&["local_a"])), None);
        s.on_routines_reply(
            &stale_save,
            true,
            Some(serde_json::to_value(record("local_b")).unwrap()),
            None,
        );
        assert!(
            s.routines.routines.is_empty(),
            "late local replies never land on work's page"
        );
        s.on_routines_reply(
            &s.routines.host.fence("routines:list"),
            true,
            Some(list(&["work_a"])),
            None,
        );
        assert_eq!(s.routines.routines.len(), 1);
        assert_eq!(s.routine_host(&s.routines.routines[0]).as_deref(), Some("work"));

        // The editor offers work's projects only, and its bots by work's own ids.
        assert_eq!(
            s.routine_projects().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["work:proj_w"]
        );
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
        assert!(
            offered.contains(&linked.as_str()) && offered.contains(&"work:proj_w"),
            "{offered:?}"
        );
        assert_eq!(
            offered.len(),
            2,
            "unlinked local projects stay off work's page: {offered:?}"
        );
        s.selected_project_id = Some(linked.clone());
        s.open_new_routine();
        assert_eq!(
            s.routines.draft.project_id.as_deref(),
            Some(linked.as_str()),
            "a linked project stays selected"
        );
        s.close_routine_editor();
        s.bots.bots.retain(|b| b.host.is_none());
        let mut remote = s.bots.bots[0].clone();
        remote.id = "work:assistant".into();
        remote.name = "Work assistant".into();
        remote.host = Some("work".into());
        s.bots.bots.push(remote);
        // Work's bots keep their qualified ids: the relay strips `work:` from a write and would
        // take a bare id for one of this host's bots.
        assert_eq!(
            s.routine_bots(),
            [("work:assistant".to_owned(), "Work assistant".to_owned())]
        );
        let wake = AutomationTarget::WakeBot {
            bot_id: "work:assistant".into(),
        };
        assert_eq!(s.target_name(&wake), "Work assistant");
        s.open_new_routine();
        s.routines.draft.name = TextEdit::new("Ask work");
        s.routines.draft.prompt = TextEdit::new("Hello");
        assert_eq!(s.draft_changes().unwrap()["target"], json!(wake));
        // A report bot goes by its own id: the relay leaves that field alone.
        assert_eq!(s.routine_report_bots()[0].0, "assistant");
        s.close_routine_editor();

        // A form opened on work: the page moving away drops its save and its reply.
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
        assert!(
            s.host_options(ROUTINE_HOSTS, Some("work"))
                .contains(&rune_kit::SelectOption::new("work", "work (offline)")),
            "the offline host stays chosen and visible"
        );
        assert_eq!(
            s.routines.host.selected(),
            Some("work"),
            "never falls back to this host"
        );
        let before = s.routines.routines[0].status;
        s.set_routine_enabled("work_a", before != AutomationStatus::Active);
        assert_eq!(
            s.routines.routines[0].status, before,
            "a refused write changes nothing here"
        );
        s.save_routine();
        assert!(!s.routines.draft.pending);
        assert!(
            s.routines.draft.error.as_deref().is_some_and(|e| e.contains("work is offline")),
            "{:?}",
            s.routines.draft.error
        );
        s.ask_delete_routine("work_a");
        s.confirm_delete_routine();
        assert_eq!(s.routines.routines.len(), 1, "no delete on an offline host");
        // Run now on work's own page is the owner's explicit request to work, refused
        // while work is offline; nothing is queued to send later.
        let work_a = s.routines.routines[0].record.clone();
        assert!(s.can_run_routine_now(&work_a), "work's page offers Run now");
        // The form is still open, so messages show there.
        assert!(s.routines.editor_open);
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
        assert!(
            s.routines.draft.error.is_none(),
            "a second press while running does nothing"
        );
        s.on_routines_reply(&run_reply, false, None, Some("boom".into()));
        assert!(s.routines.running_now.is_none(), "the reply settles it");
        assert_eq!(
            s.routines.draft.error.as_deref(),
            Some("boom"),
            "a failure is shown, not retried"
        );
        s.routines.running_now = Some("work_a".into());
        s.routines_on_disconnect();
        assert!(s.routines.running_now.is_none(), "a disconnect never resends it");
        s.routines.running_now = Some("work_a".into());
        s.settings.hosts = hosts("connected");
        s.ask_delete_routine("work_a");
        assert!(s.select_routines_host(None));
        assert!(
            s.routines.confirm_delete.is_none(),
            "a confirmation closes with its host"
        );
        assert!(
            s.routines.running_now.is_none(),
            "a host change forgets a pending run"
        );
        // This host's page still never runs an automation of a paired host's project.
        let mut paired_project = record("local_on_work_project");
        paired_project.project_id = Some("work:proj_w".into());
        assert!(!s.can_run_routine_now(&paired_project));
        s.on_routines_reply(
            &work_toggle,
            true,
            Some(serde_json::to_value(record("work_a")).unwrap()),
            None,
        );
        assert!(s.routines.routines.is_empty(), "work's late toggle reply is dropped");

        // A disconnect drops replies still owed on the same host.
        let owed = s.routines.host.fence("routines:list");
        s.routines.draft.pending = true;
        s.routines_on_disconnect();
        assert!(!s.routines.draft.pending && s.routines.draft.error.is_some());
        s.on_routines_reply(&owed, true, Some(list(&["local_a"])), None);
        assert!(
            s.routines.routines.is_empty(),
            "a reply from the old socket is dropped"
        );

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
        assert_eq!(roundup.status, AutomationStatus::Active);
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
        assert_eq!(run_result(run), ("Sent", RunTone::Reported));
        assert_eq!(run_heading(run, DEMO_NOW), "Sent 4 min ago, took 42ms");
        assert_eq!(run_duration(run, DEMO_NOW).as_deref(), Some("42ms"));
        assert_eq!(run.output.as_deref(), Some("CI failed"));
    }

    #[test]
    fn the_list_groups_by_what_needs_the_user_then_by_what_runs_next() {
        let mut s = RoutinesUiState::demo();
        let listed = |s: &RoutinesUiState| {
            s.groups()
                .into_iter()
                .map(|(g, list)| (g, list.iter().map(|a| a.id.clone()).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
        };
        let ids = |ids: &[&str]| ids.iter().map(|i| (*i).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            listed(&s),
            [
                (RoutineGroup::NeedsYou, ids(&["routine_ci"])),
                (
                    RoutineGroup::ComingUp,
                    ids(&[
                        "routine_deps",
                        "routine_audit",
                        "routine_roundup",
                        "routine_followup"
                    ])
                ),
                (RoutineGroup::Paused, ids(&["routine_tidy"])),
            ],
            "running first, then the soonest"
        );
        let line = |s: &RoutinesUiState, id: &str| {
            let a = s.routine(id).unwrap();
            routine_line(a, s.group(a), DEMO_NOW)
        };
        assert_eq!(line(&s, "routine_ci"), "Failed twice · runs again in 14m");
        assert_eq!(line(&s, "routine_deps"), "Running now, 35m");
        assert_eq!(line(&s, "routine_audit"), "In 5m");
        assert_eq!(line(&s, "routine_tidy"), "Weekends at 11:00");

        // Pausing a failing one settles it. A blocked last run needs the user.
        let ci = s.routines.iter_mut().find(|a| a.id == "routine_ci").unwrap();
        ci.status = AutomationStatus::Paused;
        assert_eq!(s.group(s.routine("routine_ci").unwrap()), RoutineGroup::Paused);
        let deps = s.routines.iter_mut().find(|a| a.id == "routine_deps").unwrap();
        let blocked = deps.last_run.as_mut().unwrap();
        blocked.status = RoutineRunStatus::Reported;
        blocked.report_status = Some(RoutineReportStatus::Blocked);
        let blocked = blocked.clone();
        assert_eq!(s.group(s.routine("routine_deps").unwrap()), RoutineGroup::NeedsYou);
        assert_eq!(line(&s, "routine_deps"), "Waiting for you");
        // One since recovered from does not, though the server still names it.
        let audit = s.routines.iter_mut().find(|a| a.id == "routine_audit").unwrap();
        audit.waiting_run = Some(blocked.clone());
        let audit = s.routine("routine_audit").unwrap();
        assert_eq!(s.group(audit), RoutineGroup::ComingUp);
        assert_eq!(s.shown_run(audit), s.runs_of("routine_audit").first());
        let once = s.routines.iter_mut().find(|a| a.id == "routine_followup").unwrap();
        once.status = AutomationStatus::Done;
        once.consecutive_failures = 1;
        assert_eq!(
            s.groups().last().unwrap().0,
            RoutineGroup::Finished,
            "it will not run again"
        );

        // A one-off still blocked after a weekend needs the user; an old failure does not.
        let once = s.routines.iter_mut().find(|a| a.id == "routine_followup").unwrap();
        let mut old = blocked;
        old.reported_at = Some(format_iso(DEMO_NOW - 3 * 86_400));
        once.last_run = Some(old);
        assert_eq!(
            s.group(s.routine("routine_followup").unwrap()),
            RoutineGroup::NeedsYou
        );
        assert_eq!(line(&s, "routine_followup"), "Waiting for you");
        let once = s.routines.iter_mut().find(|a| a.id == "routine_followup").unwrap();
        once.last_run.as_mut().unwrap().report_status = Some(RoutineReportStatus::Failed);
        assert_eq!(
            s.group(s.routine("routine_followup").unwrap()),
            RoutineGroup::Finished
        );
    }

    /// The newest runs cover every automation at once: they join each one's own list, and a
    /// run picked by hand stays open while the newest is otherwise followed.
    #[test]
    fn runs_merge_by_automation_and_a_picked_run_stays_open() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        let mut run = s.routines.runs_of("routine_audit")[0].clone();
        run.id = "run_next".into();
        run.scheduled_for = format_iso(DEMO_NOW);
        let older = s.routines.runs_of("routine_audit")[1].clone();
        s.open_routine("routine_audit");
        let reply = |s: &mut AppState, id: &str, runs: Vec<AutomationRunRecord>| {
            let payload = serde_json::to_value(AutomationRuns { runs }).unwrap();
            s.on_routines_reply(&s.routines.host.fence(id), true, Some(payload), None);
        };
        let shown = |s: &AppState| {
            let a = s.routines.routine("routine_audit").unwrap();
            s.routines.shown_run(a).map(|r| r.id.clone())
        };
        let before = s.routines.runs_of("routine_audit").len();
        reply(&mut s, "routines:log", vec![run.clone()]);
        assert_eq!(shown(&s).as_deref(), Some("run_next"), "the newest is followed");
        assert_eq!(s.routines.runs_of("routine_audit").len(), before + 1);
        reply(&mut s, "routines:log", vec![run.clone()]);
        assert_eq!(
            s.routines.runs_of("routine_audit").len(),
            before + 1,
            "one copy of each run"
        );

        s.select_routine_run("routine_audit", &older.id);
        reply(&mut s, "routines:runs:routine_audit", vec![run.clone()]);
        assert_eq!(
            shown(&s).as_deref(),
            Some(older.id.as_str()),
            "a picked run outlives its page"
        );
        s.select_routine_run("routine_audit", &run.id);
        assert!(
            s.routines.selected_run.is_none(),
            "picking the newest follows it again"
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
        s.set_draft_target(DraftTarget::Spawn(RoutineHarness::Codex));
        s.save_routine();
        assert!(!s.routines.editor_open, "{:?}", s.routines.draft.error);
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
        for bad in ["often", "0", "60"] {
            s.routines.draft.every = TextEdit::new(bad);
            s.routines.draft.every_unit = IntervalUnit::Days;
            s.save_routine();
            assert!(s.routines.editor_open && s.routines.draft.error.is_some(), "{bad}");
        }
        s.routines.draft.every = TextEdit::new("10");
        s.routines.draft.every_unit = IntervalUnit::Minutes;
        s.save_routine();
        assert!(!s.routines.editor_open);
        assert_eq!(
            s.shown_routine(false).map(|a| a.name.as_str()),
            Some("Disk watch"),
            "saving opens the automation"
        );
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
        assert!(watch.next_run_at.is_none());
        s.set_routine_enabled(&id, true);
        assert_eq!(s.routines.routine(&id).unwrap().status, AutomationStatus::Active);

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
        assert!(body.get("status").is_none(), "Pause and Resume are their own writes");
        assert_eq!(
            body["trigger"],
            json!({ "type": "every", "every": "5m", "tz": s.routines.draft.timezone.text })
        );
        assert!(body.get("enabled").is_none());
        s.close_routine_editor();

        s.open_new_routine();
        s.routines.draft.name = TextEdit::new("New one");
        assert!(s.draft_changes().is_err(), "a prompt is needed");
        s.routines.draft.prompt = TextEdit::new("Look around.");
        let body = s.draft_changes().expect("valid create");
        assert_eq!(body["enabled"], json!(true));
        assert_eq!(body["action"]["type"], json!("prompt"));
        assert_eq!(
            body["target"],
            json!({ "type": "wake_bot", "bot_id": s.routine_bots()[0].0 })
        );
        assert!(body["timezone"].as_str().is_some_and(|tz| !tz.is_empty()));
    }

    /// An edit keeps the settings the form does not show, and a finished automation given a
    /// later time starts again.
    #[test]
    fn edits_keep_hidden_settings_and_restart_a_finished_automation() {
        let mut s = AppState::demo();
        let saved = AutomationTarget::SpawnAgent {
            harness: RoutineHarness::Claude,
            preset: Some("Workhorse".into()),
            model: None,
            reasoning: Some("high".into()),
            service_tier: None,
            worktree_id: Some("worktree_1".into()),
            delivery: RoutineDelivery::Bot,
            delivery_bot_id: Some("bot_1".into()),
        };
        let a = s.routines.routines.iter_mut().find(|a| a.id == "routine_roundup").unwrap();
        a.record.target = saved.clone();
        s.open_edit_routine("routine_roundup");
        s.routines.draft.name = TextEdit::new("Renamed");
        assert_eq!(
            s.draft_changes().unwrap()["target"],
            json!(saved),
            "a rename changes nothing else"
        );
        // A model set over a preset keeps both, though the form names only the model.
        let mut both = saved.clone();
        if let AutomationTarget::SpawnAgent { model, .. } = &mut both {
            *model = Some("claude-sonnet-4-6".into());
        }
        s.routines.draft.saved_target = Some(both.clone());
        s.routines.draft.launch = DraftLaunch::Model("claude-sonnet-4-6".into());
        assert_eq!(s.draft_changes().unwrap()["target"], json!(both));
        s.routines.draft.launch = DraftLaunch::Model("claude-opus-4-6".into());
        s.routines.draft.delivery = RoutineDelivery::None;
        let body = s.draft_changes().unwrap();
        for gone in ["preset", "reasoning", "delivery_bot_id"] {
            assert!(
                body["target"].get(gone).is_none(),
                "{gone} went with the preset or bot"
            );
        }
        assert_eq!(body["target"]["worktree_id"], json!("worktree_1"));
        s.close_routine_editor();

        let once = s.routines.routines.iter_mut().find(|a| a.id == "routine_followup").unwrap();
        once.record.status = AutomationStatus::Done;
        once.record.trigger = AutomationTrigger::At {
            at: format_iso(DEMO_NOW - 3_600),
            tz: None,
        };
        s.open_edit_routine("routine_followup");
        assert!(s.draft_changes().expect("a rename").get("status").is_none());
        s.routines.draft.date = TextEdit::new("2027-01-14");
        assert_eq!(s.draft_changes().unwrap()["status"], json!("active"));
        s.close_routine_editor();
        s.open_new_routine();
        s.routines.draft.name = TextEdit::new("Too late");
        s.routines.draft.prompt = TextEdit::new("Hello");
        s.set_draft_trigger(TriggerKind::Once);
        s.routines.draft.date = TextEdit::new("2026-12-01");
        assert!(s.draft_changes().is_err(), "a new one needs a time still to come");
    }

    #[test]
    fn opening_another_automation_keeps_an_unfinished_draft() {
        let mut s = AppState::demo();
        s.open_tab(super::super::Tab::Routines);
        s.open_new_routine();
        s.set_draft_trigger(TriggerKind::Once);
        s.open_routine("routine_roundup");
        assert!(!s.routines.editor_open);
        s.open_new_routine();
        assert_eq!(
            s.routines.draft.trigger,
            TriggerKind::Once,
            "choices count as work too"
        );
        s.routines.draft.prompt = TextEdit::new("Half a thought");
        assert!(s.routines_step_back(), "Escape closes the form");
        s.open_new_routine();
        assert_eq!(s.routines.draft.prompt.text, "", "and drops what was in it");
    }

    #[test]
    fn a_run_without_a_project_opens_until_its_agent_stops() {
        use crate::state::workbench::{project_bot_sessions, project_bots};
        use crate::state::{HeldWorkbench, MobileScreen, Tab};
        let session = |id: &str, process: &str, role: &str| {
            json!({
                "id": id, "parentId": null, "parentProcessId": null, "processId": process,
                "processStatus": "running", "worktreeId": null, "harness": "claude",
                "sessionRole": role, "botId": null, "resumeStatus": "none", "resumeId": null,
                "activity": "waiting", "backgroundTasks": 0, "lastTitle": null, "displayName": null,
                "title": id,
                "model": null, "reasoning": null, "startedAt": "2026-12-10T15:00:00Z",
                "exitedAt": null
            })
        };
        let project = |id: &str, kind: &str, sessions: Vec<Value>| {
            json!({
                "project": { "id": id, "name": id, "path": "/p", "logo": null, "kind": kind,
                    "contextRevision": 0 },
                "projectSessions": sessions, "processes": [], "worktrees": [], "timers": [],
            })
        };
        let held = |version: u64, assistant: Vec<Value>| HeldWorkbench {
            epoch: "e".into(),
            version,
            snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                projects: serde_json::from_value(json!([
                    project(
                        "proj",
                        "workspace",
                        vec![session("agent", "process_1", "orchestrator")]
                    ),
                    project("assistant", "assistant", assistant),
                ]))
                .unwrap(),
                harnesses: vec![],
                sidebar_state: Default::default(),
                terminal_available: true,
            },
        };
        let main = || session("main", "process_2", "assistant");
        let running = held(1, vec![main(), session("run", "process_3", "routine")]);
        // The assistant's own conversation is never the automation's.
        assert_eq!(project_bot_sessions(&running.snapshot).len(), 1);
        assert_eq!(project_bots(&running.snapshot).len(), 1);

        let mut s = AppState::live();
        s.conn = ConnState::Live;
        s.held_workbench = Some(running.clone());
        s.sync_from_held_workbench();
        s.nav.sidebar.all_agents = true;
        assert!(!s.sessions.iter().any(|x| x.id == "run"));
        let selected = |s: &AppState| s.active_session().map(|x| x.id.clone());

        s.open_notification_target(Some("process_3"));
        assert_eq!((s.tab, selected(&s).as_deref()), (Tab::Conversation, Some("run")));
        assert_eq!(s.active_agent_process_id(), Some("process_3"));
        assert_eq!(s.selected_project_id.as_deref(), Some("proj"));
        assert_eq!(s.context_project_id().as_deref(), Some("assistant"));
        assert!(!s.sidebar_scope().iter().any(|x| x.id == "run"));
        assert!(!s.threads_scope().iter().any(|x| x.id == "run"));
        assert!(!s.routine_sessions().iter().any(|x| x.id == "run"));
        // Its todo opens in its own project, and the project's own pages stay the project's.
        s.select_todo("todo");
        assert_eq!(s.context_project_id().as_deref(), Some("assistant"));
        assert!(s.context_leaves_project(), "it could wait on another project's todos");
        s.open_tab(Tab::ProjectPages);
        assert_eq!(s.context_project_id().as_deref(), Some("proj"));
        s.open_tab(Tab::Conversation);
        s.sync_from_held_workbench();
        assert_eq!(selected(&s).as_deref(), Some("run"));

        s.select_session("agent");
        assert!(
            !s.sessions.iter().any(|x| x.id == "run"),
            "it left the list with the view"
        );
        s.select_session("run");
        s.held_workbench = Some(held(2, vec![main()]));
        s.sync_from_held_workbench();
        assert_eq!(s.tab, Tab::Routines, "another agent took its place");
        assert_eq!(selected(&s).as_deref(), Some("agent"));
        assert_eq!(s.session_for_process("process_3"), None);

        // The same when it stopped while the app was closed.
        let reopen = |session: &str, workspace_run: bool| {
            let mut s = AppState::live();
            s.conn = ConnState::Live;
            s.held_workbench = Some(held(2, vec![main()]));
            s.sync_from_held_workbench();
            s.restore_location(crate::history::Location {
                project: "proj".into(),
                session: Some(session.into()),
                tab: Tab::Conversation,
                page: s.context.page,
                section: s.shell.mobile_section,
                screen: MobileScreen::Detail,
                all: false,
                bot: None,
                pty: None,
                worktree: None,
                record: None,
                workspace_run,
            });
            (s.tab, selected(&s))
        };
        assert_eq!(reopen("run", true), (Tab::Routines, Some("agent".into())));
        assert_eq!(reopen("gone", false), (Tab::Conversation, Some("agent".into())));
    }
}
