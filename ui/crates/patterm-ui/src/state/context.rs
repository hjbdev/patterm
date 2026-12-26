//! Project & session context: todos, scratchpads, worktrees, external references
//! and imported history.
//!
//! Reads are keyed by `(project, context_revision)` so opening a page or the
//! Session Context sidebar does not re-fetch on every frame. Writes go through
//! `POST /api/projects/{id}/context/{operation}`, `POST /api/projects/{id}/worktrees`
//! and `POST /api/history/resume`. Every panel also works fully offline with the
//! demo fixtures below.

use patterm_protocol::context::{
    Page, Reference, Scratchpad, ScratchpadStatus, SessionContext, SessionWorktree, Todo,
    TodoBlocker, TodoLease, TodoPriority, TodoStatus,
};
use std::collections::HashSet;

use patterm_protocol::conversation::{MessageKind, Role};
use patterm_protocol::worktrees::{Worktree, WorktreeList};
use rune::TextEdit;
use rune_kit::{ComboboxState, SelectState};
use serde::Deserialize;
use serde_json::{Value, json};

use super::history_source::{
    HISTORY_SEARCH_DEBOUNCE_SECS, HistoryList, HistoryRead, HistorySource, history_host_of,
    history_local_matches, history_provider_matches, merge_history_recents, merge_history_search,
};
use super::record_actions::TerminalCapture;
use super::record_edit::{RecordEdit, Version};
use super::types::{ChatRow, ConnState, RowSender};
use super::{AppState, url_encode_component};
use crate::net::NetCommand;

/// Which project page is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProjectPageKind {
    Todos,
    Scratchpads,
    Worktrees,
    History,
    Media,
}

impl ProjectPageKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Todos => "Todos",
            Self::Scratchpads => "Scratchpads",
            Self::Worktrees => "Worktrees",
            Self::History => "History",
            Self::Media => "Media",
        }
    }

    pub fn all() -> [Self; 5] {
        [
            Self::Todos,
            Self::Scratchpads,
            Self::Worktrees,
            Self::History,
            Self::Media,
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TodoFilter {
    All,
    Open,
    Done,
}

impl TodoFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Open => "Open",
            Self::Done => "Done",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScratchTab {
    Active,
    Archived,
}

pub use super::history_source::{HistoryEntry, HistoryMatch, HistoryRoot};

pub(super) const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTHS_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Today in days since the Unix epoch, in the viewer's time zone.
pub fn today_days() -> i64 {
    let secs = super::routines::now_secs() + super::routines::local_offset_secs();
    secs.div_euclid(86_400)
}

/// Days since the Unix epoch of an ISO-8601 timestamp's date.
pub(super) fn iso_days(iso: &str) -> Option<i64> {
    if iso.contains('T') {
        return super::routines::parse_iso(iso).map(super::routines::local_day);
    }
    let date = iso.get(..10)?;
    let mut parts = date.split('-');
    let y = parts.next()?.parse().ok()?;
    let m = parts.next()?.parse().ok()?;
    let d = parts.next()?.parse().ok()?;
    Some(days_from_civil(y, m, d))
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

pub(super) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub(super) fn weekday(day: i64) -> &'static str {
    // 1970-01-01 was a Thursday.
    [
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
    ][day.rem_euclid(7) as usize]
}

/// The heading a time falls under (`dayLabel`): Today, Yesterday, a weekday this week, Last
/// week, then months, with the year once it isn't this one.
pub fn day_label(iso: &str, today: i64) -> String {
    let Some(day) = iso_days(iso) else {
        return "Earlier".into();
    };
    if day >= today {
        return "Today".into();
    }
    if day >= today - 1 {
        return "Yesterday".into();
    }
    if day >= today - 6 {
        return weekday(day).into();
    }
    if day >= today - 13 {
        return "Last week".into();
    }
    let (y, m, _) = civil_from_days(day);
    let (this_year, _, _) = civil_from_days(today);
    let month = MONTHS_LONG[(m - 1).clamp(0, 11) as usize];
    if y == this_year {
        month.into()
    } else {
        format!("{month} {y}")
    }
}

/// One imported message, as `GET /api/history/conversations/{id}` returns it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMessage {
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_status: Option<String>,
    #[serde(default)]
    pub tool_input_summary: Option<String>,
    #[serde(default)]
    pub tool_output_summary: Option<String>,
    #[serde(default)]
    pub provider_created_at: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// Keys the reader's rows, apart from the open conversation's.
pub const HISTORY_ROW_PREFIX: &str = "history-";

impl HistoryMessage {
    /// A read-only transcript row (`archiveTranscript` without media or reasoning).
    pub fn to_row(&self) -> Option<ChatRow> {
        let role = if self.role == "user" {
            Role::User
        } else {
            Role::Assistant
        };
        let kind = match self.kind.as_str() {
            "tool" | "tool_call" | "tool_result" => MessageKind::Tool,
            "reasoning" | "thinking" => return None,
            "notice" | "system" => MessageKind::Notice,
            _ => MessageKind::Text,
        };
        if kind != MessageKind::Tool && self.text.trim().is_empty() {
            return None;
        }
        let mut attachments = Vec::new();
        let typed = (role == Role::User && kind == MessageKind::Text)
            .then(|| super::video_notes::take(&self.text, &mut attachments))
            .flatten();
        let sender = if role == Role::User && kind == MessageKind::Text {
            super::chat_row::sender_of(&self.text)
        } else {
            RowSender::User
        };
        Some(ChatRow {
            id: self.id.clone(),
            role,
            kind,
            sender,
            text: if kind == MessageKind::Tool {
                self.tool_output_summary.clone().unwrap_or_else(|| self.text.clone())
            } else {
                typed.unwrap_or_else(|| self.text.clone())
            },
            attachments,
            title: self.tool_name.as_deref().and_then(super::chat_row::own_tool_title),
            tool_name: self.tool_name.clone(),
            tool_target: self.tool_input_summary.clone(),
            tool_failed: matches!(self.tool_status.as_deref(), Some("error" | "failed")),
            created_at: self.provider_created_at.clone().or_else(|| self.created_at.clone()),
            ..ChatRow::default()
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct HistoryConversationPage {
    #[serde(default)]
    conversation: Option<HistoryEntry>,
    #[serde(default)]
    messages: Vec<HistoryMessage>,
    #[serde(default)]
    offset: Option<i64>,
}

/// One History source: this host's project or a linked project on a paired host.
#[derive(Clone, Debug, Default)]
struct HistorySourceState {
    source: HistorySource,
    entries: Vec<HistoryEntry>,
    has_more: bool,
    list_pending: bool,
    list_appending: bool,
    list_error: Option<String>,
    search_entries: Vec<HistoryEntry>,
    search_pending: bool,
    search_error: Option<String>,
}

impl HistorySourceState {
    fn error_label(&self) -> String {
        self.source.host.clone().unwrap_or_else(|| "History".into())
    }
}

/// A day heading over imported conversations (`groupByDay` in `historyFamilies.ts`).
pub struct HistoryGroup<'a> {
    pub label: String,
    pub items: Vec<&'a HistoryEntry>,
}

/// Which worktree dialog is open (`ProjectResourcesView.vue` `formMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeForm {
    Create,
    Link,
}

/// One status group on the Todos page (`useTodoPage.ts` `groups`).
pub struct TodoGroup<'a> {
    pub status: TodoStatus,
    pub label: &'static str,
    pub items: Vec<&'a Todo>,
}

/// `TODO_STATUSES` labels.
pub fn todo_status_label(status: TodoStatus) -> &'static str {
    match status {
        TodoStatus::Backlog => "Backlog",
        TodoStatus::Open => "Open",
        TodoStatus::InProgress => "In progress",
        TodoStatus::Completed => "Completed",
    }
}

/// The most lines `scratchpad_get` returns at once.
const SCRATCHPAD_PAGE_LINES: i64 = 1000;

struct RecentSession {
    key: (String, String, u64),
    epoch: String,
    context: SessionContext,
}

/// What a link can be, with its name in the editor.
pub const LINK_KINDS: &[(&str, &str)] = &[
    ("generic", "Link"),
    ("issue", "Issue"),
    ("pull_request", "PR"),
    ("preview", "Preview"),
];

/// An attached link's editor.
pub struct LinkEdit {
    id: String,
    project_id: String,
    revision: i64,
    /// One of [`LINK_KINDS`].
    pub kind: String,
    pub url: TextEdit,
    pub identifier: TextEdit,
    pub title: TextEdit,
    /// The save waiting for its answer.
    pub saving: Option<String>,
    pub error: Option<String>,
}

/// Session context and project page state.
pub struct ContextState {
    /// The project whose context is loaded, with the revision key it was read at.
    pub loaded_key: Option<(String, u64)>,
    /// The `(project, session)` whose linked context is loaded, with its key.
    pub session_key: Option<(String, String, u64)>,
    // Same-project return visits only. Remotes have independent revisions.
    recent_sessions: Vec<RecentSession>,
    /// Local write counter added to the workbench's context revision.
    pub revision: u64,
    /// In-flight read generation; stale replies are dropped.
    pub seq: u64,
    session_seq: u64,

    pub pending_lists: HashSet<String>,
    pub more: HashSet<String>,
    search_query: String,
    search_hits: Vec<HistoryEntry>,
    /// One entry per selected project and linked paired-host project.
    history_sources: Vec<HistorySourceState>,
    /// Whether the History page is showing; peer history is only read while visible.
    history_visible: bool,
    /// The source projects and peer identities the current history read was made against.
    history_sources_key: Option<String>,
    /// Filter applied to both list and search reads.
    pub history_provider: Option<String>,
    pub history_provider_select: SelectState,
    /// Whether History searches include Codex Guardian approval reviews.
    pub history_search_reviews: bool,
    history_list_token: u64,
    history_search_token: u64,
    /// Query change waiting for the 180ms search debounce, or for the previous
    /// request to finish so the newest query can be sent.
    history_search_pending: bool,
    history_search_due_at: Option<f64>,
    history_search_inflight: Option<String>,
    pub session_error: Option<String>,
    pub session_loading: bool,
    pub history_loading: bool,
    pub error: Option<String>,
    pub notice: Option<String>,

    // Project-scoped lists.
    pub todos: Vec<Todo>,
    pub scratchpads: Vec<Scratchpad>,
    pub worktrees: Vec<Worktree>,
    pub references: Vec<Reference>,
    pub history: Vec<HistoryEntry>,

    // Session-linked lists.
    pub session_todos: Vec<Todo>,
    pub session_scratchpads: Vec<Scratchpad>,
    pub session_references: Vec<Reference>,
    pub session_worktrees: Vec<SessionWorktree>,

    // Navigation and filters.
    pub page: ProjectPageKind,
    pub sidebar_open: bool,
    pub mobile_sheet_open: bool,
    pub link_form_open: bool,
    /// The attached link being edited (`LinkEditPopover.vue`).
    pub link_edit: Option<Box<LinkEdit>>,
    pub todo_filter: TodoFilter,
    /// Only the todos of this agent, or the user's, are listed.
    pub todo_assignee: Option<String>,
    pub todo_assignee_combo: ComboboxState,
    /// The open todo's pickers for another assignee, and another todo to wait on.
    pub todo_assign_combo: ComboboxState,
    pub todo_blocker_combo: ComboboxState,
    /// Text just copied from a terminal, offered for saving to a scratchpad.
    pub capture: Option<TerminalCapture>,
    pub scratch_tab: ScratchTab,
    pub todo_query: TextEdit,
    pub scratch_query: TextEdit,
    pub worktree_query: TextEdit,
    pub history_query: TextEdit,

    // Selection.
    pub selected_todo: Option<String>,
    pub selected_scratchpad: Option<String>,
    pub scratch_editing: bool,
    pub scratch_open: bool,
    /// The project pages show a record opened from the selected bot's context.
    pub bot_records: bool,
    /// They show one opened from the context of a run that belongs to no project.
    pub run_records: bool,

    // Drafts.
    pub todo_draft: TextEdit,
    pub todo_priority: TodoPriority,
    pub todo_edit: RecordEdit,
    pub scratchpad_draft: TextEdit,
    pub scratch_edit: RecordEdit,
    /// Numbers each load of the open scratchpad, so an older one's pages are dropped.
    scratch_load: u64,
    /// The open scratchpad's pages read so far.
    scratch_pages: Option<Scratchpad>,
    pub worktree_draft: TextEdit,
    pub worktree_base: TextEdit,
    pub link_draft: TextEdit,

    /// Todo status groups folded shut (`collapsed` in `useTodoPage.ts`; Completed starts shut).
    pub todo_collapsed: HashSet<&'static str>,
    /// The open Create / Link worktree dialog.
    pub worktree_form: Option<WorktreeForm>,
    pub worktree_path_draft: TextEdit,
    /// The imported conversation open in the reader.
    pub history_open: Option<String>,
    /// The open conversation as its own read describes it, for one the lists don't hold.
    history_opened: Option<Box<HistoryEntry>>,
    pub history_rows: Vec<ChatRow>,
    pub history_rows_loading: bool,
    pub history_rows_error: Option<String>,
    pub history_expanded: HashSet<String>,
    /// The anchor message a search hit opened around, if any.
    pub history_open_anchor: Option<String>,
    /// The first message index in `history_rows`.
    pub history_window_offset: i64,
    pub history_older_loading: bool,
    pub history_older_error: Option<String>,
    pub(crate) history_read_seq: u64,
}

impl ContextState {
    /// Clean empty context state for live server connections (zero demo fixtures).
    pub fn live() -> Self {
        Self {
            loaded_key: None,
            session_key: None,
            recent_sessions: Vec::new(),
            revision: 0,
            seq: 0,
            session_seq: 0,
            pending_lists: HashSet::new(),
            more: HashSet::new(),
            search_query: String::new(),
            search_hits: Vec::new(),
            history_sources: Vec::new(),
            history_visible: false,
            history_sources_key: None,
            history_provider: None,
            history_provider_select: SelectState::default(),
            history_search_reviews: false,
            history_list_token: 0,
            history_search_token: 0,
            history_search_pending: false,
            history_search_due_at: None,
            history_search_inflight: None,
            session_error: None,
            session_loading: false,
            history_loading: false,
            error: None,
            notice: None,
            todos: Vec::new(),
            scratchpads: Vec::new(),
            worktrees: Vec::new(),
            references: Vec::new(),
            history: Vec::new(),
            session_todos: Vec::new(),
            session_scratchpads: Vec::new(),
            session_references: Vec::new(),
            session_worktrees: Vec::new(),
            page: ProjectPageKind::Todos,
            sidebar_open: false,
            mobile_sheet_open: false,
            link_form_open: false,
            link_edit: None,
            todo_filter: TodoFilter::All,
            todo_assignee: None,
            todo_assignee_combo: ComboboxState::default(),
            todo_assign_combo: ComboboxState::default(),
            todo_blocker_combo: ComboboxState::default(),
            capture: None,
            scratch_tab: ScratchTab::Active,
            todo_query: TextEdit::new(""),
            scratch_query: TextEdit::new(""),
            worktree_query: TextEdit::new(""),
            history_query: TextEdit::new(""),
            selected_todo: None,
            selected_scratchpad: None,
            scratch_editing: false,
            scratch_open: false,
            bot_records: false,
            run_records: false,
            todo_draft: TextEdit::new(""),
            todo_priority: TodoPriority::Medium,
            todo_edit: RecordEdit::default(),
            scratchpad_draft: TextEdit::new(""),
            scratch_edit: RecordEdit::default(),
            scratch_load: 0,
            scratch_pages: None,
            worktree_draft: TextEdit::new(""),
            worktree_base: TextEdit::new("HEAD"),
            link_draft: TextEdit::new(""),
            todo_collapsed: HashSet::from(["completed"]),
            worktree_form: None,
            worktree_path_draft: TextEdit::new(""),
            history_open: None,
            history_opened: None,
            history_rows: Vec::new(),
            history_rows_loading: false,
            history_rows_error: None,
            history_expanded: HashSet::new(),
            history_open_anchor: None,
            history_window_offset: 0,
            history_older_loading: false,
            history_older_error: None,
            history_read_seq: 0,
        }
    }

    pub fn demo(project_id: &str, session_id: &str) -> Self {
        let mut state = Self::live();
        state.revision = 1;
        state.load_demo(project_id, session_id);
        state
    }

    /// Wipe all demo fixtures and local drafts when hydrating from a live server.
    pub fn reset_for_live(&mut self) {
        self.loaded_key = None;
        self.session_key = None;
        self.recent_sessions.clear();
        self.revision = 0;
        self.pending_lists.clear();
        self.more.clear();
        self.search_query.clear();
        self.search_hits.clear();
        self.history_sources.clear();
        self.history_visible = false;
        self.history_sources_key = None;
        self.history_provider = None;
        self.history_provider_select = SelectState::default();
        self.history_search_reviews = false;
        self.history_list_token = self.history_list_token.wrapping_add(1);
        self.history_search_token = self.history_search_token.wrapping_add(1);
        self.history_search_pending = false;
        self.history_search_due_at = None;
        self.history_search_inflight = None;
        self.history_read_seq = self.history_read_seq.wrapping_add(1);
        self.session_error = None;
        self.session_loading = false;
        self.history_loading = false;
        self.error = None;
        self.notice = None;
        self.todos.clear();
        self.scratchpads.clear();
        self.worktrees.clear();
        self.references.clear();
        self.history.clear();
        self.session_todos.clear();
        self.session_scratchpads.clear();
        self.session_references.clear();
        self.session_worktrees.clear();
        self.selected_todo = None;
        self.todo_assignee = None;
        self.capture = None;
        self.selected_scratchpad = None;
        self.scratch_editing = false;
        self.scratch_open = false;
        self.link_form_open = false;
        self.link_edit = None;
        self.todo_draft = TextEdit::new("");
        self.todo_edit.close();
        self.scratchpad_draft = TextEdit::new("");
        self.scratch_edit.close();
        self.scratch_pages = None;
        self.worktree_draft = TextEdit::new("");
        self.link_draft = TextEdit::new("");
        self.worktree_form = None;
        self.worktree_path_draft = TextEdit::new("");
        self.close_history();
    }

    fn show_session(&mut self, ctx: SessionContext) {
        self.session_todos = ctx.todos.items;
        self.session_scratchpads = ctx.scratchpads.items;
        self.session_references = ctx.references.items;
        self.references = self.session_references.clone();
        self.session_worktrees = ctx.worktrees.items;
        self.session_error = None;
        self.session_loading = false;
    }

    /// Clears the history reader.
    pub fn close_history(&mut self) {
        self.history_read_seq = self.history_read_seq.wrapping_add(1);
        self.history_open = None;
        self.history_opened = None;
        self.history_rows.clear();
        self.history_rows_loading = false;
        self.history_rows_error = None;
        self.history_expanded.clear();
        self.history_open_anchor = None;
        self.history_window_offset = 0;
        self.history_older_loading = false;
        self.history_older_error = None;
    }

    /// The visible todos under their status headings, in working order: In progress, Open,
    /// Backlog, Completed. Within a group, todos that can start come before waiting ones.
    pub fn todo_groups(&self) -> Vec<TodoGroup<'_>> {
        let visible = self.visible_todos();
        [
            TodoStatus::InProgress,
            TodoStatus::Open,
            TodoStatus::Backlog,
            TodoStatus::Completed,
        ]
        .into_iter()
        .filter_map(|status| {
            let of = |blocked: bool| {
                visible
                    .iter()
                    .copied()
                    .filter(move |t| t.status == status && t.blocked == blocked)
            };
            let items: Vec<&Todo> = of(false).chain(of(true)).collect();
            (!items.is_empty()).then(|| TodoGroup {
                status,
                label: todo_status_label(status),
                items,
            })
        })
        .collect()
    }

    pub fn todo_group_open(&self, status: TodoStatus) -> bool {
        !self.todo_collapsed.contains(status.as_str())
    }

    pub fn toggle_todo_group(&mut self, status: TodoStatus) {
        let key = match status {
            TodoStatus::Backlog => "backlog",
            TodoStatus::Open => "open",
            TodoStatus::InProgress => "in_progress",
            TodoStatus::Completed => "completed",
        };
        if !self.todo_collapsed.remove(key) {
            self.todo_collapsed.insert(key);
        }
    }

    /// The visible conversations under day headings, newest first, against `today` (days
    /// since the Unix epoch, local).
    pub fn history_groups(&self, today: i64) -> Vec<HistoryGroup<'_>> {
        let mut groups: Vec<HistoryGroup<'_>> = Vec::new();
        for entry in self.visible_history() {
            let label = day_label(entry.time(), today);
            match groups.last_mut() {
                Some(last) if last.label == label => last.items.push(entry),
                _ => groups.push(HistoryGroup {
                    label,
                    items: vec![entry],
                }),
            }
        }
        groups
    }

    pub fn load_demo(&mut self, project_id: &str, session_id: &str) {
        self.todos = demo_todos(project_id);
        self.scratchpads = demo_scratchpads(project_id);
        self.worktrees = demo_worktrees(project_id);
        self.history = demo_history();
        self.session_worktrees = demo_session_worktrees();
        self.session_todos = self
            .todos
            .iter()
            .filter(|t| t.assignments.iter().any(|a| a == session_id))
            .cloned()
            .collect();
        self.session_scratchpads = self.scratchpads.iter().take(2).cloned().collect();
        self.session_references = demo_references(project_id);
        self.references = self.session_references.clone();
        self.loaded_key = Some((project_id.to_owned(), self.revision));
        self.session_key = Some((project_id.to_owned(), session_id.to_owned(), self.revision));
        self.pending_lists.clear();
        self.session_loading = false;
        self.history_loading = false;
        self.error = None;
        if let Some(id) = &self.selected_todo
            && !self.todos.iter().any(|t| &t.id == id)
        {
            self.selected_todo = self.todos.first().map(|t| t.id.clone());
        }
        if let Some(id) = &self.selected_scratchpad
            && !self.scratchpads.iter().any(|p| &p.id == id)
        {
            self.selected_scratchpad = self.scratchpads.first().map(|p| p.id.clone());
        }
        self.sync_selected_drafts();
    }

    pub fn visible_todos(&self) -> Vec<&Todo> {
        let query = self.todo_query.text.trim().to_ascii_lowercase();
        self.todos
            .iter()
            .filter(|t| match self.todo_filter {
                TodoFilter::All => true,
                TodoFilter::Open => t.status != TodoStatus::Completed,
                TodoFilter::Done => t.status == TodoStatus::Completed,
            })
            .filter(|t| self.todo_assignee.as_ref().is_none_or(|a| t.assignments.contains(a)))
            .filter(|t| {
                query.is_empty()
                    || t.title.to_ascii_lowercase().contains(&query)
                    || t.notes.as_deref().is_some_and(|n| n.to_ascii_lowercase().contains(&query))
            })
            .collect()
    }

    pub fn visible_scratchpads(&self) -> Vec<&Scratchpad> {
        let query = self.scratch_query.text.trim().to_ascii_lowercase();
        self.scratchpads
            .iter()
            .filter(|p| match self.scratch_tab {
                ScratchTab::Active => p.status == ScratchpadStatus::Active,
                ScratchTab::Archived => p.status == ScratchpadStatus::Archived,
            })
            .filter(|p| {
                query.is_empty()
                    || p.title.to_ascii_lowercase().contains(&query)
                    || p.body.as_deref().is_some_and(|b| b.to_ascii_lowercase().contains(&query))
            })
            .collect()
    }

    pub fn visible_worktrees(&self) -> Vec<&Worktree> {
        let query = self.worktree_query.text.trim().to_ascii_lowercase();
        self.worktrees
            .iter()
            .filter(|w| {
                query.is_empty()
                    || w.branch.as_deref().is_some_and(|b| b.to_ascii_lowercase().contains(&query))
                    || w.worktree_path.to_ascii_lowercase().contains(&query)
                    || w.host.as_deref().is_some_and(|h| h.to_ascii_lowercase().contains(&query))
            })
            .collect()
    }

    pub fn history_entry(&self, id: &str) -> Option<&HistoryEntry> {
        if self.showing_search()
            && let Some(hit) = self.search_hits.iter().find(|row| row.id == id)
        {
            return Some(hit);
        }
        self.history
            .iter()
            .chain(&self.search_hits)
            .chain(self.history_opened.as_deref())
            .find(|row| row.id == id)
    }

    pub fn showing_search(&self) -> bool {
        !self.search_query.is_empty() && self.history_query.text.trim() == self.search_query
    }

    /// Waiting on the debounce, an in-flight request, or a follow-up after one.
    pub fn history_search_pending(&self) -> bool {
        self.history_search_pending
            || self.history_search_due_at.is_some()
            || self.pending_lists.contains("search")
    }

    pub fn visible_history(&self) -> Vec<&HistoryEntry> {
        let query = self.history_query.text.trim();
        let provider = self.history_provider.as_deref();
        let rows: Vec<&HistoryEntry> = if self.showing_search() {
            self.search_hits.iter().collect()
        } else if query.is_empty() {
            self.history.iter().collect()
        } else {
            self.history
                .iter()
                .filter(|entry| history_local_matches(entry.host.as_deref(), entry, query))
                .collect()
        };
        rows.into_iter()
            .filter(|entry| history_provider_matches(entry, provider))
            .collect()
    }

    pub fn selected_todo_record(&self) -> Option<&Todo> {
        let id = self.selected_todo.as_deref()?;
        self.todos.iter().find(|t| t.id == id)
    }

    pub fn selected_scratchpad_record(&self) -> Option<&Scratchpad> {
        let id = self.selected_scratchpad.as_deref()?;
        self.scratchpads.iter().find(|p| p.id == id)
    }

    fn sync_selected_drafts(&mut self) {
        if let Some(todo) = self.selected_todo_record().map(Version::from) {
            self.todo_edit.open(todo);
        }
        if let Some(pad) = self.selected_scratchpad_record().map(Version::from) {
            self.scratch_edit.open(pad);
            self.scratch_editing = false;
        }
    }
}

impl Default for ContextState {
    fn default() -> Self {
        Self::demo("proj_patterm", "sess_rune_spike")
    }
}

impl AppState {
    /// Context is the open bot's: on its page, and on the project page of a record opened
    /// from there. A bot's records are in its own project, not the selected one.
    pub fn context_is_bots(&self) -> bool {
        match self.tab {
            super::Tab::Bots => true,
            super::Tab::ProjectPages => self.context.bot_records,
            _ => false,
        }
    }

    /// The project whose todo/scratchpad/worktree/history pages are showing.
    pub fn context_project_id(&self) -> Option<String> {
        if self.context_is_bots() {
            self.bots.selected().and_then(|bot| bot.project_id.clone())
        } else if let Some(run) = self.context_run() {
            Some(run.project_id.clone())
        } else {
            self.selected_project_id.clone()
        }
    }

    /// Context is a bot's or such an automation's, so the selected project's records aren't its.
    pub(super) fn context_leaves_project(&self) -> bool {
        self.context_is_bots() || self.context_run().is_some()
    }

    /// The open automation's agent that belongs to no project, while context is its own.
    fn context_run(&self) -> Option<&super::SessionEntry> {
        self.open_workspace_run()
            .filter(|_| self.tab != super::Tab::ProjectPages || self.context.run_records)
    }

    /// The session whose context is showing: the open bot's, else the selected agent's.
    pub fn context_session_id(&self) -> Option<String> {
        if self.context_is_bots() {
            self.bots.selected().and_then(|bot| bot.session_id.clone())
        } else {
            self.selected_session_id.clone()
        }
    }

    /// The phone's session context, and the bot chat under it, would cover the page a row opens.
    fn leave_context_sheet(&mut self) {
        self.context.mobile_sheet_open = false;
        self.leave_phone_bots();
    }

    /// Opens a record from session context on its project page.
    fn open_context_record(&mut self, page: ProjectPageKind) {
        let bots = self.context_is_bots();
        let run = self.context_run().is_some();
        self.leave_context_sheet();
        self.context.page = page;
        self.open_tab(super::Tab::ProjectPages);
        if bots || run {
            self.context.bot_records = bots;
            self.context.run_records = run && !bots;
            self.ensure_context_loaded();
        }
    }

    fn session_cache_epoch(&self, project_id: &str) -> Option<&str> {
        let held = self.held_workbench.as_ref()?;
        held.snapshot
            .projects
            .iter()
            .any(|p| p.project.project.id == project_id && p.project.remotes.is_empty())
            .then_some(held.epoch.as_str())
    }

    fn context_revision_for(&self, project_id: &str) -> u64 {
        self.workbench_context_revision(project_id).wrapping_add(self.context.revision)
    }

    /// Load the current project's context once per revision. Safe to call every frame.
    pub fn ensure_context_loaded(&mut self) {
        // A bot's page shows only its session's records, never its project's lists.
        if !matches!(self.conn, ConnState::Live | ConnState::Demo) || self.tab == super::Tab::Bots {
            return;
        }
        let Some(project_id) = self.context_project_id() else {
            return;
        };
        let history_visible =
            self.tab == super::Tab::ProjectPages && self.context.page == ProjectPageKind::History;
        if !history_visible {
            self.context.history_visible = false;
        }
        if self.context.loaded_key.as_ref().map(|(id, _)| id) != Some(&project_id) {
            self.history_resume_clear_error();
            // Another project's rows must not show, or be changed, under this one.
            self.context.todos.clear();
            self.context.scratchpads.clear();
            self.context.worktrees.clear();
            self.context.history.clear();
            self.context.todo_assignee = None;
        }
        let key = (project_id.clone(), self.context_revision_for(&project_id));
        if self.context.loaded_key.as_ref() == Some(&key) {
            if history_visible {
                self.ensure_history_loaded();
            }
            return;
        }
        if self.conn == ConnState::Demo {
            self.context.load_demo(
                &project_id,
                self.selected_session_id.as_deref().unwrap_or("sess_local"),
            );
            self.context.loaded_key = Some(key);
            if history_visible {
                self.ensure_history_loaded();
            }
            return;
        }
        if self.net.is_none() {
            return;
        }

        self.context.seq = self.context.seq.wrapping_add(1);
        self.context.loaded_key = Some(key);
        self.context.pending_lists.clear();
        self.context.more.clear();
        self.context.search_query.clear();
        self.context.search_hits.clear();
        self.context.history_sources.clear();
        self.context.history_sources_key = None;
        self.context.history_list_token = self.context.history_list_token.wrapping_add(1);
        self.context.history_search_token = self.context.history_search_token.wrapping_add(1);
        self.context.history_search_pending = false;
        self.context.history_search_due_at = None;
        self.context.history_search_inflight = None;
        self.context.error = None;

        for op in ["todo_list", "scratchpad_list"] {
            self.read_list(op, 0);
        }
        self.read_worktrees(&project_id);
        if history_visible {
            self.ensure_history_loaded();
        }
    }

    fn read_worktrees(&self, project_id: &str) {
        let Some(net) = self.net.as_ref().filter(|_| self.conn == ConnState::Live) else {
            return;
        };
        net.send(NetCommand::HttpGet {
            id: format!("ctx:{}:worktrees", self.context.seq),
            path: format!("/api/projects/{}/worktrees", url_encode_component(project_id)),
        });
    }

    /// Folders deleted outside Patterm don't change the project's revision, so worktrees
    /// already loaded are read again when their page opens.
    pub(super) fn open_context_page(&mut self) {
        let seq = self.context.seq;
        self.ensure_context_loaded();
        if self.context.page == ProjectPageKind::Worktrees
            && self.context.seq == seq
            && let Some(project_id) = self.context_project_id()
        {
            self.read_worktrees(&project_id);
        }
    }

    /// Read history only while the History page is visible. Re-entry, a link change or a
    /// replaced peer identity reloads every source; other pages never fan out to peers.
    fn ensure_history_loaded(&mut self) {
        if !matches!(self.conn, ConnState::Live | ConnState::Demo) {
            return;
        }
        let visible =
            self.tab == super::Tab::ProjectPages && self.context.page == ProjectPageKind::History;
        if !visible
            || self.context_project_id().is_none()
            || self.context.loaded_key.as_ref().map(|(p, _)| p)
                != self.context_project_id().as_ref()
        {
            self.context.history_visible = false;
            return;
        }
        if self.conn == ConnState::Demo {
            self.context.history_visible = true;
            return;
        }
        let signature = self.history_source_signature();
        let reentry = !self.context.history_visible;
        let changed = self.context.history_sources_key.as_deref() != Some(signature.as_str());
        let missing = self.context.history_sources.is_empty()
            && !self.context.pending_lists.contains("history")
            && !self.context.pending_lists.contains("search");
        self.context.history_visible = true;
        self.context.history_sources_key = Some(signature);
        if !(reentry || changed || missing) {
            return;
        }
        let searching = !self.context.history_query.text.trim().is_empty();
        self.cancel_history_search();
        self.context.search_query.clear();
        self.context.search_hits.clear();
        self.context.history_search_pending = false;
        self.context.history_search_due_at = None;
        self.send_history_list(false);
        if searching {
            self.history_search_refresh();
        }
    }

    pub fn more_context(&mut self, op: &str) {
        if op == "search" {
            self.history_search_now();
            return;
        }
        if op == "history" {
            self.send_history_list(true);
            return;
        }
        let offset = match op {
            "todo_list" => self.context.todos.len(),
            "scratchpad_list" => self.context.scratchpads.len(),
            _ => return,
        };
        self.read_list(op, offset);
    }

    fn init_history_sources(&mut self) {
        self.context.history_sources = self
            .current_history_sources()
            .into_iter()
            .map(|source| HistorySourceState {
                source,
                ..HistorySourceState::default()
            })
            .collect();
    }

    fn seed_legacy_history_sources(&mut self) {
        if self.context.history_sources.is_empty() {
            self.init_history_sources();
        }
        if self.context.history_sources.is_empty() {
            self.context.history_sources.push(HistorySourceState::default());
        }
    }

    fn history_source_still_current(&self, state: &HistorySourceState) -> bool {
        self.history_source_current(&state.source)
    }

    fn rebuild_history_list(&mut self) {
        let lists: Vec<(usize, &[HistoryEntry])> = self
            .context
            .history_sources
            .iter()
            .enumerate()
            .map(|(index, source)| (index, source.entries.as_slice()))
            .collect();
        // Newest activity first across hosts; ties keep source order, so the
        // selected project wins and no host's clock reorders another host's rows.
        self.context.history =
            merge_history_recents(&lists).into_iter().map(|row| row.entry).collect();
    }

    fn rebuild_history_search(&mut self) {
        let lists: Vec<(usize, &[HistoryEntry])> = self
            .context
            .history_sources
            .iter()
            .enumerate()
            .map(|(index, source)| (index, source.search_entries.as_slice()))
            .collect();
        // Each host returns its own relevance order; interleave rank by rank
        // instead of comparing scores from different machines.
        self.context.search_hits =
            merge_history_search(&lists).into_iter().map(|row| row.entry).collect();
    }

    fn history_source_error(source: &HistorySourceState, message: &str) -> String {
        if source.source.host.is_none() {
            message.to_owned()
        } else {
            format!("{}: {message}", source.error_label())
        }
    }

    fn sync_history_status(&mut self) {
        let list_pending = self.context.history_sources.iter().any(|s| s.list_pending);
        let search_pending = self.context.history_sources.iter().any(|s| s.search_pending);
        if list_pending {
            self.context.pending_lists.insert("history".into());
            self.context.history_loading = true;
        } else {
            self.context.pending_lists.remove("history");
            self.context.history_loading = false;
        }
        if search_pending {
            self.context.pending_lists.insert("search".into());
        } else {
            self.context.pending_lists.remove("search");
        }
        if self.context.history_sources.iter().any(|s| s.has_more) {
            self.context.more.insert("history".into());
        } else {
            self.context.more.remove("history");
        }
        let searching = !self.context.history_query.text.trim().is_empty()
            || self.context.showing_search()
            || search_pending;
        let errors: Vec<String> = self
            .context
            .history_sources
            .iter()
            .filter_map(|source| {
                let error = if searching {
                    source.search_error.as_deref()
                } else {
                    source.list_error.as_deref()
                }?;
                Some(Self::history_source_error(source, error))
            })
            .collect();
        self.context.error = (!errors.is_empty()).then(|| errors.join(" · "));
    }

    /// Read stashed history changed: refresh only while the History page is visible.
    pub fn history_changed(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let visible =
            self.tab == super::Tab::ProjectPages && self.context.page == ProjectPageKind::History;
        if !visible {
            return;
        }
        let Some(project) = self.context_project_id() else {
            return;
        };
        if self.context.loaded_key.as_ref().map(|(p, _)| p) != Some(&project) {
            return;
        }
        let searching = !self.context.history_query.text.trim().is_empty();
        self.context.history_sources_key = Some(self.history_source_signature());
        self.cancel_history_search();
        self.context.search_query.clear();
        self.context.search_hits.clear();
        self.context.history_search_pending = false;
        self.context.history_search_due_at = None;
        self.send_history_list(false);
        if searching {
            self.history_search_refresh();
        }
    }

    fn history_search_refresh(&mut self) {
        let query = self.context.history_query.text.trim().to_owned();
        if self.conn != ConnState::Live || query.is_empty() {
            return;
        }
        self.cancel_history_search();
        if self.context.history_sources.is_empty() {
            self.init_history_sources();
        }
        self.send_history_search();
    }

    fn cancel_history_search(&mut self) {
        self.context.history_search_token = self.context.history_search_token.wrapping_add(1);
        self.context.history_search_inflight = None;
        self.context.pending_lists.remove("search");
        for source in &mut self.context.history_sources {
            source.search_pending = false;
        }
    }

    fn clear_history_search_results(&mut self) {
        self.cancel_history_search();
        self.context.search_query.clear();
        self.context.search_hits.clear();
        self.context.history_search_pending = false;
        self.context.history_search_due_at = None;
        for source in &mut self.context.history_sources {
            source.search_entries.clear();
            source.search_error = None;
        }
        self.sync_history_status();
    }

    /// Choose a harness filter for history list and search reads; reloads what is visible.
    pub fn set_history_provider(&mut self, provider: Option<String>) {
        if self.context.history_provider == provider {
            return;
        }
        self.context.history_provider = provider;
        if self.conn != ConnState::Live {
            return;
        }
        let searching = !self.context.history_query.text.trim().is_empty();
        self.cancel_history_search();
        self.context.search_query.clear();
        self.context.search_hits.clear();
        self.send_history_list(false);
        if searching {
            self.history_search_refresh();
        }
    }

    /// Include or leave out Codex Guardian approval reviews in history search.
    pub fn set_history_search_reviews(&mut self, enabled: bool) {
        if self.context.history_search_reviews == enabled {
            return;
        }
        self.context.history_search_reviews = enabled;
        if self.conn == ConnState::Live && !self.context.history_query.text.trim().is_empty() {
            self.history_search_refresh();
        }
    }

    fn send_history_list(&mut self, append: bool) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        if self.selected_project_id.is_none() {
            return;
        }
        if !append {
            self.init_history_sources();
            self.context.history_list_token = self.context.history_list_token.wrapping_add(1);
            self.context.history.clear();
            self.context.more.remove("history");
        }
        if self.context.history_sources.is_empty() {
            self.sync_history_status();
            return;
        }
        let token = self.context.history_list_token;
        let seq = self.context.seq;
        let provider = self.context.history_provider.clone();
        let mut sent = false;
        for (index, source) in self.context.history_sources.iter_mut().enumerate() {
            if append && !source.has_more {
                continue;
            }
            if !append {
                source.entries.clear();
                source.has_more = false;
            }
            source.list_pending = true;
            source.list_appending = append;
            source.list_error = None;
            let offset = if append { source.entries.len() } else { 0 };
            net.send(NetCommand::HttpGet {
                id: format!("ctx:{seq}:history:{token}:{index}"),
                path: HistoryRead::list(40, offset)
                    .provider(provider.as_deref())
                    .list_path(&source.source.project),
            });
            sent = true;
        }
        if sent {
            self.context.pending_lists.insert("history".into());
            self.context.history_loading = true;
        }
        self.sync_history_status();
    }

    /// The history search field changed: wait 180ms before reading the
    /// server, as Vue does, so it is not asked per keypress.
    pub fn history_query_changed(&mut self, tx: &mut rune::Tx) {
        if self.conn != ConnState::Live || self.context_project_id().is_none() {
            return;
        }
        if self.context.history_query.text.trim().is_empty() {
            self.clear_history_search_results();
        } else {
            self.cancel_history_search();
            self.context.history_search_pending = true;
            self.context.history_search_due_at = None;
        }
        tx.request_poll();
    }

    /// Send the current history search now (Enter, or after a superseded read).
    pub fn history_search_now(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let text = self.context.history_query.text.trim().to_owned();
        if text.is_empty() {
            self.clear_history_search_results();
            return;
        }
        if self.context.pending_lists.contains("search")
            || self.context.history_search_inflight.is_some()
        {
            self.context.history_search_pending = true;
            self.context.history_search_due_at = Some(0.0);
            return;
        }
        self.send_history_search();
    }

    fn send_history_search(&mut self) -> bool {
        if self.conn != ConnState::Live {
            return false;
        }
        let Some(net) = self.net.clone() else {
            return false;
        };
        let query = self.context.history_query.text.trim().to_owned();
        if query.is_empty() || self.selected_project_id.is_none() {
            return false;
        }
        if self.context.history_sources.is_empty() {
            self.init_history_sources();
        }
        if self.context.history_sources.is_empty() {
            return false;
        }
        let token = self.context.history_search_token.wrapping_add(1);
        self.context.history_search_token = token;
        self.context.history_search_pending = false;
        self.context.history_search_due_at = None;
        self.context.search_query = query.clone();
        self.context.search_hits.clear();
        self.context.history_search_inflight = Some(query.clone());
        let seq = self.context.seq;
        let provider = self.context.history_provider.clone();
        let reviews = self.context.history_search_reviews;
        let mut sent = false;
        for (index, source) in self.context.history_sources.iter_mut().enumerate() {
            source.search_entries.clear();
            source.search_error = None;
            source.search_pending = true;
            net.send(NetCommand::HttpGet {
                id: format!("ctx:{seq}:search:{token}:{index}"),
                path: HistoryRead::search(40)
                    .provider(provider.as_deref())
                    .search_options(false, reviews)
                    .search_path(&source.source.project, &query),
            });
            sent = true;
        }
        if sent {
            self.context.pending_lists.insert("search".into());
            self.sync_history_status();
        }
        sent
    }

    /// Debounce ticks for the history search field. Returns whether a request
    /// was sent (callers need no repaint of their own).
    pub(crate) fn history_search_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let on_page =
            self.tab == super::Tab::ProjectPages && self.context.page == ProjectPageKind::History;
        if !on_page {
            self.context.history_visible = false;
            if self.conn != ConnState::Live {
                return false;
            }
            self.context.history_search_pending = false;
            self.context.history_search_due_at = None;
            return false;
        }
        if self.conn != ConnState::Live {
            return false;
        }
        if !self.context.history_visible {
            self.ensure_history_loaded();
        }
        if !self.context.history_search_pending {
            return false;
        }
        if self.context.history_query.text.trim().is_empty() {
            self.clear_history_search_results();
            return false;
        }
        let at = match self.context.history_search_due_at {
            Some(at) => at,
            None => {
                let at = now + HISTORY_SEARCH_DEBOUNCE_SECS;
                self.context.history_search_due_at = Some(at);
                tx.wake_after(std::time::Duration::from_secs_f64(HISTORY_SEARCH_DEBOUNCE_SECS));
                return false;
            }
        };
        if now < at {
            tx.wake_after(std::time::Duration::from_secs_f64((at - now).max(0.01)));
            return false;
        }
        if self.context.pending_lists.contains("search")
            || self.context.history_search_inflight.is_some()
        {
            // The in-flight reply will start this query as soon as it lands.
            return false;
        }
        self.send_history_search()
    }

    fn read_list(&mut self, op: &str, offset: usize) {
        if op == "history" {
            self.send_history_list(offset > 0);
            return;
        }
        let (Some(net), Some(project)) = (&self.net, self.context_project_id()) else {
            return;
        };
        if self.conn != ConnState::Live || !self.context.pending_lists.insert(op.into()) {
            return;
        }
        let base = format!("/api/projects/{}", url_encode_component(&project));
        let id = format!("ctx:{}:{op}", self.context.seq);
        match op {
            "todo_list" | "scratchpad_list" => net.send(NetCommand::HttpPost {
                id,
                path: format!("{base}/context/{op}"),
                body: Some(json!({ "limit": 100, "offset": offset })),
            }),
            _ => {}
        }
    }

    pub(super) fn clear_session_context(&mut self) {
        self.context.session_seq = self.context.session_seq.wrapping_add(1);
        self.context.session_key = None;
        self.context.session_loading = false;
        self.context.session_error = None;
        self.context.session_todos.clear();
        self.context.session_scratchpads.clear();
        self.context.session_references.clear();
        self.context.session_worktrees.clear();
        self.context.references.clear();
    }

    /// Keeps session context on what is showing: moving between an agent and a bot, or
    /// between bots, drops the last one's and reads the new one's.
    pub(super) fn follow_session_context(&mut self) -> bool {
        let shown = self.context.sidebar_open
            || self.context.mobile_sheet_open
            || self.tab == super::Tab::Conversation;
        let Some((_, held, _)) = &self.context.session_key else {
            return false;
        };
        if !shown || self.context_session_id().as_ref() == Some(held) {
            return false;
        }
        self.ensure_session_context_loaded();
        true
    }

    /// Load the open bot's or agent's linked todos, scratchpads, links and worktrees, never
    /// showing another's meanwhile.
    pub fn ensure_session_context_loaded(&mut self) {
        let current = self.context_session_id();
        let held = self.context.session_key.as_ref().map(|(_, held, _)| held);
        if held.is_some() && held != current.as_ref() {
            self.clear_session_context();
        }
        if !matches!(self.conn, ConnState::Live | ConnState::Demo) {
            return;
        }
        let Some(project_id) = self.context_project_id() else {
            return;
        };
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        let key = (
            project_id.clone(),
            session_id.clone(),
            self.context_revision_for(&project_id),
        );
        if self.context.session_key.as_ref() == Some(&key) {
            return;
        }
        if self.conn == ConnState::Demo {
            self.context.load_demo(&project_id, &key.1);
            self.context.session_key = Some(key);
            return;
        }
        let Some(net) = self.net.clone() else { return };

        self.context.session_seq = self.context.session_seq.wrapping_add(1);
        let seq = self.context.session_seq;
        if let Some(epoch) = self.session_cache_epoch(&project_id)
            && let Some(index) = self
                .context
                .recent_sessions
                .iter()
                .position(|entry| entry.key == key && entry.epoch == epoch)
        {
            let entry = self.context.recent_sessions.remove(index);
            self.context.session_key = Some(key.clone());
            self.context.show_session(entry.context.clone());
            self.context.recent_sessions.push(entry);
            return;
        }
        self.context.session_key = Some(key);
        self.context.session_error = None;
        self.context.session_loading = true;
        net.send(NetCommand::HttpPost {
            id: format!("ctxs:{seq}:session"),
            path: format!(
                "/api/projects/{}/context/session_context",
                url_encode_component(&project_id)
            ),
            body: Some(json!({ "session_id": session_id })),
        });
    }

    /// Force the next `ensure_*` to re-read, e.g. after refreshing.
    pub fn refresh_context(&mut self) {
        self.context.recent_sessions.clear();
        self.context.revision = self.context.revision.wrapping_add(1);
        self.ensure_context_loaded();
        self.ensure_session_context_loaded();
    }

    /// Called when the selected project changes.
    pub fn context_on_project_changed(&mut self) {
        self.context.seq = self.context.seq.wrapping_add(1);
        self.context.session_seq = self.context.session_seq.wrapping_add(1);
        self.context.reset_for_live();
        self.context.bot_records = false;
        self.context.run_records = false;
        self.context.history_query = TextEdit::new("");
        self.ensure_session_context_loaded();
    }

    /// Drop live reads after a reconnect; demo data stays put.
    pub fn context_invalidate(&mut self) {
        self.context.recent_sessions.clear();
        self.context.history_sources.clear();
        self.context.history_visible = false;
        self.context.history_sources_key = None;
        self.context.history_list_token = self.context.history_list_token.wrapping_add(1);
        self.context.history_search_token = self.context.history_search_token.wrapping_add(1);
        self.context.history_search_inflight = None;
        self.context.history_search_pending = false;
        self.context.history_search_due_at = None;
        self.context.todo_edit.disconnected();
        self.context.scratch_edit.disconnected();
        if self.conn == ConnState::Live {
            // Reads again, while the keys still say whose rows are showing.
            self.context.revision = self.context.revision.wrapping_add(1);
        }
    }

    pub fn context_bump(&mut self) {
        self.context.recent_sessions.clear();
        self.context.revision = self.context.revision.wrapping_add(1);
        if self.conn == ConnState::Live {
            // The new revision makes both reads stale; the write's reply refetches once it
            // lands. The keys still say whose rows are showing.
            return;
        }
        // Demo data is authoritative offline; keep it and just move the key.
        if let Some(project_id) = self.context_project_id() {
            let key = (project_id.clone(), self.context_revision_for(&project_id));
            self.context.loaded_key = Some(key);
            if let Some(session_id) = self.context_session_id() {
                self.context.session_key =
                    Some((project_id.clone(), session_id, self.context_revision_for(&project_id)));
            }
        }
    }

    /// The record open on the project page in view.
    pub(crate) fn open_record(&self) -> Option<&String> {
        match self.context.page {
            // A bot's or run's record belongs to its own project, not the one in the address.
            _ if self.tab != super::Tab::ProjectPages
                || self.context.bot_records
                || self.context.run_records =>
            {
                None
            }
            ProjectPageKind::Todos => self.context.selected_todo.as_ref(),
            ProjectPageKind::Scratchpads => {
                self.context.selected_scratchpad.as_ref().filter(|_| self.context.scratch_open)
            }
            ProjectPageKind::History => self.context.history_open.as_ref(),
            ProjectPageKind::Worktrees | ProjectPageKind::Media => None,
        }
    }

    /// Opens a record on the project page in view, unless it is open already: its edits stay.
    pub(super) fn open_project_record(&mut self, id: &str, message: Option<&str>) {
        if message.is_none() && self.open_record().is_some_and(|open| open == id) {
            return;
        }
        match self.context.page {
            ProjectPageKind::Todos => self.select_todo(id),
            ProjectPageKind::Scratchpads => self.select_scratchpad(id),
            ProjectPageKind::History => self.open_history_at(id, message),
            ProjectPageKind::Worktrees | ProjectPageKind::Media => {}
        }
    }

    pub fn select_todo(&mut self, id: &str) {
        self.context.selected_todo = Some(id.to_owned());
        self.context.todo_edit.close();
        self.context.todo_assign_combo.close();
        self.context.todo_blocker_combo.close();
        self.open_context_record(ProjectPageKind::Todos);
        self.ensure_context_loaded();
        self.load_remaining_todos();
        if self.conn != ConnState::Demo {
            self.load_todo();
        } else if let Some(todo) = self.context.selected_todo_record().map(Version::from) {
            // Only demo rows have their notes.
            self.context.todo_edit.open(todo);
        }
    }

    /// Reads the whole open todo. Its editor opens once it arrives.
    fn load_todo(&self) {
        let (ConnState::Live, Some(net), Some(id)) =
            (self.conn, &self.net, &self.context.selected_todo)
        else {
            return;
        };
        let project_id = self.context_project_id().unwrap_or_default();
        net.send(NetCommand::HttpPost {
            id: format!("ctx:{}:todo_get", self.context.seq),
            path: format!("/api/projects/{}/context/todo_get", url_encode_component(&project_id)),
            body: Some(json!({ "todo_id": id })),
        });
    }

    fn on_todo(&mut self, todo: &Todo) {
        if self.context.selected_todo.as_deref() != Some(todo.id.as_str()) {
            return;
        }
        let edit = &mut self.context.todo_edit;
        if edit.opened().is_some() {
            edit.refresh(todo.into());
        } else {
            edit.open(todo.into());
        }
    }

    /// Reads the open todo again when the list shows a newer version.
    fn refresh_open_todo(&mut self) {
        let Some(listed) = self.context.selected_todo_record().map(|todo| todo.revision) else {
            return;
        };
        if self.context.todo_edit.opened().is_none_or(|opened| opened.revision < listed) {
            self.load_todo();
        }
    }

    pub fn open_session_todo(&mut self, id: &str) {
        self.select_todo(id);
    }

    pub fn create_todo(&mut self, for_session: bool) {
        if !self.can_change() {
            return;
        }
        let title = self.context.todo_draft.text.trim().to_owned();
        if title.is_empty() {
            self.context.error = Some("A todo needs a title.".into());
            return;
        }
        let priority = self.context.todo_priority;
        let project_id = self.context_project_id().unwrap_or_default();
        let session_id = self.context_session_id().unwrap_or_default();

        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            let mut body = json!({ "title": title, "priority": priority.as_str() });
            if for_session && !session_id.is_empty() {
                body["assignee_id"] = Value::String(session_id);
            }
            net.send(NetCommand::HttpPost {
                id: format!("ctx:{}:mutate", self.context.seq),
                path: format!(
                    "/api/projects/{}/context/todo_create",
                    url_encode_component(&project_id)
                ),
                body: Some(body),
            });
        } else {
            let now = "2026-12-08T12:00:00Z".to_owned();
            let todo = Todo {
                id: format!("todo_{}", crate::state::uuid::new_v4()),
                project_id,
                title,
                notes: None,
                status: TodoStatus::Open,
                priority,
                revision: 0,
                created_at: now.clone(),
                updated_at: now,
                completed_at: None,
                created_by_actor: Some("user".into()),
                assignments: if for_session && !session_id.is_empty() {
                    vec![session_id]
                } else {
                    Vec::new()
                },
                blockers: Vec::new(),
                lease: None,
                blocked: false,
            };
            if for_session && !todo.assignments.is_empty() {
                self.context.session_todos.insert(0, todo.clone());
            }
            // Quick add keeps the list in view (`TodoQuickAdd.vue`); it doesn't open the todo.
            self.context.todos.insert(0, todo);
        }
        self.context.todo_draft = TextEdit::new("");
        self.context.notice = Some("Todo created".into());
        self.context_bump();
    }

    pub fn set_todo_status(&mut self, id: &str, status: TodoStatus) {
        if !self.can_change() {
            return;
        }
        let record = self
            .context
            .todos
            .iter()
            .find(|t| t.id == id)
            .or_else(|| self.context.session_todos.iter().find(|t| t.id == id))
            .cloned();
        let Some(todo) = record else { return };
        let project_id = self.context_project_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            net.send(NetCommand::HttpPost {
                id: format!("ctx:{}:mutate", self.context.seq),
                path: format!(
                    "/api/projects/{}/context/todo_update",
                    url_encode_component(&project_id)
                ),
                body: Some(json!({
                    "todo_id": id,
                    "revision": todo.revision,
                    "status": status.as_str(),
                })),
            });
        } else {
            let completed_at =
                (status == TodoStatus::Completed).then(|| "2026-12-08T12:01:00Z".to_owned());
            for list in [&mut self.context.todos, &mut self.context.session_todos] {
                if let Some(item) = list.iter_mut().find(|t| t.id == id) {
                    item.status = status;
                    item.revision += 1;
                    item.completed_at = completed_at.clone();
                    item.updated_at = "2026-12-08T12:01:00Z".into();
                }
            }
        }
        self.context.notice = Some(format!("Todo {}", status.as_str().replace('_', " ")));
        self.context_bump();
    }

    /// Sets a todo's priority from its dialog (`todo_update`).
    pub fn set_todo_priority(&mut self, id: &str, priority: TodoPriority) {
        if !self.can_change() {
            return;
        }
        let Some(todo) = self.context.todos.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if todo.priority == priority {
            return;
        }
        let project_id = self.context_project_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            net.send(NetCommand::HttpPost {
                id: format!("ctx:{}:mutate", self.context.seq),
                path: format!(
                    "/api/projects/{}/context/todo_update",
                    url_encode_component(&project_id)
                ),
                body: Some(json!({
                    "todo_id": id,
                    "revision": todo.revision,
                    "priority": priority.as_str(),
                })),
            });
        } else {
            for list in [&mut self.context.todos, &mut self.context.session_todos] {
                if let Some(item) = list.iter_mut().find(|t| t.id == id) {
                    item.priority = priority;
                    item.revision += 1;
                    item.updated_at = "2026-12-08T12:01:00Z".into();
                }
            }
        }
        self.context.notice = Some(format!("Priority set to {}", priority.as_str()));
        self.context_bump();
    }

    pub fn toggle_todo_status(&mut self, id: &str) {
        let status = self
            .context
            .todos
            .iter()
            .find(|t| t.id == id)
            .or_else(|| self.context.session_todos.iter().find(|t| t.id == id))
            .map(|t| t.status);
        let Some(status) = status else { return };
        let next = if status == TodoStatus::Completed {
            TodoStatus::Open
        } else {
            TodoStatus::Completed
        };
        self.set_todo_status(id, next);
    }

    pub fn save_todo_edits(&mut self) {
        if !self.can_change() {
            return;
        }
        let Some(save) = self.context.todo_edit.begin_save() else {
            return;
        };
        if self.conn == ConnState::Live {
            self.send_record_save(
                "todo",
                &save.id,
                json!({
                    "todo_id": save.id,
                    "revision": save.revision,
                    "title": save.title,
                    "notes": save.body,
                }),
            );
            return;
        }
        for list in [&mut self.context.todos, &mut self.context.session_todos] {
            if let Some(item) = list.iter_mut().find(|t| t.id == save.id) {
                item.title = save.title.clone();
                item.notes = (!save.body.trim().is_empty()).then(|| save.body.clone());
                item.revision += 1;
                item.updated_at = "2026-12-08T12:02:00Z".into();
            }
        }
        self.context.todo_edit.saved(Version {
            revision: save.revision + 1,
            ..save
        });
        self.context.notice = Some("Todo saved".into());
        self.context_bump();
    }

    /// Its reply shows on the record's editor (`on_record_saved`).
    fn send_record_save(&mut self, kind: &str, id: &str, body: Value) {
        let Some(net) = &self.net else { return };
        let project_id = self.context_project_id().unwrap_or_default();
        net.send(NetCommand::HttpPost {
            id: format!("ctx:{}:{kind}_save:{id}", self.context.seq),
            path: format!(
                "/api/projects/{}/context/{kind}_update",
                url_encode_component(&project_id)
            ),
            body: Some(body),
        });
    }

    fn on_record_saved(
        &mut self,
        op: &str,
        record_id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let todo = op == "todo_save";
        let value = result.unwrap_or_default();
        let saved = match (ok, todo) {
            (false, _) => None,
            (true, true) => serde_json::from_value::<Todo>(value).ok().map(|t| Version::from(&t)),
            (true, false) => {
                serde_json::from_value::<Scratchpad>(value).ok().map(|p| Version::from(&p))
            }
        };
        let edit = if todo {
            &mut self.context.todo_edit
        } else {
            &mut self.context.scratch_edit
        };
        let stored = saved.is_some();
        let failure = match saved {
            Some(saved) => {
                edit.saved(saved);
                None
            }
            None => edit.save_failed(
                record_id,
                error.unwrap_or_else(|| "The save couldn't be confirmed.".into()),
            ),
        };
        if stored {
            self.context.notice = Some(
                if todo {
                    "Todo saved"
                } else {
                    "Scratchpad saved"
                }
                .to_owned(),
            );
            if !todo && !self.context.scratch_edit.dirty() {
                self.context.scratch_editing = false;
            }
        }
        // Reading again shows the new version, or the one that won a conflict.
        self.context_bump();
        self.ensure_context_loaded();
        self.ensure_session_context_loaded();
        if failure.is_some() {
            self.context.error = failure;
        }
    }

    /// Drops the open todo's unsaved text and shows the latest version.
    pub fn discard_todo_edits(&mut self) {
        self.context.todo_edit.discard();
        self.refresh_open_todo();
    }

    pub fn create_scratchpad(&mut self, for_session: bool) {
        if !self.can_change() {
            return;
        }
        let title = self.context.scratchpad_draft.text.trim().to_owned();
        if title.is_empty() {
            self.context.error = Some("A scratchpad needs a title.".into());
            return;
        }
        let project_id = self.context_project_id().unwrap_or_default();
        let session_id = self.context_session_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            let mut body = json!({ "title": title, "body": "" });
            if for_session && !session_id.is_empty() {
                body["session_id"] = Value::String(session_id);
            }
            net.send(NetCommand::HttpPost {
                id: format!("ctx:{}:mutate", self.context.seq),
                path: format!(
                    "/api/projects/{}/context/scratchpad_create",
                    url_encode_component(&project_id)
                ),
                body: Some(body),
            });
        } else {
            let pad = Scratchpad {
                id: format!("pad_{}", crate::state::uuid::new_v4()),
                project_id,
                title,
                body: Some(String::new()),
                status: ScratchpadStatus::Active,
                revision: 0,
                created_at: "2026-12-08T12:00:00Z".into(),
                updated_at: "2026-12-08T12:00:00Z".into(),
                created_by_actor: Some("user".into()),
                total_lines: None,
                offset: None,
                truncated: None,
            };
            if for_session {
                self.context.session_scratchpads.insert(0, pad.clone());
            }
            self.context.scratchpads.insert(0, pad.clone());
            self.context.selected_scratchpad = Some(pad.id.clone());
            self.context.page = ProjectPageKind::Scratchpads;
            self.context.scratch_open = true;
            self.context.sync_selected_drafts();
        }
        self.context.scratchpad_draft = TextEdit::new("");
        self.context.notice = Some("Scratchpad created".into());
        self.context_bump();
    }

    pub fn select_scratchpad(&mut self, id: &str) {
        self.context.scratch_edit.close();
        self.context.selected_scratchpad = Some(id.to_owned());
        self.context.scratch_open = true;
        self.context.scratch_editing = false;
        self.open_context_record(ProjectPageKind::Scratchpads);
        let loaded = self.context.selected_scratchpad_record().filter(|pad| pad.body.is_some());
        match loaded.map(Version::from) {
            Some(pad) => self.context.scratch_edit.open(pad),
            None => self.load_scratchpad(),
        }
    }

    /// Reads the whole open scratchpad, a page of lines at a time.
    fn load_scratchpad(&mut self) {
        self.context.scratch_load = self.context.scratch_load.wrapping_add(1);
        self.context.scratch_pages = None;
        self.read_scratchpad_page(0);
    }

    fn read_scratchpad_page(&mut self, offset: i64) {
        let (ConnState::Live, Some(net), Some(id)) =
            (self.conn, &self.net, &self.context.selected_scratchpad)
        else {
            return;
        };
        let project_id = self.context_project_id().unwrap_or_default();
        net.send(NetCommand::HttpPost {
            id: format!(
                "ctx:{}:scratchpad_get:{}",
                self.context.seq, self.context.scratch_load
            ),
            path: format!(
                "/api/projects/{}/context/scratchpad_get",
                url_encode_component(&project_id)
            ),
            body: Some(json!({
                "scratchpad_id": id,
                "mode": "content",
                "offset": offset,
                "limit": SCRATCHPAD_PAGE_LINES,
            })),
        });
    }

    /// One page of the open scratchpad. Its editor opens once it has them all.
    fn on_scratchpad_page(&mut self, page: Scratchpad) {
        if self.context.selected_scratchpad.as_deref() != Some(page.id.as_str()) {
            return;
        }
        let next = page.offset.unwrap_or_default() + SCRATCHPAD_PAGE_LINES;
        let more = page.truncated == Some(true);
        let pad = match self.context.scratch_pages.take() {
            Some(pages) if pages.revision != page.revision => {
                // It changed between pages, so they don't belong together.
                self.load_scratchpad();
                return;
            }
            Some(mut pages) => {
                let body = pages.body.get_or_insert_default();
                body.push('\n');
                body.push_str(page.body.as_deref().unwrap_or_default());
                pages
            }
            None => page,
        };
        if more {
            self.context.scratch_pages = Some(pad);
            self.read_scratchpad_page(next);
            return;
        }
        let version = Version::from(&pad);
        if let Some(item) = self.context.scratchpads.iter_mut().find(|p| p.id == pad.id) {
            *item = pad;
        }
        let edit = &mut self.context.scratch_edit;
        if edit.opened().is_some() {
            edit.refresh(version);
        } else if self.context.scratch_open {
            edit.open(version);
        }
    }

    /// Reads the open scratchpad again when the list shows a newer version.
    fn refresh_open_scratchpad(&mut self) {
        if !self.context.scratch_open {
            return;
        }
        let Some(listed) = self.context.selected_scratchpad_record().map(|pad| pad.revision) else {
            return;
        };
        if self.context.scratch_edit.opened().is_none_or(|opened| opened.revision < listed) {
            self.load_scratchpad();
        }
    }

    pub fn save_scratchpad(&mut self) {
        if !self.can_change() {
            return;
        }
        let Some(save) = self.context.scratch_edit.begin_save() else {
            return;
        };
        if self.conn == ConnState::Live {
            self.send_record_save(
                "scratchpad",
                &save.id,
                json!({
                    "scratchpad_id": save.id,
                    "revision": save.revision,
                    "title": save.title,
                    "body": save.body,
                }),
            );
            return;
        }
        for list in [
            &mut self.context.scratchpads,
            &mut self.context.session_scratchpads,
        ] {
            if let Some(item) = list.iter_mut().find(|p| p.id == save.id) {
                item.title = save.title.clone();
                item.body = Some(save.body.clone());
                item.revision += 1;
                item.updated_at = "2026-12-08T12:03:00Z".into();
            }
        }
        self.context.scratch_edit.saved(Version {
            revision: save.revision + 1,
            ..save
        });
        self.context.scratch_editing = false;
        self.context.notice = Some("Scratchpad saved".into());
        self.context_bump();
    }

    /// Drops the open scratchpad's unsaved text and shows the latest version.
    pub fn discard_scratchpad_edits(&mut self) {
        self.context.scratch_edit.discard();
        self.refresh_open_scratchpad();
    }

    pub fn close_scratchpad(&mut self) {
        self.context.scratch_edit.close();
        self.context.scratch_open = false;
        self.context.scratch_editing = false;
    }

    /// Fill the edit drafts from the current selection (used by scenes/tests).
    pub fn context_reload_edits(&mut self) {
        self.context.sync_selected_drafts();
    }

    pub fn set_scratchpad_archived(&mut self, id: &str, archived: bool) {
        if !self.can_change() {
            return;
        }
        let Some(pad) = self.context.scratchpads.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let status = if archived {
            ScratchpadStatus::Archived
        } else {
            ScratchpadStatus::Active
        };
        let project_id = self.context_project_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            net.send(NetCommand::HttpPost {
                id: format!("ctx:{}:mutate", self.context.seq),
                path: format!(
                    "/api/projects/{}/context/scratchpad_update",
                    url_encode_component(&project_id)
                ),
                body: Some(json!({
                    "scratchpad_id": id,
                    "revision": pad.revision,
                    "status": status.as_str(),
                })),
            });
        } else {
            for list in [
                &mut self.context.scratchpads,
                &mut self.context.session_scratchpads,
            ] {
                if let Some(item) = list.iter_mut().find(|p| p.id == id) {
                    item.status = status;
                    item.revision += 1;
                }
            }
        }
        self.context.notice = Some(if archived {
            "Scratchpad archived".into()
        } else {
            "Scratchpad restored".into()
        });
        self.context_bump();
    }

    pub fn create_worktree(&mut self) {
        if !self.can_change() {
            return;
        }
        let name = self.context.worktree_draft.text.trim().to_owned();
        if name.is_empty() {
            self.context.error = Some("A worktree needs a name.".into());
            return;
        }
        let base = self.context.worktree_base.text.trim().to_owned();
        let path = self.context.worktree_path_draft.text.trim().to_owned();
        let project_id = self.context_project_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            net.send(NetCommand::HttpPost {
                id: format!("ctxw:{}:create", self.context.seq),
                path: format!("/api/projects/{}/worktrees", url_encode_component(&project_id)),
                body: Some(json!({
                    "name": name,
                    "base_ref": if base.is_empty() { "HEAD".to_owned() } else { base },
                    "worktree_path": (!path.is_empty()).then_some(path),
                })),
            });
        } else {
            let slug: String = name
                .to_ascii_lowercase()
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
                .collect();
            let slug = slug.trim_matches('-').to_owned();
            let project_path = self
                .active_project()
                .map(|p| p.path.clone())
                .unwrap_or_else(|| "~/Dev/patterm-desktop".into());
            let wt = Worktree {
                id: format!("wt_{}", crate::state::uuid::new_v4()),
                repo_path: project_path.clone(),
                worktree_path: if path.is_empty() {
                    format!("{project_path}/.worktrees/{slug}")
                } else {
                    path
                },
                branch: Some(format!("patterm/{slug}")),
                host: None,
            };
            self.context.worktrees.push(wt);
            self.context.notice = Some(format!("Worktree patterm/{slug} created"));
        }
        self.context.worktree_draft = TextEdit::new("");
        self.context_bump();
    }

    pub fn open_session_worktree(&mut self, id: &str) {
        self.leave_context_sheet();
        self.select_worktree(id);
    }

    pub fn attach_link(&mut self) {
        if !self.can_change() {
            return;
        }
        let url = self.context.link_draft.text.trim().to_owned();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            self.context.error = Some("Links must start with http:// or https://".into());
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        let project_id = self.context_project_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            net.send(NetCommand::HttpPost {
                id: format!("ctx:{}:mutate", self.context.seq),
                path: format!(
                    "/api/projects/{}/context/reference_attach",
                    url_encode_component(&project_id)
                ),
                body: Some(json!({
                    "target_type": "session",
                    "target_id": session_id,
                    "url": url,
                    "provider": "generic",
                    "resource_type": "generic",
                })),
            });
        } else {
            let reference = Reference {
                id: format!("ref_{}", crate::state::uuid::new_v4()),
                project_id,
                url,
                provider: "generic".into(),
                resource_type: "generic".into(),
                external_id: None,
                identifier: None,
                title: None,
                revision: 0,
                created_at: "2026-12-08T12:04:00Z".into(),
                updated_at: "2026-12-08T12:04:00Z".into(),
            };
            self.context.session_references.insert(0, reference.clone());
            self.context.references.insert(0, reference);
            self.context.notice = Some("Link attached".into());
        }
        self.context.link_draft = TextEdit::new("");
        self.context.link_form_open = false;
        self.context_bump();
    }

    pub fn detach_link(&mut self, id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        let project_id = self.context_project_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            net.send(NetCommand::HttpPost {
                id: format!("ctx:{}:mutate", self.context.seq),
                path: format!(
                    "/api/projects/{}/context/reference_detach",
                    url_encode_component(&project_id)
                ),
                body: Some(json!({
                    "target_type": "session",
                    "target_id": session_id,
                    "reference_id": id,
                })),
            });
        } else {
            self.context.session_references.retain(|r| r.id != id);
            self.context.references.retain(|r| r.id != id);
            self.context.notice = Some("Link detached".into());
        }
        self.context_bump();
    }

    /// Opens the editor for an attached link. A save names the version it opened, so the server
    /// refuses it if the link has changed since.
    pub fn open_link_edit(&mut self, id: &str) {
        let Some(project_id) = self.context_project_id() else {
            return;
        };
        let ctx = &mut self.context;
        let Some(link) = ctx.session_references.iter().chain(&ctx.references).find(|r| r.id == id)
        else {
            return;
        };
        let known = LINK_KINDS.iter().any(|(kind, _)| *kind == link.resource_type);
        ctx.link_edit = Some(Box::new(LinkEdit {
            id: link.id.clone(),
            project_id,
            revision: link.revision,
            kind: if known {
                link.resource_type.clone()
            } else {
                "generic".into()
            },
            url: TextEdit::new(&link.url),
            identifier: TextEdit::new(link.identifier.as_deref().unwrap_or_default()),
            title: TextEdit::new(link.title.as_deref().unwrap_or_default()),
            saving: None,
            error: None,
        }));
    }

    pub fn close_link_edit(&mut self) {
        self.context.link_edit = None;
    }

    pub fn save_link_edit(&mut self) {
        if !self.can_change() {
            return;
        }
        let (seq, live) = (self.context.seq, self.conn == ConnState::Live);
        let Some(edit) = &mut self.context.link_edit else {
            return;
        };
        if edit.saving.is_some() {
            return;
        }
        let url = edit.url.text.trim().to_owned();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            edit.error = Some("Links must start with http:// or https://".into());
            return;
        }
        edit.error = None;
        if live {
            let Some(net) = self.net.clone() else { return };
            let request = format!("ctx:{seq}:link_save:{}", crate::state::uuid::new_v4());
            net.send(NetCommand::HttpPost {
                id: request.clone(),
                path: format!(
                    "/api/projects/{}/context/reference_update",
                    url_encode_component(&edit.project_id)
                ),
                body: Some(json!({
                    "reference_id": edit.id,
                    "revision": edit.revision,
                    "url": url,
                    "resource_type": edit.kind,
                    "identifier": edit.identifier.text.trim(),
                    "title": edit.title.text.trim(),
                })),
            });
            edit.saving = Some(request);
            return;
        }
        let Some(edit) = self.context.link_edit.take() else {
            return;
        };
        let ctx = &mut self.context;
        for link in ctx.session_references.iter_mut().chain(&mut ctx.references) {
            if link.id == edit.id {
                link.url = url.clone();
                link.resource_type = edit.kind.clone();
                link.identifier = Some(edit.identifier.text.trim().to_owned());
                link.title = Some(edit.title.text.trim().to_owned());
                link.revision += 1;
            }
        }
        self.context_bump();
    }

    /// The answer to a link save. A refusal stays in the editor that asked, with its text.
    fn on_link_saved(&mut self, request: &str, ok: bool, error: Option<String>) {
        let open = self
            .context
            .link_edit
            .as_mut()
            .filter(|edit| edit.saving.as_deref() == Some(request));
        if ok {
            if open.is_some() {
                self.context.link_edit = None;
            }
            self.context_bump();
            self.ensure_context_loaded();
            self.ensure_session_context_loaded();
            return;
        }
        let error = error.unwrap_or_else(|| "Could not save the link".into());
        match open {
            Some(edit) => {
                edit.saving = None;
                edit.error = Some(error);
            }
            None => self.context.session_error = Some(error),
        }
    }

    /// Closes the todo dialog.
    pub fn close_todo(&mut self) {
        self.context.todo_edit.close();
        self.context.selected_todo = None;
    }

    /// Opens the Create or Link worktree dialog with empty fields.
    pub fn open_worktree_form(&mut self, form: WorktreeForm) {
        self.context.worktree_form = Some(form);
        self.context.worktree_draft = TextEdit::new("");
        self.context.worktree_path_draft = TextEdit::new("");
        self.context.error = None;
    }

    pub fn close_worktree_form(&mut self) {
        self.context.worktree_form = None;
    }

    /// Submits the open worktree dialog.
    pub fn submit_worktree_form(&mut self) {
        if !self.can_change() {
            return;
        }
        match self.context.worktree_form {
            Some(WorktreeForm::Create) => {
                if self.context.worktree_draft.text.trim().is_empty() {
                    self.context.error = Some("A worktree needs a name.".into());
                    return;
                }
                self.create_worktree();
            }
            Some(WorktreeForm::Link) => {
                if !self.link_worktree() {
                    return;
                }
            }
            None => return,
        }
        self.context.worktree_form = None;
    }

    /// Links an existing worktree directory (`POST /api/projects/{id}/worktrees/link`).
    pub fn link_worktree(&mut self) -> bool {
        if !self.can_change() {
            return false;
        }
        let path = self.context.worktree_path_draft.text.trim().to_owned();
        if path.is_empty() {
            self.context.error = Some("Linking needs the worktree's path.".into());
            return false;
        }
        let project_id = self.context_project_id().unwrap_or_default();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                return false;
            };
            net.send(NetCommand::HttpPost {
                id: format!("ctxw:{}:link", self.context.seq),
                path: format!("/api/projects/{}/worktrees/link", url_encode_component(&project_id)),
                body: Some(json!({ "worktree_path": path })),
            });
        } else {
            let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("worktree");
            let repo_path = self
                .active_project()
                .map(|p| p.path.clone())
                .unwrap_or_else(|| "~/Dev/patterm-desktop".into());
            self.context.worktrees.push(Worktree {
                id: format!("wt_{}", crate::state::uuid::new_v4()),
                repo_path,
                worktree_path: path.clone(),
                branch: Some(name.to_owned()),
                host: None,
            });
            self.context.notice = Some(format!("Worktree {name} linked"));
        }
        self.context.worktree_path_draft = TextEdit::new("");
        self.context_bump();
        true
    }

    /// Unlinks a worktree from the project (`DELETE /api/worktrees/{id}`). The directory and
    /// branch stay where they are.
    pub fn unlink_worktree(&mut self, id: &str) {
        if !self.can_change() {
            return;
        }
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else { return };
            net.send(NetCommand::HttpDelete {
                id: format!("ctxw:{}:abandon", self.context.seq),
                path: format!("/api/worktrees/{}", url_encode_component(id)),
            });
        } else {
            self.context.worktrees.retain(|w| w.id != id);
            self.context.notice = Some("Worktree unlinked".into());
        }
        self.context_bump();
    }

    /// `ProjectResourcesView.vue` `openShell`: a shell in the worktree, opened in the drawer.
    pub fn open_worktree_terminal(&mut self, worktree_id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(project_id) = self.context_project_id() else {
            return;
        };
        self.shell.terminal_drawer_open = true;
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPost {
                    id: "spawn_terminal".into(),
                    path: "/api/processes".into(),
                    body: Some(json!({
                        "project_id": project_id,
                        "worktree_id": worktree_id,
                    })),
                });
            }
            return;
        }
        // Demo mode never touches the network: add a local shell for the worktree.
        let short = crate::state::uuid::new_v4();
        let short = &short[..8];
        let pty = format!("pty_{short}");
        self.processes.push(crate::state::types::ProcessEntry {
            id: format!("proc_{short}"),
            owner_process_id: None,
            project_id,
            name: "shell".into(),
            command: String::new(),
            status: "running".into(),
            activity: "idle".into(),
            pty_process_id: pty.clone(),
            worktree_id: Some(worktree_id.to_owned()),
            host: None,
        });
        self.bind_drawer_pty(&pty);
    }

    /// Opens an imported conversation in the reader, reading its newest page or around a
    /// search hit's matched message.
    pub fn open_history(&mut self, id: &str) {
        self.open_history_at(id, None);
    }

    pub fn open_history_at(&mut self, id: &str, anchor: Option<&str>) {
        if !matches!(self.conn, ConnState::Live | ConnState::Demo) {
            return;
        }
        let anchor = anchor.map(str::to_owned).or_else(|| {
            if !self.context.showing_search() {
                return None;
            }
            self.context
                .history_entry(id)
                .and_then(|entry| entry.matched.as_ref())
                .and_then(|matched| matched.message_id.clone())
        });
        if self.context.history_open.as_deref() == Some(id)
            && self.context.history_open_anchor == anchor
        {
            return;
        }
        self.context.close_history();
        self.context.history_open = Some(id.to_owned());
        self.context.history_open_anchor = anchor.clone();
        if self.conn != ConnState::Live {
            self.context.history_rows =
                demo_history_messages(id).iter().filter_map(HistoryMessage::to_row).collect();
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let count = self.context.history_entry(id).map_or(0, |h| h.message_count);
        const PAGE: i64 = 200;
        let offset = if anchor.is_some() {
            0
        } else {
            (count - PAGE).max(0)
        };
        self.context.history_window_offset = offset;
        self.context.history_read_seq = self.context.history_read_seq.wrapping_add(1);
        let token = self.context.history_read_seq;
        self.context.history_rows_loading = true;
        let anchor_query = anchor
            .as_deref()
            .map(|anchor| format!("&anchor_message_id={}", url_encode_component(anchor)))
            .unwrap_or_default();
        net.send(NetCommand::HttpGet {
            id: format!("ctxh:{token}:{id}"),
            path: format!(
                "/api/history/conversations/{}?limit={PAGE}&offset={offset}{anchor_query}",
                url_encode_component(id)
            ),
        });
    }

    /// Read the page before the loaded transcript window.
    pub fn load_older_history(&mut self) {
        if self.conn != ConnState::Live
            || self.context.history_older_loading
            || self.context.history_rows_loading
        {
            return;
        }
        let Some(id) = self.context.history_open.clone() else {
            return;
        };
        let offset = self.context.history_window_offset;
        if offset <= 0 {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        const PAGE: i64 = 200;
        let next = (offset - PAGE).max(0);
        let limit = offset - next;
        self.context.history_older_loading = true;
        self.context.history_older_error = None;
        let token = self.context.history_read_seq;
        net.send(NetCommand::HttpGet {
            id: format!("ctxo:{token}:{next}:{id}"),
            path: format!(
                "/api/history/conversations/{}?limit={limit}&offset={next}",
                url_encode_component(&id)
            ),
        });
    }

    pub fn toggle_history_row(&mut self, id: &str) {
        if !self.context.history_expanded.remove(id) {
            self.context.history_expanded.insert(id.to_owned());
        }
    }

    pub(super) fn on_history_page_reply(
        &mut self,
        rest: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
        tx: &mut rune::Tx,
    ) {
        let Some((token, conversation)) = rest.split_once(':') else {
            return;
        };
        let Some(token) = token.parse::<u64>().ok() else {
            return;
        };
        if token != self.context.history_read_seq
            || self.context.history_open.as_deref() != Some(conversation)
        {
            return;
        }
        self.context.history_rows_loading = false;
        if !ok {
            self.context.history_rows_error =
                Some(error.unwrap_or_else(|| "This conversation could not be read.".into()));
            return;
        }
        let page = result
            .and_then(|v| serde_json::from_value::<HistoryConversationPage>(v).ok())
            .unwrap_or_default();
        const PAGE: i64 = 200;
        let count = page.conversation.as_ref().map_or(0, |conversation| conversation.message_count);
        // Without a known count the first read may have opened the oldest window; the
        // newest window is what the reader shows unless a search anchor asked otherwise.
        if self.context.history_open_anchor.is_none()
            && page.offset == Some(0)
            && count > PAGE
            && page.messages.len() as i64 == PAGE
            && (page.messages.len() as i64) < count
        {
            let offset = (count - PAGE).max(0);
            if let Some(net) = self.net.clone() {
                self.context.history_window_offset = offset;
                self.context.history_rows_loading = true;
                let id = self.context.history_open.clone().unwrap_or_default();
                let token = self.context.history_read_seq;
                net.send(NetCommand::HttpGet {
                    id: format!("ctxh:{token}:{id}"),
                    path: format!(
                        "/api/history/conversations/{}?limit={PAGE}&offset={offset}",
                        url_encode_component(&id)
                    ),
                });
                return;
            }
        }
        self.context.history_opened = page.conversation.map(|mut entry| {
            AppState::attach_history_source(&mut entry, history_host_of(conversation));
            Box::new(entry)
        });
        self.context.history_rows =
            page.messages.iter().filter_map(HistoryMessage::to_row).collect();
        if let Some(anchor) = &self.context.history_open_anchor {
            // Steps are folded, so a match in one shows the message before it.
            let end = page.messages.iter().position(|message| message.id == *anchor);
            if let Some(row) = end.and_then(|end| {
                page.messages[..=end]
                    .iter()
                    .rev()
                    .filter_map(HistoryMessage::to_row)
                    .find(|row| row.kind == MessageKind::Text)
            }) {
                let key = format!("{HISTORY_ROW_PREFIX}row-{}", row.id);
                tx.scroll_center_in_instant("history-transcript", key);
            }
        }
        self.context.history_window_offset = page.offset.unwrap_or(0);
        self.context.history_rows_error = None;
        self.context.history_older_error = None;
    }

    fn on_history_older_reply(
        &mut self,
        rest: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some((token, rest)) = rest.split_once(':') else {
            return;
        };
        let Some((offset, conversation)) = rest.split_once(':') else {
            return;
        };
        let (Ok(token), Ok(offset)) = (token.parse::<u64>(), offset.parse::<i64>()) else {
            return;
        };
        if token != self.context.history_read_seq
            || self.context.history_open.as_deref() != Some(conversation)
        {
            return;
        }
        self.context.history_older_loading = false;
        if !ok {
            self.context.history_older_error =
                Some(error.unwrap_or_else(|| "Older messages could not be read.".into()));
            return;
        }
        let page = result
            .and_then(|v| serde_json::from_value::<HistoryConversationPage>(v).ok())
            .unwrap_or_default();
        let older: Vec<ChatRow> = page.messages.iter().filter_map(HistoryMessage::to_row).collect();
        let mut merged = older;
        merged.extend(std::mem::take(&mut self.context.history_rows));
        let mut seen = HashSet::new();
        merged.retain(|row| seen.insert(row.id.clone()));
        self.context.history_rows = merged;
        self.context.history_window_offset = page.offset.unwrap_or(offset);
        self.context.history_older_error = None;
    }

    fn on_history_list_reply(
        &mut self,
        args: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let (legacy, token, index) = match args {
            "" => (true, None, 0),
            _ => {
                let mut parts = args.split(':');
                let (Some(token), Some(index)) = (
                    parts.next().and_then(|v| v.parse::<u64>().ok()),
                    parts.next().and_then(|v| v.parse::<usize>().ok()),
                ) else {
                    return;
                };
                (false, Some(token), index)
            }
        };
        if legacy && self.context.history_sources.is_empty() {
            self.seed_legacy_history_sources();
        }
        if !legacy {
            if token != Some(self.context.history_list_token) {
                return;
            }
            let Some(source) = self.context.history_sources.get(index) else {
                return;
            };
            let current = self.history_source_still_current(source);
            let pending = source.list_pending;
            if !current {
                if let Some(source) = self.context.history_sources.get_mut(index) {
                    source.list_pending = false;
                }
                self.sync_history_status();
                return;
            }
            if !pending {
                return;
            }
        }
        let Some(source) = self.context.history_sources.get(index).cloned() else {
            return;
        };
        let append = if legacy {
            if source.list_pending {
                source.list_appending
            } else {
                !source.entries.is_empty() && self.context.more.contains("history")
            }
        } else {
            source.list_appending
        };
        if !ok {
            let message = error.unwrap_or_else(|| "Could not load conversations".into());
            if let Some(source) = self.context.history_sources.get_mut(index) {
                source.list_pending = false;
                source.list_error = Some(message);
            }
            self.sync_history_status();
            return;
        }
        let value = result.unwrap_or(Value::Null);
        match HistoryList::parse(value) {
            Some(mut rows) => {
                for row in &mut rows {
                    Self::attach_history_source(row, source.source.host.as_deref());
                }
                let full = rows.len() == 40;
                if let Some(source) = self.context.history_sources.get_mut(index) {
                    source.list_pending = false;
                    source.list_error = None;
                    if !append {
                        source.entries.clear();
                    }
                    for row in rows {
                        if let Some(existing) =
                            source.entries.iter_mut().find(|entry| entry.id == row.id)
                        {
                            *existing = row;
                        } else {
                            source.entries.push(row);
                        }
                    }
                    source.has_more = full;
                }
                self.rebuild_history_list();
                self.sync_history_status();
            }
            None => {
                if let Some(source) = self.context.history_sources.get_mut(index) {
                    source.list_pending = false;
                    source.list_error = Some("Invalid response for history".into());
                }
                self.sync_history_status();
            }
        }
    }

    fn finish_history_search_source(&mut self) {
        let any_pending = self.context.history_sources.iter().any(|source| source.search_pending);
        if !any_pending {
            self.context.history_search_inflight = None;
            self.context.history_search_pending = false;
            self.context.history_search_due_at = None;
            self.context.pending_lists.remove("search");
        }
        self.rebuild_history_search();
        self.sync_history_status();
    }

    fn on_history_search_reply(
        &mut self,
        args: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let (legacy, token, index) = match args {
            "" => (true, None, 0),
            _ => {
                let mut parts = args.split(':');
                let (Some(token), Some(index)) = (
                    parts.next().and_then(|v| v.parse::<u64>().ok()),
                    parts.next().and_then(|v| v.parse::<usize>().ok()),
                ) else {
                    return;
                };
                (false, Some(token), index)
            }
        };
        if legacy && self.context.history_sources.is_empty() {
            self.seed_legacy_history_sources();
        }
        if !legacy {
            if token != Some(self.context.history_search_token) {
                return;
            }
            let Some(source) = self.context.history_sources.get(index) else {
                return;
            };
            let current = self.history_source_still_current(source);
            let pending = source.search_pending;
            if !current {
                if let Some(source) = self.context.history_sources.get_mut(index) {
                    source.search_pending = false;
                }
                self.finish_history_search_source();
                return;
            }
            if !pending {
                return;
            }
        }
        let Some(source) = self.context.history_sources.get(index).cloned() else {
            return;
        };
        let current_query = self.context.history_query.text.trim().to_owned();
        let stale = if legacy {
            let expected = self.context.history_search_inflight.clone();
            current_query.is_empty()
                || current_query != self.context.search_query
                || expected.as_deref().is_some_and(|query| query != current_query)
        } else {
            let expected = self.context.history_search_inflight.clone();
            current_query.is_empty()
                || current_query != self.context.search_query
                || expected.as_deref().is_some_and(|query| query != current_query)
        };
        if stale {
            if let Some(source) = self.context.history_sources.get_mut(index) {
                source.search_pending = false;
            }
            if legacy && self.context.history_search_inflight.is_none() {
                // An old reply crossed a query change; drop its rows.
                self.context.search_query.clear();
                self.context.search_hits.clear();
                if let Some(source) = self.context.history_sources.get_mut(index) {
                    source.search_entries.clear();
                }
            }
            self.sync_history_status();
            return;
        }
        if !ok {
            let message = error.unwrap_or_else(|| "Search failed".into());
            if let Some(source) = self.context.history_sources.get_mut(index) {
                source.search_pending = false;
                source.search_error = Some(message);
            }
            self.finish_history_search_source();
            return;
        }
        let value = result.unwrap_or(Value::Null);
        match HistoryList::parse(value) {
            Some(mut rows) => {
                for row in &mut rows {
                    Self::attach_history_source(row, source.source.host.as_deref());
                }
                if let Some(source) = self.context.history_sources.get_mut(index) {
                    source.search_pending = false;
                    source.search_error = None;
                    source.search_entries = rows;
                }
                self.finish_history_search_source();
            }
            None => {
                if let Some(source) = self.context.history_sources.get_mut(index) {
                    source.search_pending = false;
                    source.search_error = Some("Invalid response for search".into());
                }
                self.finish_history_search_source();
            }
        }
    }

    /// Route a `NetEvent::RpcReply` whose id belongs to this module.
    pub fn on_context_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if let Some(rest) = id.strip_prefix("ctxo:") {
            self.on_history_older_reply(rest, ok, result, error);
            return;
        }
        let mut op_name = id.rsplit(':').next().unwrap_or_default();
        if let Some((kind, rest)) = id.split_once(':')
            && let Some((seq, after)) = rest.split_once(':')
        {
            let op = after.split(':').next().unwrap_or(after);
            op_name = op;
            let current = match kind {
                "ctx"
                    if !matches!(
                        op,
                        "mutate"
                            | "todo_save"
                            | "scratchpad_save"
                            | "record_delete"
                            | "capture"
                            | "link_save"
                    ) =>
                {
                    Some(self.context.seq)
                }
                "ctxs" => Some(self.context.session_seq),
                _ => None,
            };
            if current.is_some_and(|n| seq.parse::<u64>().ok() != Some(n)) {
                return;
            }
            if kind == "ctx" && matches!(op, "todo_save" | "scratchpad_save") {
                let record_id = after.split_once(':').map_or("", |(_, id)| id);
                self.on_record_saved(op, record_id, ok, result, error);
                return;
            }
            if let Some(project_id) = after.strip_prefix("capture:") {
                self.on_terminal_captured(
                    project_id,
                    if ok {
                        Ok(result.unwrap_or_default())
                    } else {
                        Err(error)
                    },
                );
                return;
            }
            if let Some(record) = after.strip_prefix("record_delete:")
                && ok
            {
                self.on_record_deleted(record);
                self.context_bump();
                self.ensure_context_loaded();
                self.ensure_session_context_loaded();
                return;
            }
            if kind == "ctx" && op == "link_save" {
                self.on_link_saved(id, ok, error);
                return;
            }
            if kind == "ctx"
                && op == "scratchpad_get"
                && after.split_once(':').and_then(|(_, n)| n.parse().ok())
                    != Some(self.context.scratch_load)
            {
                return;
            }
            if kind == "ctx" && op == "history" {
                let args = after
                    .strip_prefix("history")
                    .and_then(|rest| rest.strip_prefix(':'))
                    .unwrap_or("");
                self.on_history_list_reply(args, ok, result, error);
                return;
            }
            if kind == "ctx" && op == "search" {
                let args = after
                    .strip_prefix("search")
                    .and_then(|rest| rest.strip_prefix(':'))
                    .unwrap_or("");
                self.on_history_search_reply(args, ok, result, error);
                return;
            }
        }
        let op = op_name;
        let mut append = false;
        if id.starts_with("ctx:") {
            self.context.pending_lists.remove(op);
            append = self.context.more.contains(op);
        }
        if id.starts_with("ctxs:") {
            self.context.session_loading = false;
        }
        if !ok {
            let message = error.unwrap_or_else(|| "Context request failed".into());
            if id.starts_with("ctxs:") {
                self.context.session_error = Some(message);
            } else {
                self.context.error = Some(message);
            }
            return;
        }
        let value = result.unwrap_or(Value::Null);

        if let Some(rest) = id.strip_prefix("ctx:") {
            let Some((_, op)) = rest.split_once(':') else {
                return;
            };
            let op = op.split(':').next().unwrap_or(op);
            if op == "mutate" {
                // A change of our own, such as to the status, is the open
                // editor's next version, not someone else's.
                if let Ok(todo) = serde_json::from_value::<Todo>(value) {
                    self.on_todo(&todo);
                }
                self.context_bump();
                if self.conn == ConnState::Live {
                    self.ensure_context_loaded();
                    self.ensure_session_context_loaded();
                }
                return;
            }
            match op {
                "todo_list" | "scratchpad_list" => {
                    let ctx = &mut self.context;
                    let more = match op {
                        "todo_list" => serde_json::from_value::<Page<Todo>>(value).map(|page| {
                            if !append {
                                ctx.todos.clear();
                            }
                            ctx.todos.extend(page.items);
                            (ctx.todos.len() as i64) < page.total
                        }),
                        _ => serde_json::from_value::<Page<Scratchpad>>(value).map(|page| {
                            if !append {
                                ctx.scratchpads.clear();
                            }
                            ctx.scratchpads.extend(page.items);
                            (ctx.scratchpads.len() as i64) < page.total
                        }),
                    };
                    match more {
                        Ok(true) => {
                            ctx.more.insert(op.into());
                        }
                        Ok(false) => {
                            ctx.more.remove(op);
                        }
                        Err(_) => ctx.error = Some(format!("Invalid response for {op}")),
                    }
                    if op == "scratchpad_list" {
                        self.refresh_open_scratchpad();
                    } else {
                        self.refresh_open_todo();
                        self.load_remaining_todos();
                    }
                }
                "worktrees" => {
                    if let Ok(list) = serde_json::from_value::<WorktreeList>(value) {
                        self.context.worktrees = list.worktrees;
                    }
                }
                "todo_get" => {
                    if let Ok(todo) = serde_json::from_value::<Todo>(value) {
                        self.on_todo(&todo);
                    }
                }
                "scratchpad_get" => {
                    if let Ok(page) = serde_json::from_value::<Scratchpad>(value) {
                        self.on_scratchpad_page(page);
                    }
                }
                _ => {}
            }
            return;
        }

        if id.starts_with("ctxs:") {
            if let Ok(ctx) = serde_json::from_value::<SessionContext>(value) {
                if self.context_session_id().as_ref() != Some(&ctx.session_id) {
                    self.context.session_error =
                        Some("Received context for another session".into());
                    return;
                }
                if let Some(key) = self.context.session_key.clone()
                    && let Some(epoch) = self.session_cache_epoch(&key.0).map(str::to_owned)
                    && key.2 == self.context_revision_for(&key.0)
                    && serde_json::to_vec(&ctx).is_ok_and(|bytes| bytes.len() <= 256 * 1024)
                {
                    if self.context.recent_sessions.len() >= 8 {
                        self.context.recent_sessions.remove(0);
                    }
                    self.context.recent_sessions.push(RecentSession {
                        key,
                        epoch,
                        context: ctx.clone(),
                    });
                }
                self.context.show_session(ctx);
            } else {
                self.context.session_error = Some("Invalid session context".into());
            }
            return;
        }

        if id.starts_with("ctxw:") {
            self.context_bump();
            self.ensure_context_loaded();
            self.ensure_session_context_loaded();
        }
    }
}

/// "8 Dec 11:20" from an ISO-8601 timestamp, without a date library.
pub fn short_time(iso: &str) -> String {
    if iso.trim().is_empty() {
        return String::new();
    }
    let local = super::routines::parse_iso(iso)
        .map(|t| super::routines::format_iso(t + super::routines::local_offset_at(t)));
    let iso = local.as_deref().unwrap_or(iso);
    let Some((date, time)) = iso.split_once('T') else {
        return iso.to_owned();
    };
    let mut parts = date.split('-');
    let (Some(_year), Some(month), Some(day)) = (parts.next(), parts.next(), parts.next()) else {
        return iso.to_owned();
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month_index = month.parse::<usize>().unwrap_or(1).saturating_sub(1).min(11);
    let hhmm = time.get(0..5).unwrap_or(time);
    format!("{day} {} {hhmm}", MONTHS[month_index])
}

fn demo_todos(project_id: &str) -> Vec<Todo> {
    vec![
        demo_todo(
            project_id,
            "todo_ctx_sidebar",
            "Build the collapsible Session Context sidebar",
            "Worktrees, todos, scratchpads and links in one right-hand drawer.",
            TodoStatus::InProgress,
            TodoPriority::High,
            &["user", "sess_rune_spike"],
            Vec::new(),
            Some(TodoLease {
                holder_actor: "sess_rune_spike".into(),
                holder_session_id: Some("sess_rune_spike".into()),
                expires_at: 1_765_190_400_000,
            }),
            false,
            "2026-12-08T11:20:00Z",
        ),
        demo_todo(
            project_id,
            "todo_runes",
            "Port todos, scratchpads and history to Rune pages",
            "Master-detail layouts with filters, search and inline actions.",
            TodoStatus::Open,
            TodoPriority::High,
            &["user"],
            vec![TodoBlocker {
                id: "todo_ctx_sidebar".into(),
                title: "Build the collapsible Session Context sidebar".into(),
                status: TodoStatus::InProgress,
            }],
            None,
            true,
            "2026-12-08T10:55:00Z",
        ),
        demo_todo(
            project_id,
            "todo_markdown",
            "Scratchpad markdown preview and edit toggle",
            "Use rune_kit::Markdown for preview; TextArea for editing.",
            TodoStatus::Open,
            TodoPriority::Medium,
            &["sess_rune_spike"],
            Vec::new(),
            None,
            false,
            "2026-12-08T10:12:00Z",
        ),
        demo_todo(
            project_id,
            "todo_worktree_form",
            "Wire the create-worktree form to the API",
            "POST /api/projects/{id}/worktrees; stay local in Demo.",
            TodoStatus::Backlog,
            TodoPriority::High,
            &[],
            Vec::new(),
            None,
            false,
            "2026-12-07T18:40:00Z",
        ),
        demo_todo(
            project_id,
            "todo_history_resume",
            "History resume action, demo-safe",
            "Never auto-resume in Demo or tests.",
            TodoStatus::Open,
            TodoPriority::Medium,
            &["sess_rune_spike"],
            Vec::new(),
            None,
            false,
            "2026-12-07T17:05:00Z",
        ),
        demo_todo(
            project_id,
            "todo_host_badge",
            "Host badges on paired worktrees",
            "Muted host name beside remote rows.",
            TodoStatus::Open,
            TodoPriority::Low,
            &["user"],
            vec![TodoBlocker {
                id: "todo_worktree_form".into(),
                title: "Wire the create-worktree form to the API".into(),
                status: TodoStatus::Backlog,
            }],
            None,
            true,
            "2026-12-07T15:30:00Z",
        ),
        demo_todo(
            project_id,
            "todo_old_scaffold",
            "Retire the placeholder context pane",
            "Replaced by the Rune Session Context sidebar.",
            TodoStatus::Completed,
            TodoPriority::Low,
            &["user"],
            Vec::new(),
            None,
            false,
            "2026-12-06T09:10:00Z",
        ),
    ]
}

fn demo_todo(
    project_id: &str,
    id: &str,
    title: &str,
    notes: &str,
    status: TodoStatus,
    priority: TodoPriority,
    assignments: &[&str],
    blockers: Vec<TodoBlocker>,
    lease: Option<TodoLease>,
    blocked: bool,
    updated_at: &str,
) -> Todo {
    Todo {
        id: id.into(),
        project_id: project_id.into(),
        title: title.into(),
        notes: Some(notes.into()),
        status,
        priority,
        revision: 3,
        created_at: "2026-12-06T08:00:00Z".into(),
        updated_at: updated_at.into(),
        completed_at: (status == TodoStatus::Completed).then(|| "2026-12-06T12:00:00Z".into()),
        created_by_actor: Some("user".into()),
        assignments: assignments.iter().map(|a| (*a).to_owned()).collect(),
        blockers,
        lease,
        blocked,
    }
}

fn demo_scratchpads(project_id: &str) -> Vec<Scratchpad> {
    vec![
        demo_scratchpad(
            project_id,
            "pad_design",
            "Session context design notes",
            r#"# Session context

The drawer mirrors the Vue panel:

- **Worktrees** jump straight to the diff viewer.
- **Todos** carry a status dot and a quick completion toggle.
- **Scratchpads** open the markdown page.
- **Links** show a provider tag and open in the browser.

> Reads are cached by `context_revision`, so opening the drawer is cheap.

```rust
let key = (project_id, revision);
if state.loaded_key.as_ref() == Some(&key) { return; }
```
"#,
            ScratchpadStatus::Active,
            "2026-12-08T11:42:00Z",
        ),
        demo_scratchpad(
            project_id,
            "pad_checklist",
            "Wave 1 migration checklist",
            r#"## Wave 1

1. Context state and demo fixtures
2. Session Context sidebar
3. Todos page
4. Scratchpads page
5. Worktrees page
6. History page

- [x] Context state
- [x] Sidebar
- [ ] Screenshots at 1280x800 and 390x844
"#,
            ScratchpadStatus::Active,
            "2026-12-08T10:30:00Z",
        ),
        demo_scratchpad(
            project_id,
            "pad_merge",
            "Merge plan",
            "Keep `state/mod.rs` changes to module registration, the field, and three hooks \
             so other waves merge cleanly.",
            ScratchpadStatus::Active,
            "2026-12-07T16:20:00Z",
        ),
        demo_scratchpad(
            project_id,
            "pad_old",
            "Old spike notes",
            "Superseded by the Wave 1 notes.",
            ScratchpadStatus::Archived,
            "2026-12-05T09:00:00Z",
        ),
    ]
}

fn demo_scratchpad(
    project_id: &str,
    id: &str,
    title: &str,
    body: &str,
    status: ScratchpadStatus,
    updated_at: &str,
) -> Scratchpad {
    Scratchpad {
        id: id.into(),
        project_id: project_id.into(),
        title: title.into(),
        body: Some(body.into()),
        status,
        revision: 2,
        created_at: "2026-12-05T08:00:00Z".into(),
        updated_at: updated_at.into(),
        created_by_actor: Some("user".into()),
        total_lines: Some(body.lines().count() as i64),
        offset: None,
        truncated: None,
    }
}

fn demo_references(project_id: &str) -> Vec<Reference> {
    vec![
        demo_reference(
            project_id,
            "ref_pr",
            "https://github.com/anomalyco/patterm/pull/324",
            "github",
            "pull_request",
            Some("#324"),
            Some("feat(ui): context sidebar and project pages"),
        ),
        demo_reference(
            project_id,
            "ref_linear",
            "https://linear.app/anomalyco/issue/RUN-42",
            "linear",
            "issue",
            Some("RUN-42"),
            Some("Session context sidebar"),
        ),
        demo_reference(
            project_id,
            "ref_preview",
            "http://127.0.0.1:18845",
            "generic",
            "preview",
            None,
            Some("Wave 1 preview"),
        ),
        demo_reference(
            project_id,
            "ref_rune",
            "https://rune.dev/docs",
            "generic",
            "generic",
            None,
            Some("Rune guide"),
        ),
        demo_reference(
            project_id,
            "ref_issue",
            "https://github.com/anomalyco/patterm/issues/318",
            "github",
            "issue",
            Some("#318"),
            Some("Mobile context sheet"),
        ),
    ]
}

fn demo_reference(
    project_id: &str,
    id: &str,
    url: &str,
    provider: &str,
    resource_type: &str,
    identifier: Option<&str>,
    title: Option<&str>,
) -> Reference {
    Reference {
        id: id.into(),
        project_id: project_id.into(),
        url: url.into(),
        provider: provider.into(),
        resource_type: resource_type.into(),
        external_id: None,
        identifier: identifier.map(str::to_owned),
        title: title.map(str::to_owned),
        revision: 1,
        created_at: "2026-12-07T12:00:00Z".into(),
        updated_at: "2026-12-07T12:00:00Z".into(),
    }
}

fn demo_worktrees(project_id: &str) -> Vec<Worktree> {
    let mut list = vec![
        Worktree {
            id: "wt_ctx".into(),
            repo_path: "~/Dev/patterm-desktop".into(),
            worktree_path: ".worktrees/rune-w1-context-pages".into(),
            branch: Some("patterm/rune-w1-context-pages".into()),
            host: None,
        },
        Worktree {
            id: "wt_spike".into(),
            repo_path: "~/Dev/patterm-desktop".into(),
            worktree_path: ".worktrees/rune-ui-spike".into(),
            branch: Some("patterm/rune-ui-spike".into()),
            host: None,
        },
        Worktree {
            id: "wt_main".into(),
            repo_path: "~/Dev/patterm-desktop".into(),
            worktree_path: "~/Dev/patterm-desktop".into(),
            branch: Some("main".into()),
            host: None,
        },
        Worktree {
            id: "wt_mac".into(),
            repo_path: "/Users/harry/Dev/patterm-desktop".into(),
            worktree_path: "/Users/harry/Dev/patterm-desktop/.worktrees/share-safe-area".into(),
            branch: Some("patterm/share-safe-area".into()),
            host: Some("mac-studio".into()),
        },
    ];
    if project_id == "proj_rune" {
        for wt in &mut list {
            wt.repo_path = wt.repo_path.replace("patterm-desktop", "rune");
            wt.worktree_path = wt.worktree_path.replace("patterm-desktop", "rune");
        }
    }
    list
}

fn demo_session_worktrees() -> Vec<SessionWorktree> {
    vec![
        SessionWorktree {
            id: "wt_ctx".into(),
            branch: Some("patterm/rune-w1-context-pages".into()),
            worktree_path: ".worktrees/rune-w1-context-pages".into(),
            repo_path: "~/Dev/patterm-desktop".into(),
            linked_at: None,
            own: true,
        },
        SessionWorktree {
            id: "wt_spike".into(),
            branch: Some("patterm/rune-ui-spike".into()),
            worktree_path: ".worktrees/rune-ui-spike".into(),
            repo_path: "~/Dev/patterm-desktop".into(),
            linked_at: Some("2026-12-08T09:00:00Z".into()),
            own: false,
        },
    ]
}

fn demo_history() -> Vec<HistoryEntry> {
    vec![
        demo_history_entry(
            "conv_ctx",
            "codex",
            "Rune context pages implementation",
            "~/Dev/patterm-desktop/.worktrees/rune-w1-context-pages",
            48,
            "2026-12-08T11:48:00Z",
            "running",
        ),
        demo_history_entry(
            "conv_protocol",
            "claude",
            "Protocol serde parity sweep",
            "~/Dev/patterm-desktop",
            31,
            "2026-12-08T10:15:00Z",
            "exited",
        ),
        demo_history_entry(
            "conv_safe_area",
            "opencode",
            "Android safe-area audit",
            "~/Dev/patterm-desktop",
            22,
            "2026-12-07T19:32:00Z",
            "exited",
        ),
        demo_history_entry(
            "conv_spike",
            "agy",
            "Rune Phase 0 feasibility spike",
            "~/Dev/patterm-desktop/.worktrees/rune-ui-spike",
            74,
            "2026-12-07T16:02:00Z",
            "exited",
        ),
        demo_history_entry(
            "conv_bots",
            "codex",
            "Grouped bot chat retry delivery",
            "~/Dev/patterm-desktop",
            56,
            "2026-12-06T14:26:00Z",
            "exited",
        ),
        demo_history_entry(
            "conv_timers",
            "claude",
            "Antigravity timer suffix filter",
            "~/Dev/patterm-desktop",
            18,
            "2026-12-06T09:41:00Z",
            "exited",
        ),
    ]
}

fn demo_history_messages(id: &str) -> Vec<HistoryMessage> {
    let title = demo_history()
        .into_iter()
        .find(|h| h.id == id)
        .map(|h| h.display_title())
        .unwrap_or_else(|| "this change".into());
    let msg =
        |n: usize, role: &str, kind: &str, text: &str, tool: Option<(&str, &str)>| HistoryMessage {
            id: format!("{id}_m{n}"),
            role: role.into(),
            kind: kind.into(),
            text: text.into(),
            tool_name: tool.map(|(name, _)| name.to_owned()),
            tool_status: tool.map(|_| "completed".to_owned()),
            tool_input_summary: tool.map(|(_, target)| target.to_owned()),
            tool_output_summary: None,
            provider_created_at: Some("2026-12-08T11:20:00Z".into()),
            created_at: None,
        };
    vec![
        msg(
            0,
            "user",
            "text",
            &format!("Pick up {title}. Match the Vue pages first."),
            None,
        ),
        msg(1, "assistant", "reasoning", "Reading the Vue components.", None),
        msg(
            2,
            "assistant",
            "tool",
            "",
            Some(("read", "resources/js/Pages/TodosPage.vue")),
        ),
        msg(3, "assistant", "tool", "", Some(("grep", "max-w-[960px]"))),
        msg(
            4,
            "assistant",
            "text",
            "The Todos page is a centred **960px** column with status groups. I'll mirror that, \
             then move the todo editor into a dialog.",
            None,
        ),
        msg(5, "user", "text", "Sounds right. Keep the rows at 36px.", None),
        msg(
            6,
            "assistant",
            "text",
            "Done. Rows are `h-9` with the status icon, title, assignee and priority.",
            None,
        ),
    ]
}

fn demo_history_entry(
    id: &str,
    provider: &str,
    title: &str,
    cwd: &str,
    messages: i64,
    updated: &str,
    status: &str,
) -> HistoryEntry {
    HistoryEntry {
        id: id.into(),
        provider: provider.into(),
        provider_conversation_id: Some(format!("native_{id}")),
        title: Some(title.into()),
        native_title: None,
        cwd: Some(cwd.into()),
        started_at: Some("2026-12-06T08:00:00Z".into()),
        updated_at: Some(updated.into()),
        imported_at: None,
        session_closed_at: None,
        message_count: messages,
        status: status.into(),
        session_id: Some("sess_rune_spike".into()),
        project_id: None,
        process_id: None,
        matched: None,
        root: None,
        thread_role: None,
        host: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_fixtures_cover_every_panel() {
        let ctx = ContextState::demo("proj_patterm", "sess_rune_spike");
        assert!(ctx.todos.len() >= 5);
        assert!(ctx.scratchpads.iter().any(|p| p.status == ScratchpadStatus::Archived));
        assert!(ctx.worktrees.iter().any(|w| w.host.is_some()));
        assert!(ctx.session_worktrees.iter().any(|w| w.own));
        assert!(!ctx.session_references.is_empty());
        assert_eq!(ctx.references.len(), ctx.session_references.len());
        assert!(ctx.history.len() >= 4);
        assert!(!ctx.session_todos.is_empty());
    }

    #[test]
    fn todo_filters_and_search_are_local() {
        let mut ctx = ContextState::demo("proj_patterm", "sess_rune_spike");
        ctx.todo_filter = TodoFilter::Done;
        assert!(ctx.visible_todos().iter().all(|t| t.status == TodoStatus::Completed));
        ctx.todo_filter = TodoFilter::Open;
        ctx.todo_query.replace_text("markdown");
        assert_eq!(ctx.visible_todos().len(), 1);
    }

    #[test]
    fn todo_groups_follow_working_order_and_fold() {
        let mut ctx = ContextState::demo("proj_patterm", "sess_rune_spike");
        let order: Vec<TodoStatus> = ctx.todo_groups().iter().map(|g| g.status).collect();
        let rank = |s: &TodoStatus| match s {
            TodoStatus::InProgress => 0,
            TodoStatus::Open => 1,
            TodoStatus::Backlog => 2,
            TodoStatus::Completed => 3,
        };
        assert!(order.windows(2).all(|w| rank(&w[0]) < rank(&w[1])), "{order:?}");
        assert!(!ctx.todo_group_open(TodoStatus::Completed), "Completed starts folded");
        ctx.toggle_todo_group(TodoStatus::Completed);
        assert!(ctx.todo_group_open(TodoStatus::Completed));
        for group in ctx.todo_groups() {
            let first_blocked = group.items.iter().position(|t| t.blocked);
            if let Some(i) = first_blocked {
                assert!(group.items[i..].iter().all(|t| t.blocked), "waiting todos come last");
            }
        }
    }

    #[test]
    fn correctness_refresh_replies_are_independent_and_stale_failures_are_ignored() {
        let mut app = AppState::live();
        app.selected_session_id = Some("s".into());
        app.context.seq = 42;
        app.context.session_seq = 17;
        app.context.history_loading = true;
        app.context.session_loading = true;
        app.on_context_reply("ctx:41:history", false, None, Some("stale".into()));
        app.on_context_reply("ctxs:16:session", false, None, Some("stale".into()));
        assert!(app.context.error.is_none() && app.context.session_error.is_none());
        assert!(app.context.session_loading && app.context.history_loading);
        app.on_context_reply("ctxs:17:session", false, None, Some("offline".into()));
        assert!(app.context.history_loading && !app.context.session_loading);
        let rows: Vec<_> = (0..40).map(|i| json!({"id":i.to_string()})).collect();
        app.on_context_reply("ctx:42:history", true, Some(json!({"conversations":rows})), None);
        assert!(!app.context.history_loading && app.context.more.contains("history"));
        app.on_context_reply(
            "ctx:42:history",
            true,
            Some(json!({"conversations":[{"id":"40"}]})),
            None,
        );
        assert_eq!(app.context.history.len(), 41);
        assert!(!app.context.more.contains("history"));
        app.context_on_project_changed();
        app.on_context_reply(
            "ctx:42:history",
            true,
            Some(json!({"conversations":[{"id":"stale"}]})),
            None,
        );
        assert!(app.context.history.is_empty());
    }

    #[test]
    fn correctness_body_matches_survive_title_filter_only_for_the_same_query() {
        let mut app = AppState::live();
        app.context.history_query = TextEdit::new("body");
        app.context.search_query = "body".into();
        app.on_context_reply(
            "ctx:0:search",
            true,
            Some(json!({"conversations":[{"id":"hit","title":"Elsewhere"}]})),
            None,
        );
        assert_eq!(app.context.visible_history()[0].id, "hit");
        assert_eq!(app.context.history_entry("hit").unwrap().display_title(), "Elsewhere");
        app.context.history_query = TextEdit::new("new query");
        assert!(app.context.visible_history().is_empty());
    }

    #[test]
    fn history_groups_under_day_headings() {
        let ctx = ContextState::demo("proj_patterm", "sess_rune_spike");
        let today = days_from_civil(2026, 12, 8);
        let groups = ctx.history_groups(today);
        let labels: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["Today", "Yesterday", "Sunday"]);
        assert_eq!(groups[0].items.len(), 2);
        assert_eq!(day_label("2026-11-20T10:00:00Z", today), "November");
        assert_eq!(day_label("2026-12-01T10:00:00Z", today), "Last week");
        assert_eq!(day_label("2025-03-01T10:00:00Z", today), "March 2025");
        let local = jiff::tz::TimeZone::system()
            .to_datetime("2026-12-08T11:48:00Z".parse::<jiff::Timestamp>().unwrap());
        assert_eq!(ctx.history[0].corner_time(today), local.strftime("%H:%M").to_string());
        assert_eq!(ctx.history[2].corner_time(today), "Mon");
        assert_eq!(ctx.history[0].corner_time(today + 30), "8 Dec");
    }

    #[test]
    fn short_time_formats_iso_timestamps() {
        let iso = "2026-12-08T11:48:00Z";
        let local =
            jiff::tz::TimeZone::system().to_datetime(iso.parse::<jiff::Timestamp>().unwrap());
        assert_eq!(short_time(iso), local.strftime("%d %b %H:%M").to_string());
        assert_eq!(short_time(""), "");
    }

    #[test]
    fn demo_crud_stays_offline_and_survives_ensure() {
        let mut app = AppState::demo();
        let todos_before = app.context.todos.len();

        app.context.todo_draft.replace_text("Offline todo");
        app.create_todo(false);
        assert_eq!(app.context.todos.len(), todos_before + 1);
        let id = app.context.todos[0].id.clone();
        app.set_todo_priority(&id, TodoPriority::High);
        assert_eq!(app.context.todos[0].priority, TodoPriority::High);
        app.toggle_todo_status(&id);
        assert_eq!(app.context.todos[0].status, TodoStatus::Completed);

        app.context.scratchpad_draft.replace_text("Offline pad");
        app.create_scratchpad(false);
        assert!(app.context.scratchpads.iter().any(|p| p.title == "Offline pad"));

        app.open_worktree_form(WorktreeForm::Create);
        app.context.worktree_draft.replace_text("offline-test");
        app.context.worktree_path_draft.replace_text("/srv/elsewhere");
        app.submit_worktree_form();
        assert!(
            app.context
                .worktrees
                .iter()
                .any(|w| w.branch.as_deref() == Some("patterm/offline-test")
                    && w.worktree_path == "/srv/elsewhere")
        );

        app.context.link_draft.replace_text("https://example.com/docs");
        app.attach_link();
        assert!(
            app.context
                .session_references
                .iter()
                .any(|r| r.url == "https://example.com/docs")
        );

        app.open_worktree_form(WorktreeForm::Link);
        app.context.worktree_path_draft.replace_text("/srv/repo/.worktrees/linked");
        app.submit_worktree_form();
        assert!(app.context.worktree_form.is_none());
        assert!(
            app.context
                .worktrees
                .iter()
                .any(|w| w.worktree_path == "/srv/repo/.worktrees/linked")
        );

        app.open_history("conv_ctx");
        assert!(!app.context.history_rows.is_empty(), "demo transcript");
        assert!(
            app.context.history_rows.iter().all(|r| r.kind != MessageKind::Reasoning),
            "reasoning stays hidden"
        );

        assert!(
            app.context
                .history_entry("conv_ctx")
                .is_some_and(|entry| app.history_entry_resumable(entry)),
            "demo rows carry a native resume ID"
        );

        // A lazy re-open must keep the local edits rather than reload fixtures.
        app.ensure_context_loaded();
        assert_eq!(app.context.todos.len(), todos_before + 1);
    }

    /// A live app with the project's pages open.
    fn live_records() -> AppState {
        let mut app = AppState::live();
        app.selected_project_id = Some("proj_a".into());
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app
    }

    fn reply(app: &mut AppState, op: &str, value: Value) {
        let id = format!("ctx:{}:{op}", app.context.seq);
        app.on_context_reply(&id, true, Some(value), None);
    }

    fn todo_json(id: &str, revision: i64, notes: &str) -> Value {
        json!({
            "id": id, "project_id": "proj_a", "title": id, "notes": notes,
            "status": "open", "priority": "medium", "revision": revision,
            "created_at": "", "updated_at": "", "completed_at": null,
            "assignments": [], "blockers": [], "lease": null, "blocked": false,
        })
    }

    #[test]
    fn a_link_edit_saves_the_version_it_opened_and_keeps_its_text_when_refused() {
        let mut app = live_records();
        let link = |revision: i64| -> Reference {
            serde_json::from_value(json!({
                "id": "ref_1", "project_id": "proj_a", "url": "https://example.com/1",
                "provider": "generic", "resource_type": "generic", "external_id": null,
                "identifier": null, "title": "One", "revision": revision,
                "created_at": "", "updated_at": "",
            }))
            .unwrap()
        };
        app.context.session_references = vec![link(3)];
        app.open_link_edit("ref_1");
        app.context.session_references = vec![link(4)];
        let edit = app.context.link_edit.as_mut().unwrap();
        assert_eq!((edit.revision, edit.title.text.as_str()), (3, "One"));
        edit.title.replace_text("Mine");
        app.save_link_edit();
        let request = app.context.link_edit.as_ref().unwrap().saving.clone().unwrap();

        // The lists may be read again before the answer, which still belongs to this edit.
        app.context.seq += 1;
        app.on_context_reply(&request, false, None, Some("It changed".into()));
        let edit = app.context.link_edit.as_ref().unwrap();
        assert_eq!(
            (edit.error.as_deref(), edit.title.text.as_str()),
            (Some("It changed"), "Mine")
        );
        assert!(edit.saving.is_none());

        app.save_link_edit();
        app.on_context_reply(&request, true, Some(Value::Null), None);
        assert!(app.context.link_edit.is_some(), "an earlier save's answer");
        let request = app.context.link_edit.as_ref().unwrap().saving.clone().unwrap();
        app.on_context_reply(&request, true, Some(Value::Null), None);
        assert!(app.context.link_edit.is_none());
    }

    /// Lists todos as the server does, without their notes.
    fn list_todos(app: &mut AppState, todos: &[(&str, i64)]) {
        let mut rows: Vec<Value> =
            todos.iter().map(|(id, revision)| todo_json(id, *revision, "")).collect();
        for row in &mut rows {
            row.as_object_mut().unwrap().remove("notes");
        }
        reply(app, "todo_list", json!({ "items": rows, "total": rows.len() }));
    }

    fn open_todo(app: &mut AppState, id: &str, revision: i64, notes: &str) {
        app.select_todo(id);
        reply(app, "todo_get", todo_json(id, revision, notes));
    }

    fn pad_json(revision: i64, page: Value) -> Value {
        let mut pad = json!({
            "id": "pad", "project_id": "proj_a", "title": "Pad", "status": "active",
            "revision": revision, "created_at": "", "updated_at": "",
        });
        pad.as_object_mut().unwrap().extend(page.as_object().unwrap().clone());
        pad
    }

    fn list_pad(app: &mut AppState, revision: i64) {
        let row = pad_json(revision, json!({}));
        reply(app, "scratchpad_list", json!({ "items": [row], "total": 1 }));
    }

    fn pad_page(app: &mut AppState, revision: i64, offset: i64, body: &str, truncated: bool) {
        let op = format!("scratchpad_get:{}", app.context.scratch_load);
        let page = json!({ "body": body, "offset": offset, "truncated": truncated });
        reply(app, &op, pad_json(revision, page));
    }

    #[test]
    fn a_todo_save_names_the_version_that_was_opened() {
        let mut app = live_records();
        list_todos(&mut app, &[("a", 3), ("b", 1)]);
        app.select_todo("a");
        app.save_todo_edits();
        assert!(app.context.todo_edit.opened().is_none(), "its notes haven't loaded");
        reply(&mut app, "todo_get", todo_json("a", 3, "Original"));
        assert_eq!(app.context.todo_edit.body.text, "Original");
        app.context.todo_edit.body.replace_text("Mine");

        // An agent changes it, and the list behind the dialog is read again.
        list_todos(&mut app, &[("a", 4), ("b", 1)]);
        assert!(
            app.context.todo_edit.error.is_none(),
            "a list row can't show what changed"
        );
        reply(&mut app, "todo_get", todo_json("a", 4, "Agent's"));
        assert_eq!(app.context.todo_edit.body.text, "Mine");
        assert!(
            app.context.todo_edit.error.is_some(),
            "the conflict shows before saving"
        );

        // The text outlives a visit to another todo, with its version.
        open_todo(&mut app, "b", 1, "");
        assert_eq!(app.context.todo_edit.body.text, "");
        app.close_todo();
        open_todo(&mut app, "a", 4, "Agent's");
        assert_eq!(app.context.todo_edit.body.text, "Mine");
        assert_eq!(app.context.todo_edit.begin_save().unwrap().revision, 3);

        // The server refuses it, by when the lists may have a new sequence.
        app.on_context_reply(
            "ctx:0:todo_save:a",
            false,
            None,
            Some("Revision conflict: latest revision is 4".into()),
        );
        assert_eq!(app.context.todo_edit.body.text, "Mine");
        assert!(app.context.todo_edit.error.is_some() && !app.context.todo_edit.saving());
        assert!(app.context.notice.is_none());

        app.discard_todo_edits();
        reply(&mut app, "todo_get", todo_json("a", 4, "Agent's"));
        assert_eq!(app.context.todo_edit.body.text, "Agent's");
        assert!(app.context.todo_edit.error.is_none() && !app.context.todo_edit.dirty());
    }

    #[test]
    fn a_bots_session_context_is_its_own() {
        use crate::state::Tab;
        let session = |id: &str, worktree: &str| {
            json!({
                "session_id": id,
                "worktrees": { "total": 1, "items": [{
                    "id": worktree, "branch": null, "worktree_path": "/w", "repo_path": "/w",
                    "linked_at": null, "own": true,
                }] },
                "todos": { "items": [], "total": 0 },
                "scratchpads": { "items": [], "total": 0 },
                "references": { "items": [], "total": 0 },
            })
        };
        let read = |app: &mut AppState, value: Value| {
            let id = format!("ctxs:{}:session", app.context.session_seq);
            app.on_context_reply(&id, true, Some(value), None);
        };
        let shown = |app: &AppState| {
            app.context.session_worktrees.iter().map(|w| w.id.clone()).collect::<Vec<_>>()
        };
        let mut app = live_records();
        app.selected_session_id = Some("agent".into());
        app.ensure_session_context_loaded();
        read(&mut app, session("agent", "wt_agent"));
        assert_eq!(shown(&app), ["wt_agent"]);

        let mut bots = crate::state::BotsState::demo();
        let bot = bots.bots.iter().find(|bot| bot.session_id.is_some()).unwrap().clone();
        bots.selected_bot_id = Some(bot.id.clone());
        app.bots = bots;
        app.tab = Tab::Bots;
        app.open_bot_context(true);
        let (project, held, _) = app.context.session_key.clone().unwrap();
        assert_eq!(
            (Some(project), Some(held)),
            (bot.project_id.clone(), bot.session_id.clone())
        );
        assert!(shown(&app).is_empty(), "the agent's context was still showing");
        read(&mut app, session(bot.session_id.as_deref().unwrap(), "wt_bot"));
        assert_eq!(shown(&app), ["wt_bot"]);
        // On a phone only the sheet is open, and it follows the bot to a new session too.
        app.context.sidebar_open = false;
        assert!(!app.follow_session_context());
        app.bots.bots.iter_mut().find(|b| b.id == bot.id).unwrap().session_id = Some("next".into());
        assert!(app.follow_session_context() && shown(&app).is_empty());
        read(&mut app, session("next", "wt_bot"));
        app.context.mobile_sheet_open = false;

        // A record opened from there is read from the bot's project until its page is left,
        // and neither project's lists show under the other.
        app.tab = Tab::ProjectPages;
        app.ensure_context_loaded();
        list_pad(&mut app, 1);
        app.tab = Tab::Bots;
        app.select_todo("todo");
        assert_eq!(app.context_project_id(), bot.project_id);
        assert!(
            app.context.scratchpads.is_empty(),
            "the selected project's pads were showing"
        );
        list_pad(&mut app, 1);
        app.open_tab(Tab::ProjectPages);
        assert_eq!(app.context_project_id().as_deref(), Some("proj_a"));
        assert!(app.context.scratchpads.is_empty(), "the bot's pads were showing");

        // Reconnecting keeps the rows, and still knows they are the bot's.
        app.tab = Tab::Bots;
        app.context_invalidate();
        assert_eq!(shown(&app), ["wt_bot"]);
        app.tab = Tab::Conversation;
        assert!(app.follow_session_context());
        assert!(shown(&app).is_empty(), "the bot's context was still showing");
        assert_eq!(app.context.session_key.as_ref().unwrap().1, "agent");

        // Refresh reads again with the rows still showing.
        list_pad(&mut app, 1);
        let read = app.context.seq;
        app.refresh_context();
        assert_ne!(app.context.seq, read);
        assert_eq!(app.context.scratchpads.len(), 1);
    }

    #[test]
    fn a_todo_save_keeps_what_was_typed_while_it_was_sent() {
        let mut app = live_records();
        list_todos(&mut app, &[("a", 3)]);
        open_todo(&mut app, "a", 3, "Original");
        app.save_todo_edits();
        assert!(!app.context.todo_edit.saving(), "nothing to save");

        app.context.todo_edit.body.replace_text("First");
        app.save_todo_edits();
        assert!(app.context.todo_edit.saving());
        app.discard_todo_edits();
        assert_eq!(app.context.todo_edit.body.text, "First", "too late to discard");
        app.context.todo_edit.body.replace_text("First, then more");
        app.on_context_reply("ctx:0:todo_save:a", true, Some(todo_json("a", 4, "First")), None);
        assert_eq!(app.context.notice.as_deref(), Some("Todo saved"));
        assert_eq!(app.context.todo_edit.body.text, "First, then more");
        assert_eq!(app.context.todo_edit.begin_save().unwrap().revision, 4);

        // Undone and closed while that save is sent: still newer than it.
        app.context.todo_edit.body.replace_text("First");
        app.close_todo();
        let sent = todo_json("a", 5, "First, then more");
        app.on_context_reply("ctx:0:todo_save:a", true, Some(sent), None);
        open_todo(&mut app, "a", 5, "First, then more");
        let save = app.context.todo_edit.begin_save().unwrap();
        assert_eq!((save.revision, save.body.as_str()), (5, "First"));
    }

    #[test]
    fn a_todo_opened_while_reconnecting_waits_for_its_notes() {
        let mut app = live_records();
        list_todos(&mut app, &[("a", 3)]);
        app.conn = ConnState::Disconnected;
        app.select_todo("a");
        assert!(app.context.todo_edit.opened().is_none());

        app.conn = ConnState::Live;
        list_todos(&mut app, &[("a", 3)]);
        reply(&mut app, "todo_get", todo_json("a", 3, "Original"));
        assert_eq!(app.context.todo_edit.body.text, "Original");
    }

    #[test]
    fn our_own_status_change_does_not_conflict_with_unsaved_notes() {
        let mut app = live_records();
        list_todos(&mut app, &[("a", 3)]);
        open_todo(&mut app, "a", 3, "Original");
        app.context.todo_edit.body.replace_text("Mine");
        reply(&mut app, "mutate", todo_json("a", 4, "Original"));
        assert!(app.context.todo_edit.error.is_none());
        let save = app.context.todo_edit.begin_save().unwrap();
        assert_eq!((save.revision, save.body.as_str()), (4, "Mine"));
    }

    #[test]
    fn a_scratchpad_opens_whole_and_cannot_be_saved_before_then() {
        let mut app = live_records();
        list_pad(&mut app, 5);
        app.select_scratchpad("pad");
        app.save_scratchpad();
        assert!(!app.context.scratch_edit.saving(), "its text hasn't loaded");

        pad_page(&mut app, 5, 0, "one\ntwo", true);
        assert!(
            app.context.scratch_edit.opened().is_none(),
            "only part of it has loaded"
        );

        // It changes before the second page, so the pages don't fit together.
        pad_page(&mut app, 6, SCRATCHPAD_PAGE_LINES, "three", false);
        assert!(app.context.scratch_edit.opened().is_none());
        pad_page(&mut app, 6, 0, "ONE\ntwo", true);
        pad_page(&mut app, 6, SCRATCHPAD_PAGE_LINES, "three", false);
        let edit = &app.context.scratch_edit;
        assert_eq!(edit.body.text, "ONE\ntwo\nthree");
        assert_eq!(edit.opened().unwrap().revision, 6);
        assert!(!edit.dirty());
    }

    #[test]
    fn a_scratchpad_conflict_keeps_the_text_until_it_is_discarded() {
        let mut app = live_records();
        list_pad(&mut app, 5);
        app.select_scratchpad("pad");
        pad_page(&mut app, 5, 0, "Original", false);
        app.context.scratch_edit.body.replace_text("Mine");

        list_pad(&mut app, 6);
        pad_page(&mut app, 6, 0, "Agent's", false);
        assert_eq!(app.context.scratch_edit.body.text, "Mine");
        assert!(app.context.scratch_edit.error.is_some());
        assert_eq!(app.context.scratch_edit.begin_save().unwrap().revision, 5);
        app.on_context_reply(
            "ctx:0:scratchpad_save:pad",
            false,
            None,
            Some("Revision conflict: latest revision is 6".into()),
        );
        assert_eq!(app.context.scratch_edit.body.text, "Mine");

        app.discard_scratchpad_edits();
        pad_page(&mut app, 6, 0, "Agent's", false);
        assert_eq!(app.context.scratch_edit.body.text, "Agent's");
        assert!(app.context.scratch_edit.error.is_none());
    }

    #[test]
    fn history_search_debounces_latest_query_and_renders_preview() {
        let mut app = AppState::live();
        app.selected_project_id = Some("proj_a".into());
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.tab = crate::state::Tab::ProjectPages;
        app.context.page = ProjectPageKind::History;
        app.context.history_query = TextEdit::new("deploy");
        let mut tx = rune::Tx::default();
        app.history_query_changed(&mut tx);
        assert!(app.context.history_search_pending());
        assert!(!app.history_search_poll(0.0, &mut tx), "the debounce has not elapsed");
        assert!(!app.context.pending_lists.contains("search"));
        assert!(app.history_search_poll(0.2, &mut tx));
        assert!(app.context.pending_lists.contains("search"));
        assert_eq!(app.context.history_search_inflight.as_deref(), Some("deploy"));
        app.on_context_reply(
            "ctx:0:search",
            true,
            Some(json!({
                "conversations": [{
                    "id": "conv_sem",
                    "provider": "claude",
                    "title": "Rollout notes",
                    "match": {
                        "preview": "we shipped the release to production"
                    }
                }]
            })),
            None,
        );
        assert!(!app.context.history_search_pending());
        assert!(app.context.showing_search());
        let visible = app.context.visible_history();
        assert_eq!(visible[0].id, "conv_sem");
        assert_eq!(visible[0].preview(), Some("we shipped the release to production"));

        // A query typed while the previous read is in flight supersedes its reply.
        app.context.history_query = TextEdit::new("first");
        app.history_query_changed(&mut tx);
        assert!(!app.history_search_poll(0.4, &mut tx));
        assert!(app.history_search_poll(0.6, &mut tx));
        assert_eq!(app.context.history_search_inflight.as_deref(), Some("first"));
        app.context.history_query = TextEdit::new("second");
        app.history_query_changed(&mut tx);
        app.on_context_reply(
            "ctx:0:search",
            true,
            Some(json!({ "conversations": [{ "id": "conv_old" }] })),
            None,
        );
        assert!(app.context.search_hits.is_empty());
        assert!(!app.context.showing_search());
        assert!(app.context.history_search_pending());
        assert!(!app.history_search_poll(0.7, &mut tx));
        assert!(app.history_search_poll(0.9, &mut tx));
        assert_eq!(app.context.history_search_inflight.as_deref(), Some("second"));
        app.on_context_reply(
            "ctx:0:search",
            true,
            Some(json!({ "conversations": [{ "id": "conv_new", "title": "Second hit" }] })),
            None,
        );
        assert!(app.context.showing_search());
        assert_eq!(app.context.visible_history()[0].id, "conv_new");
    }

    #[test]
    fn history_merges_linked_hosts_retains_qualified_rows_and_drops_stale_peers() {
        use crate::state::Tab;
        use crate::state::types::{ProjectEntry, RemoteProjectEntry};
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.selected_project_id = Some("project_local".into());
        app.projects = vec![ProjectEntry {
            id: "project_local".into(),
            name: "local".into(),
            path: "/local".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: vec![RemoteProjectEntry {
                host: "desk".into(),
                host_id: Some("peer-old".into()),
                project_id: "desk:project_remote".into(),
            }],
            logo: None,
        }];
        app.peers.insert("desk".into(), "peer-old".into());
        app.tab = Tab::ProjectPages;
        app.context.page = ProjectPageKind::History;
        app.ensure_context_loaded();
        assert_eq!(app.history_projects(), ["project_local", "desk:project_remote"]);
        assert_eq!(app.context.history_sources.len(), 2);
        assert_eq!(app.context.history_sources[1].source.host.as_deref(), Some("desk"));
        assert_eq!(
            app.context.history_sources[1].source.host_id.as_deref(),
            Some("peer-old")
        );
        let seq = app.context.seq;
        let token = app.context.history_list_token;
        app.on_context_reply(
            &format!("ctx:{seq}:history:{token}:0"),
            true,
            Some(json!({"conversations":[{
                "id": "conv_local", "provider": "codex",
                "updatedAt": "2026-12-08T12:00:00Z",
                "providerConversationId": "native_local",
                "projectId": "project_local"
            }]})),
            None,
        );
        assert!(app.context.history_loading);
        app.on_context_reply(
            &format!("ctx:{seq}:history:{token}:1"),
            true,
            Some(json!({"conversations":[
                {"id": "desk:conv_remote", "provider": "claude",
                 "providerConversationId": "native_remote",
                 "projectId": "desk:project_remote",
                 "updatedAt": "2026-12-08T11:00:00Z"},
                {"id": "conv_bare", "provider": "claude",
                 "updatedAt": "2026-12-08T10:00:00Z"}
            ]})),
            None,
        );
        assert!(!app.context.history_loading);
        let ids: Vec<&str> = app.context.history.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["conv_local", "desk:conv_remote", "desk:conv_bare"]);
        assert_eq!(app.context.history[0].host_label(), None);
        assert_eq!(app.context.history[1].host_label(), Some("desk"));
        assert_eq!(app.context.history[2].host_label(), Some("desk"));
        assert!(
            app.history_entry_resumable(&app.context.history[1]),
            "linked host rows target their own qualified source project"
        );

        // A replaced peer refused the old reply, then a changed identity in flight refuses too.
        app.peers.insert("desk".into(), "peer-new".into());
        app.ensure_history_loaded();
        let new_token = app.context.history_list_token;
        assert!(new_token != token);
        assert_eq!(
            app.context.history_sources[1].source.host_id.as_deref(),
            Some("peer-new")
        );
        app.on_context_reply(
            &format!("ctx:{seq}:history:{token}:1"),
            true,
            Some(json!({"conversations":[{"id": "desk:conv_old","updatedAt":"2026-12-09T00:00:00Z"}]})),
            None,
        );
        assert!(app.context.history.is_empty());
        app.peers.insert("desk".into(), "peer-newer".into());
        app.on_context_reply(
            &format!("ctx:{seq}:history:{new_token}:1"),
            true,
            Some(json!({"conversations":[{"id": "desk:conv_new","updatedAt":"2026-12-09T00:00:00Z"}]})),
            None,
        );
        app.on_context_reply(
            &format!("ctx:{seq}:history:{new_token}:0"),
            true,
            Some(json!({"conversations":[{"id": "conv_local_new","updatedAt":"2026-12-08T12:00:00Z"}]})),
            None,
        );
        let ids: Vec<&str> = app.context.history.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["conv_local_new"], "stale remote rows never reach History");
    }

    #[test]
    fn history_remote_only_project_uses_its_host_and_anchor_reads_load_older() {
        use crate::state::Tab;
        use crate::state::types::ProjectEntry;
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.selected_project_id = Some("desk:project_remote".into());
        app.projects = vec![ProjectEntry {
            id: "desk:project_remote".into(),
            name: "remote".into(),
            path: "/remote".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: Some("desk".into()),
            host_id: Some("peer-desk".into()),
            remotes: Vec::new(),
            logo: None,
        }];
        app.peers.insert("desk".into(), "peer-desk".into());
        app.tab = Tab::ProjectPages;
        app.context.page = ProjectPageKind::History;
        app.ensure_context_loaded();
        assert_eq!(app.history_projects(), ["desk:project_remote"]);
        assert_eq!(app.context.history_sources.len(), 1);
        assert_eq!(app.context.history_sources[0].source.host.as_deref(), Some("desk"));
        let seq = app.context.seq;
        let token = app.context.history_list_token;
        app.on_context_reply(
            &format!("ctx:{seq}:history:{token}:0"),
            true,
            Some(json!({"conversations":[{
                "id": "desk:conv_1", "provider": "codex",
                "updatedAt": "2026-12-08T12:00:00Z",
                "projectId": "desk:project_remote",
                "providerConversationId": "native_1",
                "messageCount": 500
            }]})),
            None,
        );
        assert_eq!(app.context.history.len(), 1);
        assert_eq!(app.context.history[0].host_label(), Some("desk"));
        assert!(app.history_entry_resumable(&app.context.history[0]));
        app.selected_project_id = Some("other".into());
        assert!(!app.history_entry_resumable(&app.context.history[0]));
        app.selected_project_id = Some("desk:project_remote".into());

        // A search hit opens around its anchor message, then older pages prepend.
        let mut hit = app.context.history[0].clone();
        hit.matched = Some(HistoryMatch {
            message_id: Some("msg_9".into()),
            preview: Some("match".into()),
        });
        app.context.history_query = TextEdit::new("find");
        app.context.search_query = "find".into();
        app.context.search_hits = vec![hit];
        app.open_history("desk:conv_1");
        assert_eq!(app.context.history_open_anchor.as_deref(), Some("msg_9"));
        let read = app.context.history_read_seq;
        app.on_history_page_reply(
            &format!("{read}:desk:conv_1"),
            true,
            Some(json!({"offset": 10, "messages": [{
                "id": "m2", "role": "user", "kind": "text", "text": "newer"
            }]})),
            None,
            &mut rune::Tx::default(),
        );
        assert_eq!(app.context.history_rows.len(), 1);
        assert_eq!(app.context.history_window_offset, 10);
        app.load_older_history();
        assert!(app.context.history_older_loading);
        app.on_context_reply(
            &format!("ctxo:{read}:0:desk:conv_1"),
            true,
            Some(json!({"offset": 0, "messages": [{
                "id": "m1", "role": "assistant", "kind": "text", "text": "older"
            }]})),
            None,
        );
        let ids: Vec<&str> = app.context.history_rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["m1", "m2"]);
        assert_eq!(app.context.history_window_offset, 0);
        assert!(!app.context.history_older_loading);
    }

    #[test]
    fn history_search_merges_hosts_keeps_partial_results_and_drops_stale_query() {
        use crate::state::Tab;
        use crate::state::types::{ProjectEntry, RemoteProjectEntry};
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.selected_project_id = Some("project_local".into());
        app.projects = vec![ProjectEntry {
            id: "project_local".into(),
            name: "local".into(),
            path: "/local".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: vec![RemoteProjectEntry {
                host: "desk".into(),
                host_id: Some("peer-desk".into()),
                project_id: "desk:project_remote".into(),
            }],
            logo: None,
        }];
        app.peers.insert("desk".into(), "peer-desk".into());
        app.tab = Tab::ProjectPages;
        app.context.page = ProjectPageKind::History;
        app.ensure_context_loaded();
        app.set_history_provider(Some("codex".into()));
        app.set_history_search_reviews(true);
        assert_eq!(app.context.history_provider.as_deref(), Some("codex"));
        assert!(app.context.history_search_reviews);
        app.context.history_query = TextEdit::new("deploy");
        let mut tx = rune::Tx::default();
        app.history_query_changed(&mut tx);
        assert!(!app.history_search_poll(0.0, &mut tx));
        assert!(app.history_search_poll(0.2, &mut tx));
        let seq = app.context.seq;
        let token = app.context.history_search_token;
        app.on_context_reply(
            &format!("ctx:{seq}:search:{token}:0"),
            true,
            Some(json!({"conversations":[{"id":"local_hit","provider":"codex","updatedAt":"2026-12-08T12:00:00Z"}]})),
            None,
        );
        app.on_context_reply(
            &format!("ctx:{seq}:search:{token}:1"),
            false,
            None,
            Some("offline".into()),
        );
        assert!(!app.context.history_search_pending());
        assert_eq!(app.context.search_hits.len(), 1);
        assert_eq!(app.context.search_hits[0].id, "local_hit");
        assert!(
            app.context
                .error
                .as_deref()
                .is_some_and(|error| error.contains("desk: offline"))
        );
        assert!(app.context.showing_search());

        // A reply for the superseded query is ignored after the query changes.
        app.context.history_query = TextEdit::new("other");
        app.history_query_changed(&mut tx);
        app.on_context_reply(
            &format!("ctx:{seq}:search:{token}:0"),
            true,
            Some(json!({"conversations":[{"id":"local_stale"}]})),
            None,
        );
        assert!(
            app.context.search_hits.iter().all(|hit| hit.id != "local_stale"),
            "stale search rows are dropped"
        );
    }

    #[test]
    fn history_browsing_retains_rows_while_shared_resumability_tracks_live_state() {
        use crate::state::Tab;
        use crate::state::types::{ProjectEntry, SessionEntry};
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.selected_project_id = Some("project_local".into());
        app.projects = vec![ProjectEntry {
            id: "project_local".into(),
            name: "local".into(),
            path: "/local".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        }];
        let mut session = SessionEntry {
            id: "sess_live".into(),
            project_id: "project_local".into(),
            title: "Running".into(),
            process_id: "process_live".into(),
            status: "running".into(),
            activity: "idle".into(),
            harness: "codex".into(),
            model: None,
            host: None,
            status_label: None,
            asking: None,
            close_request: None,
            snooze: None,
            parent_id: None,
            native_agents: Vec::new(),
            activity_at: None,
            goal: None,
            placement: patterm_protocol::sandboxes::SessionPlacement::Local,
            sandbox: None,
        };
        let mut ended = session.clone();
        ended.id = "sess_ended".into();
        ended.process_id = "process_ended".into();
        ended.status = "exited".into();
        session.status = "running".into();
        app.sessions = vec![session, ended];
        app.tab = Tab::ProjectPages;
        app.context.page = ProjectPageKind::History;
        app.ensure_context_loaded();
        let seq = app.context.seq;
        let token = app.context.history_list_token;
        app.on_context_reply(
            &format!("ctx:{seq}:history:{token}:0"),
            true,
            Some(json!({"conversations": [
                {"id": "live_row", "provider": "codex", "sessionId": "sess_live",
                 "providerConversationId": "native_live", "updatedAt": "2026-12-17T12:00:00Z"},
                {"id": "ended_row", "provider": "codex", "sessionId": "sess_ended",
                 "providerConversationId": "native_ended", "updatedAt": "2026-12-17T11:00:00Z"},
                {"id": "mystery_row", "provider": "mystery",
                 "providerConversationId": "native_mystery", "updatedAt": "2026-12-17T10:00:00Z"},
                {"id": "legacy_alias", "provider": "antigravity",
                 "providerConversationId": "native_alias", "updatedAt": "2026-12-17T09:00:00Z"},
                {"id": "missing_native", "provider": "codex",
                 "updatedAt": "2026-12-17T08:00:00Z"}
            ]})),
            None,
        );
        assert_eq!(app.context.history.len(), 5, "browsing keeps every row");
        assert_eq!(app.context.visible_history().len(), 5);
        let resumable = |app: &AppState, id: &str| {
            app.history_entry_resumable(app.context.history_entry(id).unwrap())
        };
        assert!(
            !resumable(&app, "live_row"),
            "a running session owns its conversation"
        );
        assert!(resumable(&app, "ended_row"), "an ended session can be resumed");
        assert!(!resumable(&app, "mystery_row"), "unknown providers are not resumable");
        assert!(
            !resumable(&app, "legacy_alias"),
            "provider parsing matches HarnessId::parse everywhere"
        );
        assert!(!resumable(&app, "missing_native"));

        // The helper reads live state each time; no cached flags go stale.
        app.sessions.iter_mut().find(|s| s.id == "sess_live").unwrap().status = "exited".into();
        app.sessions.iter_mut().find(|s| s.id == "sess_ended").unwrap().status = "running".into();
        assert!(resumable(&app, "live_row"));
        assert!(!resumable(&app, "ended_row"));

        // Provider filtering applies to both the list and search views.
        app.context.history_provider = Some("codex".into());
        let ids: Vec<&str> =
            app.context.visible_history().iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["live_row", "ended_row", "missing_native"]);
    }

    #[test]
    fn history_changed_only_refreshes_visible_history_and_reentry_refreshes() {
        use crate::state::Tab;
        use crate::state::types::{ProjectEntry, RemoteProjectEntry};
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.selected_project_id = Some("project_local".into());
        app.projects = vec![ProjectEntry {
            id: "project_local".into(),
            name: "local".into(),
            path: "/local".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: vec![RemoteProjectEntry {
                host: "desk".into(),
                host_id: Some("peer-desk".into()),
                project_id: "desk:project_remote".into(),
            }],
            logo: None,
        }];
        app.peers.insert("desk".into(), "peer-desk".into());
        app.context.loaded_key = Some(("project_local".into(), 0));
        app.tab = Tab::Conversation;
        app.context.page = ProjectPageKind::History;
        app.history_changed();
        assert!(app.context.history_sources.is_empty(), "no fanout off-page");
        app.tab = Tab::ProjectPages;
        app.context.page = ProjectPageKind::Todos;
        app.history_changed();
        assert!(app.context.history_sources.is_empty());
        app.context.page = ProjectPageKind::History;
        app.history_changed();
        assert_eq!(app.context.history_sources.len(), 2);
        assert!(app.context.pending_lists.contains("history"));
        let first_token = app.context.history_list_token;
        let mut tx = rune::Tx::default();
        app.tab = Tab::Conversation;
        assert!(!app.history_search_poll(0.0, &mut tx));
        assert!(!app.context.history_visible);
        app.tab = Tab::ProjectPages;
        app.context.page = ProjectPageKind::History;
        app.ensure_history_loaded();
        assert!(app.context.history_visible);
        assert!(app.context.history_list_token != first_token, "re-entry refreshes");
    }
}
