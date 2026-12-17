//! Shared resume state: host-aware saved-conversation reads for the palette, the
//! History page's resume action, and the `/resume` picker's navigation hand-off.
//!
//! Palette recents and searches are read directly from each source (this host's
//! project and every linked project on a paired host) and merged on the client.
//! Every request pins the displayed project, the qualified read project, the
//! paired host's permanent id and a unique query generation so a late reply,
//! renamed link or replaced peer can never land in another context.

use std::collections::HashMap;

use patterm_protocol::harnesses::HarnessId;
use serde::Deserialize;
use serde_json::{Value, json};

use super::context::{HistoryEntry, ProjectPageKind};
use super::palette::{PaletteAction, PaletteGlyph, PaletteRow, PaletteSection, harness_label};
use super::{AppState, ConnState, Tab, url_encode_component};
use crate::net::NetCommand;

/// Request IDs this module owns on the shared `RpcReply` channel.
pub const RESUME_REQUEST_PREFIX: &str = "resume_shared:";

const PAGE: usize = 30;
const SEARCH_LIMIT: usize = 30;
const SEARCH_DEBOUNCE_SECS: f64 = 0.18;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct HistoryConversation {
    id: String,
    provider: String,
    provider_conversation_id: Option<String>,
    title: Option<String>,
    native_title: Option<String>,
    cwd: Option<String>,
    session_id: Option<String>,
    started_at: Option<String>,
    updated_at: Option<String>,
    imported_at: Option<String>,
    session_closed_at: Option<String>,
    message_count: i64,
    #[serde(rename = "match")]
    matched: Option<HistoryMatch>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct HistoryMatch {
    preview: Option<String>,
}

#[derive(Default, Deserialize)]
struct HistoryConversationList {
    #[serde(default)]
    conversations: Vec<HistoryConversation>,
}

#[derive(Deserialize)]
struct HistoryResumed {
    session_id: String,
}

/// One host-aware source: the selected project, or a linked project on a paired host.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ResumeSource {
    /// The project whose page/palette opened the picker or History page.
    visible_project: String,
    /// The project read from (and posted to): qualified for a paired host.
    project: String,
    /// The paired host's display name, absent for this host.
    host: Option<String>,
    /// The paired host's permanent id, pinned when the source was captured.
    host_id: Option<String>,
}

impl ResumeSource {
    fn label(&self) -> String {
        self.host.clone().unwrap_or_else(|| "This computer".into())
    }

    fn is_local(&self) -> bool {
        self.host.is_none()
    }
}

#[derive(Clone, Debug, Default)]
struct SourcePaletteState {
    recents: Vec<HistoryConversation>,
    recents_loaded: bool,
    recents_has_more: bool,
    recents_offset: usize,
    recents_request: Option<String>,
    recents_more_request: Option<String>,
    recents_error: Option<String>,
    search: Vec<HistoryConversation>,
    search_query: Option<String>,
    search_loaded: bool,
    search_request: Option<String>,
    search_error: Option<String>,
}

#[derive(Clone, Debug)]
enum PaletteRequestKind {
    Recents { offset: usize, append: bool },
    Search { query: String },
}

#[derive(Clone, Debug)]
struct PaletteRequestMeta {
    epoch: u64,
    source: ResumeSource,
    kind: PaletteRequestKind,
}

#[derive(Default)]
struct PaletteResume {
    active: bool,
    visible_project: Option<String>,
    sources: Vec<ResumeSource>,
    source_states: Vec<SourcePaletteState>,
    epoch: u64,
    host_filter: Option<String>,
    /// The query text seen on the previous poll.
    watched_text: String,
    /// The query whose server search results are currently in the list.
    applied_query: String,
    debounce_due_at: Option<f64>,
    pending: HashMap<String, PaletteRequestMeta>,
    submit_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FocusAnchor {
    project: Option<String>,
    session: Option<String>,
    tab: Tab,
    project_page: ProjectPageKind,
    history_open: Option<String>,
    selection_epoch: u64,
}

#[derive(Clone, Debug)]
struct ResumeTarget {
    visible_project: String,
    source: Option<ResumeSource>,
    conversation_id: String,
    anchor: FocusAnchor,
}

#[derive(Clone, Debug)]
enum ResumeOrigin {
    Palette,
    History { conversation_id: String },
    Session,
}

#[derive(Clone, Debug)]
struct InFlightResume {
    request_id: String,
    target: ResumeTarget,
    origin: ResumeOrigin,
}

#[derive(Clone, Debug)]
struct PendingActivation {
    session_id: String,
    target: ResumeTarget,
    origin: ResumeOrigin,
}

impl PendingActivation {
    fn is_history(&self) -> bool {
        matches!(self.origin, ResumeOrigin::History { .. })
    }

    fn conversation_id(&self) -> &str {
        &self.target.conversation_id
    }
}

impl InFlightResume {
    fn is_history(&self) -> bool {
        matches!(self.origin, ResumeOrigin::History { .. })
    }
}

/// Resume picker reads, shared resume submissions and navigation hand-offs.
#[derive(Default)]
pub struct ResumeState {
    palette: PaletteResume,
    in_flight: Vec<InFlightResume>,
    activations: Vec<PendingActivation>,
    history_error: Option<String>,
    history_error_id: Option<String>,
}

/// One conversation row ready for the palette, with the source it came from.
#[derive(Clone, Debug)]
struct DisplayConversation {
    source_index: usize,
    conversation: HistoryConversation,
}

fn resume_host_of(id: &str) -> Option<&str> {
    id.split_once(':')
        .map(|(host, _)| host)
        .filter(|host| !host.is_empty())
}

fn resume_valid(c: &HistoryConversation) -> bool {
    !c.id.trim().is_empty()
        && HarnessId::parse(c.provider.trim()).is_some()
        && c.provider_conversation_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
}

fn resume_activity_at(c: &HistoryConversation) -> Option<i64> {
    // Mirrors the server's resumable order: max(coalesce(updated_at, imported_at),
    // session_closed_at). A reimport must not outrank a newer conversation.
    let active = c
        .updated_at
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            c.imported_at
                .as_deref()
                .filter(|value| !value.trim().is_empty())
        })
        .and_then(super::routines::parse_iso);
    let closed = c
        .session_closed_at
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .and_then(super::routines::parse_iso);
    match (active, closed) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn resume_when(c: &HistoryConversation) -> Option<String> {
    let active = c
        .updated_at
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            c.imported_at
                .as_deref()
                .filter(|value| !value.trim().is_empty())
        });
    let closed = c
        .session_closed_at
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let at = |value: Option<&str>| {
        value
            .and_then(super::routines::parse_iso)
            .unwrap_or(i64::MIN)
    };
    match (active, closed) {
        (Some(a), Some(b)) if at(Some(b)) > at(Some(a)) => Some(b.to_owned()),
        (Some(a), _) => Some(a.to_owned()),
        (None, Some(b)) => Some(b.to_owned()),
        (None, None) => c
            .started_at
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned),
    }
}

fn resume_title(c: &HistoryConversation) -> String {
    let raw = c
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .or_else(|| {
            c.native_title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
        })
        .unwrap_or("Untitled conversation");
    super::video_notes::title(raw).unwrap_or_else(|| raw.to_owned())
}

fn resume_preview(c: &HistoryConversation) -> Option<String> {
    let preview = c.matched.as_ref()?.preview.as_deref()?;
    let cleaned = preview
        .replace('\u{2}', "")
        .replace('\u{3}', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!cleaned.is_empty()).then_some(cleaned)
}

fn resume_hint(source: &ResumeSource, c: &HistoryConversation, search: bool) -> String {
    let mut parts = vec![source.label(), harness_label(&c.provider).to_owned()];
    if let Some(when) = resume_when(c) {
        let short = super::context::short_time(&when);
        if !short.is_empty() {
            parts.push(short);
        }
    }
    if c.message_count > 0 {
        parts.push(format!(
            "{} {}",
            c.message_count,
            if c.message_count == 1 {
                "message"
            } else {
                "messages"
            }
        ));
    }
    if search && let Some(preview) = resume_preview(c) {
        parts.push(preview);
    }
    parts.join(" · ")
}

fn resume_local_matches(source: &ResumeSource, c: &HistoryConversation, query: &str) -> bool {
    let q = query.to_lowercase();
    let contains = |value: &str| value.to_lowercase().contains(&q);
    contains(&resume_title(c))
        || contains(&c.provider)
        || contains(harness_label(&c.provider))
        || contains(&source.label())
        || c.cwd.as_deref().is_some_and(contains)
        || c.matched
            .as_ref()
            .and_then(|matched| matched.preview.as_deref())
            .is_some_and(contains)
}

fn history_entry_to_conversation(entry: &HistoryEntry) -> HistoryConversation {
    HistoryConversation {
        id: entry.id.clone(),
        provider: entry.provider.clone(),
        provider_conversation_id: entry
            .provider_conversation_id
            .clone()
            .or_else(|| Some(entry.id.clone())),
        title: entry.title.clone(),
        native_title: entry.native_title.clone(),
        cwd: entry.cwd.clone(),
        session_id: entry.session_id.clone(),
        started_at: entry.started_at.clone(),
        updated_at: entry.updated_at.clone(),
        imported_at: None,
        session_closed_at: None,
        message_count: entry.message_count,
        matched: entry.matched.as_ref().map(|matched| HistoryMatch {
            preview: matched.preview.clone(),
        }),
    }
}

fn resume_row(
    id: String,
    label: String,
    hint: Option<String>,
    glyph: PaletteGlyph,
    drills: bool,
    current: bool,
    action: PaletteAction,
) -> PaletteRow {
    PaletteRow {
        id,
        label,
        hint,
        hint_below: true,
        section: PaletteSection::Current,
        glyph,
        drills,
        actions: false,
        current,
        primary: None,
        confirmation: None,
        action,
    }
}

impl AppState {
    fn resume_conversation_valid(&self, c: &HistoryConversation) -> bool {
        if !resume_valid(c) {
            return false;
        }
        if self.conn == ConnState::Demo {
            return true;
        }
        // resumable=true hides children and routines but not a conversation still
        // owned by a live session; resuming that would be refused by the owner.
        !c.session_id.as_deref().is_some_and(|session_id| {
            self.sessions.iter().any(|session| {
                session.id == session_id && !super::conversation::session_ended(&session.status)
            })
        })
    }

    fn resume_next_palette_id(&self) -> String {
        format!("{RESUME_REQUEST_PREFIX}pal:{}", super::uuid::new_v4())
    }

    /// One source per linked project, or just the owning peer on a standalone
    /// project, with the peer identity pinned from the workbench.
    fn resume_current_sources(&self) -> Vec<ResumeSource> {
        let Some(visible) = self.selected_project_id.clone() else {
            return Vec::new();
        };
        let mut sources = Vec::new();
        for project in self.history_projects() {
            if sources
                .iter()
                .any(|source: &ResumeSource| source.project == project)
            {
                continue;
            }
            let host = resume_host_of(&project).map(str::to_owned);
            let host_id = host
                .as_deref()
                .and_then(|name| self.peers.get(name).cloned());
            sources.push(ResumeSource {
                visible_project: visible.clone(),
                project,
                host,
                host_id,
            });
        }
        sources
    }

    fn resume_source_current(&self, source: &ResumeSource) -> bool {
        if self.selected_project_id.as_deref() != Some(source.visible_project.as_str()) {
            return false;
        }
        let peer_matches = match source.host.as_deref() {
            Some(host) => self.peers.get(host).map(String::as_str) == source.host_id.as_deref(),
            None => source.host_id.is_none(),
        };
        peer_matches
            && self
                .history_projects()
                .iter()
                .any(|project| project == &source.project)
    }

    pub(super) fn resume_anchor(&self) -> FocusAnchor {
        FocusAnchor {
            project: self.selected_project_id.clone(),
            session: self.selected_session_id.clone(),
            tab: self.tab,
            project_page: self.context.page,
            history_open: self.context.history_open.clone(),
            selection_epoch: self.shell.selection_epoch,
        }
    }

    fn resume_anchor_current(&self, anchor: &FocusAnchor) -> bool {
        // A session the workbench itself removed (for example the empty tab a
        // `/resume` replaced) is not the user moving on; selection_epoch still
        // catches an explicit selection change.
        let session_ok = anchor.session == self.selected_session_id
            || anchor.session.is_none()
            || anchor
                .session
                .as_deref()
                .is_some_and(|id| !self.sessions.iter().any(|session| session.id == id));
        anchor.project == self.selected_project_id
            && session_ok
            && anchor.tab == self.tab
            && anchor.project_page == self.context.page
            && anchor.history_open == self.context.history_open
            && anchor.selection_epoch == self.shell.selection_epoch
    }

    fn resume_busy_conversation(&self, visible: &str, conversation_id: &str) -> bool {
        self.resume.in_flight.iter().any(|attempt| {
            attempt.target.visible_project == visible
                && attempt.target.conversation_id == conversation_id
        }) || self.resume.activations.iter().any(|pending| {
            pending.target.visible_project == visible
                && pending.conversation_id() == conversation_id
        })
    }

    fn resume_palette_populate_demo(&mut self) {
        self.ensure_context_loaded();
        let demo: Vec<HistoryConversation> = self
            .context
            .history
            .iter()
            .map(history_entry_to_conversation)
            .filter(|conversation| self.resume_conversation_valid(conversation))
            .collect();
        for (index, source) in self.resume.palette.sources.clone().iter().enumerate() {
            if !source.is_local() {
                continue;
            }
            if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                state.recents = demo.clone();
                state.recents_loaded = true;
                state.recents_has_more = false;
                state.recents_offset = state.recents.len();
            }
        }
    }

    fn resume_palette_begin(&mut self, query: String, load_search: bool) {
        let old_visible = self.resume.palette.visible_project.clone();
        let old_filter = self.resume.palette.host_filter.clone();
        let old_epoch = self.resume.palette.epoch;
        let sources = self.resume_current_sources();
        let visible = self.selected_project_id.clone();
        let host_filter = old_filter.filter(|project| {
            old_visible == visible && sources.iter().any(|source| &source.project == project)
        });
        let state_count = sources.len();
        let epoch = old_epoch.wrapping_add(1).max(1);
        let applied = if load_search && !query.is_empty() {
            query.clone()
        } else {
            String::new()
        };
        self.resume.palette.active = true;
        self.resume.palette.visible_project = visible;
        self.resume.palette.sources = sources;
        self.resume.palette.source_states = (0..state_count)
            .map(|_| SourcePaletteState::default())
            .collect();
        self.resume.palette.epoch = epoch;
        self.resume.palette.host_filter = host_filter;
        self.resume.palette.watched_text = query.clone();
        self.resume.palette.applied_query = applied.clone();
        self.resume.palette.debounce_due_at = None;
        self.resume.palette.pending.clear();
        self.resume.palette.submit_error = None;

        if self.conn == ConnState::Demo {
            self.resume_palette_populate_demo();
            self.resume_update_palette_error();
            return;
        }
        let clear_reads = self.conn != ConnState::Live || self.net.is_none();
        if clear_reads {
            let message = "No connection to the server.";
            for state in &mut self.resume.palette.source_states {
                if applied.is_empty() {
                    state.recents_error = Some(message.into());
                } else {
                    state.search_query = Some(applied.clone());
                    state.search_error = Some(message.into());
                }
            }
            self.resume_update_palette_error();
            return;
        }
        for index in 0..self.resume.palette.sources.len() {
            self.resume_palette_send_recents(index, 0, false);
        }
        if load_search && !query.is_empty() {
            for index in 0..self.resume.palette.sources.len() {
                self.resume_palette_send_search(index, &query);
            }
        }
        self.resume_update_palette_error();
    }

    fn resume_palette_send_recents(&mut self, index: usize, offset: usize, append: bool) {
        let Some(source) = self.resume.palette.sources.get(index).cloned() else {
            return;
        };
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else {
            if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                state.recents_error = Some("No connection to the server.".into());
                if append {
                    state.recents_more_request = None;
                } else {
                    state.recents_request = None;
                }
            }
            return;
        };
        let id = self.resume_next_palette_id();
        let mut stale = Vec::new();
        if let Some(state) = self.resume.palette.source_states.get_mut(index) {
            if append {
                if let Some(old) = state.recents_more_request.replace(id.clone()) {
                    stale.push(old);
                }
                state.recents_error = None;
            } else {
                if let Some(old) = state.recents_request.replace(id.clone()) {
                    stale.push(old);
                }
                if let Some(more) = state.recents_more_request.take() {
                    stale.push(more);
                }
                state.recents_error = None;
                state.recents_loaded = false;
                state.recents.clear();
                state.recents_has_more = false;
                state.recents_offset = 0;
            }
        }
        for old in stale {
            self.resume.palette.pending.remove(&old);
        }
        let epoch = self.resume.palette.epoch;
        self.resume.palette.pending.insert(
            id.clone(),
            PaletteRequestMeta {
                epoch,
                source: source.clone(),
                kind: PaletteRequestKind::Recents { offset, append },
            },
        );
        net.send(NetCommand::HttpGet {
            id,
            path: format!(
                "/api/projects/{}/history?resumable=true&limit={PAGE}&offset={offset}",
                url_encode_component(&source.project)
            ),
        });
    }

    fn resume_palette_send_search(&mut self, index: usize, query: &str) {
        let Some(source) = self.resume.palette.sources.get(index).cloned() else {
            return;
        };
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else {
            if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                state.search_query = Some(query.to_owned());
                state.search_request = None;
                state.search_error = Some("No connection to the server.".into());
            }
            return;
        };
        let id = self.resume_next_palette_id();
        let mut stale = None;
        if let Some(state) = self.resume.palette.source_states.get_mut(index) {
            stale = state.search_request.replace(id.clone());
            state.search_query = Some(query.to_owned());
            state.search.clear();
            state.search_loaded = false;
            state.search_error = None;
        }
        if let Some(old) = stale {
            self.resume.palette.pending.remove(&old);
        }
        let epoch = self.resume.palette.epoch;
        self.resume.palette.pending.insert(
            id.clone(),
            PaletteRequestMeta {
                epoch,
                source: source.clone(),
                kind: PaletteRequestKind::Search {
                    query: query.to_owned(),
                },
            },
        );
        net.send(NetCommand::HttpGet {
            id,
            path: format!(
                "/api/projects/{}/history/search?query={}&resumable=true&limit={SEARCH_LIMIT}",
                url_encode_component(&source.project),
                url_encode_component(query)
            ),
        });
    }

    fn resume_palette_visible_indices(&self) -> Vec<usize> {
        let p = &self.resume.palette;
        (0..p.sources.len())
            .filter(|&index| {
                p.host_filter
                    .as_deref()
                    .is_none_or(|project| p.sources[index].project == project)
                    && self.resume_source_current(&p.sources[index])
            })
            .collect()
    }

    fn resume_merged_recents(&self, indices: &[usize]) -> Vec<DisplayConversation> {
        let p = &self.resume.palette;
        let mut items: Vec<(i64, usize, usize, HistoryConversation)> = Vec::new();
        for &index in indices {
            let Some(state) = p.source_states.get(index) else {
                continue;
            };
            for (order, conversation) in state.recents.iter().enumerate() {
                items.push((
                    resume_activity_at(conversation).unwrap_or(i64::MIN),
                    index,
                    order,
                    conversation.clone(),
                ));
            }
        }
        // Newest activity first; a tie prefers the active host/source order, never
        // the state insertion order of whichever reply arrived first.
        items.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
                .then(a.3.id.cmp(&b.3.id))
        });
        items
            .into_iter()
            .map(|(_, source_index, _, conversation)| DisplayConversation {
                source_index,
                conversation,
            })
            .collect()
    }

    fn resume_merged_search(&self, indices: &[usize], query: &str) -> Vec<DisplayConversation> {
        let p = &self.resume.palette;
        let lists: Vec<(usize, &[HistoryConversation])> = indices
            .iter()
            .filter_map(|&index| {
                let state = p.source_states.get(index)?;
                (state.search_query.as_deref() == Some(query))
                    .then_some((index, state.search.as_slice()))
            })
            .collect();
        let max = lists.iter().map(|(_, list)| list.len()).max().unwrap_or(0);
        let mut rows = Vec::new();
        // Each host returns its own relevance order; do not compare numeric scores
        // from different machines. Interleave in source order (active host first).
        for rank in 0..max {
            for (index, list) in &lists {
                if let Some(conversation) = list.get(rank) {
                    rows.push(DisplayConversation {
                        source_index: *index,
                        conversation: conversation.clone(),
                    });
                }
            }
        }
        rows
    }

    fn resume_palette_error_text(&self) -> Option<String> {
        let p = &self.resume.palette;
        if !p.active {
            return None;
        }
        let mut messages = Vec::new();
        if let Some(error) = p
            .submit_error
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            messages.push(error.to_owned());
        }
        let desired = self.nav.palette.query.text.trim();
        let searching =
            self.conn == ConnState::Live && !desired.is_empty() && p.applied_query == desired;
        for index in self.resume_palette_visible_indices() {
            let Some(state) = p.source_states.get(index) else {
                continue;
            };
            let Some(source) = p.sources.get(index) else {
                continue;
            };
            let error = if searching {
                state.search_error.as_ref()
            } else {
                state.recents_error.as_ref()
            };
            if let Some(error) = error.map(|e| e.trim()).filter(|e| !e.is_empty()) {
                messages.push(format!("{}: {error}", source.label()));
            }
        }
        (!messages.is_empty()).then(|| messages.join("\n"))
    }

    fn resume_update_palette_error(&mut self) {
        if !self.resume.palette.active {
            return;
        }
        let text = self.resume_palette_error_text();
        self.nav.palette.error = text;
    }

    fn resume_palette_refresh(&mut self, query: String, load_search: bool) {
        self.resume_palette_begin(query, load_search);
    }

    /// The palette drilled into its saved-conversation page.
    pub(crate) fn resume_palette_open(&mut self) {
        self.resume.palette = PaletteResume::default();
        self.nav.palette.error = None;
        self.resume_palette_begin(String::new(), false);
    }

    /// The palette closed or left the saved-conversation pages.
    pub(crate) fn resume_palette_close(&mut self) {
        if !self.resume.palette.active {
            return;
        }
        self.resume.palette.active = false;
        self.resume.palette.epoch = self.resume.palette.epoch.wrapping_add(1);
        self.resume.palette.pending.clear();
        self.resume.palette.debounce_due_at = None;
    }

    /// The palette's query text changed. Polling applies the 180 ms debounce.
    pub(crate) fn resume_palette_query_changed(&mut self) {
        if self.resume.palette.active {
            self.resume.palette.debounce_due_at = None;
        }
    }

    /// Rows for `PalettePage::Conversations`: host filter, merged conversations,
    /// per-host errors, and pagination.
    pub(crate) fn resume_palette_rows(&self) -> Vec<PaletteRow> {
        let p = &self.resume.palette;
        if !p.active {
            return Vec::new();
        }
        if p.visible_project.as_deref() != self.selected_project_id.as_deref() {
            return Vec::new();
        }
        let desired = self.nav.palette.query.text.trim().to_owned();
        let visible = self.resume_palette_visible_indices();
        let live = self.conn == ConnState::Live;
        let demo = self.conn == ConnState::Demo;
        let searching = live && !desired.is_empty() && p.applied_query == desired;
        let mut rows = Vec::new();

        if p.sources.len() > 1 {
            let current = p
                .host_filter
                .as_deref()
                .and_then(|project| p.sources.iter().find(|source| source.project == project))
                .map(ResumeSource::label)
                .unwrap_or_else(|| "All hosts".into());
            rows.push(resume_row(
                "page:conversation-hosts".into(),
                format!("Host: {current}"),
                None,
                PaletteGlyph::Folder,
                true,
                false,
                PaletteAction::OpenConversationHosts,
            ));
        }

        let entries: Vec<DisplayConversation> = if searching {
            self.resume_merged_search(&visible, &desired)
        } else if desired.is_empty() || demo || !live {
            if demo || (live && desired.is_empty()) {
                let mut merged = self.resume_merged_recents(&visible);
                if !desired.is_empty() {
                    merged.retain(|item| {
                        p.sources.get(item.source_index).is_some_and(|source| {
                            resume_local_matches(source, &item.conversation, &desired)
                        })
                    });
                }
                merged
            } else {
                Vec::new()
            }
        } else if p.applied_query == desired {
            // A live search that is still in flight has no entries yet.
            Vec::new()
        } else {
            // Typing: filter cached recents locally until the debounced search lands.
            let mut merged = self.resume_merged_recents(&visible);
            merged.retain(|item| {
                p.sources.get(item.source_index).is_some_and(|source| {
                    resume_local_matches(source, &item.conversation, &desired)
                })
            });
            merged
        };

        for item in entries {
            let Some(source) = p.sources.get(item.source_index) else {
                continue;
            };
            let conversation = &item.conversation;
            let row_id = format!("history:resume:{}:{}", source.project, conversation.id);
            rows.push(resume_row(
                row_id,
                resume_title(conversation),
                Some(resume_hint(source, conversation, searching)),
                PaletteGlyph::History,
                false,
                false,
                PaletteAction::ResumeConversation(conversation.id.clone()),
            ));
        }

        for index in &visible {
            let Some(state) = p.source_states.get(*index) else {
                continue;
            };
            let Some(source) = p.sources.get(*index) else {
                continue;
            };
            let error = if searching {
                state.search_error.as_ref().or_else(|| {
                    state
                        .search_query
                        .is_none()
                        .then_some(state.recents_error.as_ref())
                        .flatten()
                })
            } else {
                state.recents_error.as_ref()
            };
            if let Some(error) = error.map(|e| e.trim()).filter(|e| !e.is_empty()) {
                rows.push(resume_row(
                    format!("history:retry:{}", source.project),
                    format!("Retry {}", source.label()),
                    Some(error.to_owned()),
                    PaletteGlyph::History,
                    false,
                    false,
                    PaletteAction::RetryConversations(source.project.clone()),
                ));
            }
        }

        if desired.is_empty()
            && live
            && visible.iter().any(|index| {
                p.source_states
                    .get(*index)
                    .is_some_and(|state| state.recents_has_more)
            })
        {
            rows.push(resume_row(
                "history:load-more".into(),
                "Load more conversations".into(),
                Some("Older saved conversations".into()),
                PaletteGlyph::History,
                false,
                false,
                PaletteAction::LoadMoreConversations,
            ));
        }
        rows
    }

    /// Host choices for the saved-conversation page's host filter.
    pub(crate) fn resume_conversation_host_rows(&self) -> Vec<PaletteRow> {
        let p = &self.resume.palette;
        if !p.active {
            return Vec::new();
        }
        if p.visible_project.as_deref() != self.selected_project_id.as_deref() {
            return Vec::new();
        }
        let mut rows = vec![resume_row(
            "history:host:all".into(),
            "All hosts".into(),
            Some("Every linked host".into()),
            PaletteGlyph::Folder,
            false,
            p.host_filter.is_none(),
            PaletteAction::ChooseConversationHost(String::new()),
        )];
        for source in &p.sources {
            if !self.resume_source_current(source) {
                continue;
            }
            let current = p.host_filter.as_deref() == Some(source.project.as_str());
            rows.push(resume_row(
                format!("history:host:{}", source.project),
                source.label(),
                None,
                PaletteGlyph::Folder,
                false,
                current,
                PaletteAction::ChooseConversationHost(source.project.clone()),
            ));
        }
        rows
    }

    pub(crate) fn resume_set_host_filter(&mut self, project: &str) {
        if !self.resume.palette.active {
            return;
        }
        if project.is_empty() {
            self.resume.palette.host_filter = None;
        } else if self
            .resume
            .palette
            .sources
            .iter()
            .any(|source| source.project == project && self.resume_source_current(source))
        {
            self.resume.palette.host_filter = Some(project.to_owned());
        } else {
            self.resume.palette.host_filter = None;
            self.resume.palette.submit_error =
                Some("That host is no longer available. Choose another.".into());
        }
        self.resume_update_palette_error();
    }

    /// Fetch the next recent-conversation page from each visible source that has
    /// one. Each host paginates independently.
    pub fn resume_palette_load_more(&mut self) {
        if !self.resume.palette.active {
            return;
        }
        if self.conn != ConnState::Live || !self.nav.palette.query.text.trim().is_empty() {
            return;
        }
        let indices = self.resume_palette_visible_indices();
        for index in indices {
            let (offset, ready) = self
                .resume
                .palette
                .source_states
                .get(index)
                .map(|state| {
                    (
                        state.recents_offset,
                        state.recents_loaded
                            && state.recents_has_more
                            && state.recents_more_request.is_none()
                            && state.recents_request.is_none(),
                    )
                })
                .unwrap_or((0, false));
            if ready {
                self.resume_palette_send_recents(index, offset, true);
            }
        }
        self.resume_update_palette_error();
    }

    pub(crate) fn resume_retry_source(&mut self, project: &str) {
        if !self.resume.palette.active {
            return;
        }
        let Some(index) = self
            .resume
            .palette
            .sources
            .iter()
            .position(|source| source.project == project)
        else {
            return;
        };
        if !self
            .resume
            .palette
            .sources
            .get(index)
            .is_some_and(|source| self.resume_source_current(source))
        {
            self.resume.palette.submit_error =
                Some("That host is no longer available. Choose another.".into());
            self.resume_update_palette_error();
            return;
        }
        let query = self.nav.palette.query.text.trim().to_owned();
        if query.is_empty() {
            self.resume_palette_send_recents(index, 0, false);
        } else {
            self.resume.palette.watched_text = query.clone();
            self.resume.palette.applied_query = query.clone();
            self.resume.palette.debounce_due_at = None;
            self.resume_palette_send_search(index, &query);
        }
        self.resume_update_palette_error();
    }

    /// Poll tick for the palette's debounced search and delayed activation.
    /// Returns whether anything changed for the caller to repaint.
    pub fn resume_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = self.resume_activate_ready_changed();
        let active_page = self.nav.palette.open
            && matches!(
                self.nav.palette.page(),
                super::palette::PalettePage::Conversations
                    | super::palette::PalettePage::ConversationHosts
            );
        if !self.resume.palette.active {
            return changed;
        }
        if !active_page {
            self.resume_palette_close();
            return true;
        }
        let desired = self.nav.palette.query.text.trim().to_owned();
        let current_sources = self.resume_current_sources();
        let stale_context = self.resume.palette.visible_project.as_deref()
            != self.selected_project_id.as_deref()
            || self.resume.palette.sources != current_sources
            || self
                .resume
                .palette
                .sources
                .iter()
                .any(|source| !self.resume_source_current(source));
        if stale_context {
            self.resume_palette_begin(desired, true);
            return true;
        }
        if desired != self.resume.palette.watched_text {
            self.resume.palette.watched_text = desired.clone();
            self.resume.palette.debounce_due_at = None;
            self.resume.palette.submit_error = None;
            changed = true;
        }
        if self.conn != ConnState::Live {
            if self.conn == ConnState::Demo {
                if self.resume.palette.applied_query != desired {
                    self.resume.palette.applied_query = desired;
                    changed = true;
                }
                self.resume.palette.debounce_due_at = None;
                self.resume_update_palette_error();
                return changed;
            }
            self.resume.palette.debounce_due_at = None;
            self.resume_update_palette_error();
            return changed;
        }
        if desired.is_empty() {
            if !self.resume.palette.applied_query.is_empty() {
                self.resume.palette.applied_query.clear();
                changed = true;
            }
            self.resume.palette.debounce_due_at = None;
            self.resume_update_palette_error();
            return changed;
        }
        if self.resume.palette.applied_query == desired {
            self.resume.palette.debounce_due_at = None;
            return changed;
        }
        match self.resume.palette.debounce_due_at {
            None => {
                self.resume.palette.debounce_due_at = Some(now + SEARCH_DEBOUNCE_SECS);
                tx.wake_after(std::time::Duration::from_secs_f64(SEARCH_DEBOUNCE_SECS));
                changed = true;
            }
            Some(at) if now < at => {
                tx.wake_after(std::time::Duration::from_secs_f64((at - now).max(0.01)));
            }
            Some(_) => {
                self.resume.palette.debounce_due_at = None;
                self.resume.palette.applied_query = desired.clone();
                for index in 0..self.resume.palette.sources.len() {
                    self.resume_palette_send_search(index, &desired);
                }
                self.resume_update_palette_error();
                changed = true;
            }
        }
        changed
    }

    /// History changed locally or on a linked host: refresh the visible palette
    /// picker without echoing a notification.
    pub fn resume_on_history_changed(&mut self) {
        if !self.resume.palette.active || !self.nav.palette.open {
            return;
        }
        let desired = self.nav.palette.query.text.trim().to_owned();
        self.resume_palette_refresh(desired.clone(), !desired.is_empty());
    }

    fn resume_record_error(&mut self, origin: &ResumeOrigin, message: String) {
        match origin {
            ResumeOrigin::History { conversation_id } => {
                self.resume.history_error = Some(message);
                self.resume.history_error_id = Some(conversation_id.clone());
            }
            ResumeOrigin::Palette => {
                self.resume.palette.submit_error = Some(message.clone());
                if self.resume.palette.active {
                    self.resume_update_palette_error();
                } else {
                    self.shell.feedback =
                        Some((super::shell::Feedback::ActionFailed(message), None));
                }
            }
            ResumeOrigin::Session => {}
        }
    }

    fn resume_submit(
        &mut self,
        source: ResumeSource,
        conversation_id: String,
        origin: ResumeOrigin,
        replace_process_id: Option<String>,
    ) -> bool {
        let Some(selected) = self.selected_project_id.clone() else {
            self.resume_record_error(&origin, "Select a project first.".into());
            return false;
        };
        if source.visible_project != selected || !self.resume_source_current(&source) {
            self.resume_record_error(
                &origin,
                "That conversation belongs to another project or host. Reopen the list and try again."
                    .into(),
            );
            return false;
        }
        if resume_host_of(&conversation_id) != source.host.as_deref() {
            self.resume_record_error(
                &origin,
                "That conversation belongs to another host. Reopen the list and try again.".into(),
            );
            return false;
        }
        if self.resume_busy_conversation(&selected, &conversation_id) {
            return false;
        }
        if self.conn != ConnState::Live {
            self.resume_record_error(&origin, "No connection to the server.".into());
            return false;
        }
        if !self.can_mutate() {
            self.resume_record_error(
                &origin,
                "Workspace unavailable. Try again when it reconnects.".into(),
            );
            return false;
        }
        let Some(net) = self.net.clone() else {
            self.resume_record_error(&origin, "No connection to the server.".into());
            return false;
        };
        let request_id = format!("{RESUME_REQUEST_PREFIX}go:{}", super::uuid::new_v4());
        let anchor = self.resume_anchor();
        let body = {
            let mut body = json!({
                "conversation_id": conversation_id,
                "project_id": source.project,
            });
            if let Some(replace) = replace_process_id {
                body["replace_process_id"] = Value::String(replace);
            }
            body
        };
        match &origin {
            ResumeOrigin::History { .. } => {
                self.resume.history_error = None;
                self.resume.history_error_id = None;
            }
            ResumeOrigin::Palette => {
                self.resume.palette.submit_error = None;
                if self.resume.palette.active {
                    self.resume_update_palette_error();
                }
            }
            ResumeOrigin::Session => {}
        }
        self.resume.in_flight.push(InFlightResume {
            request_id: request_id.clone(),
            target: ResumeTarget {
                visible_project: selected,
                source: Some(source),
                conversation_id,
                anchor,
            },
            origin,
        });
        net.send(NetCommand::HttpPost {
            id: request_id,
            path: "/api/history/resume".into(),
            body: Some(body),
        });
        true
    }

    /// Resume a conversation row chosen in the palette. The row's source and
    /// peer identity must still match the project shown. Returns whether the
    /// shared submission was sent.
    pub fn resume_from_palette(&mut self, row_id: &str, conversation_id: &str) -> bool {
        let p = &self.resume.palette;
        let mut found: Option<ResumeSource> = None;
        if p.visible_project == self.selected_project_id {
            for (index, source) in p.sources.iter().enumerate() {
                let Some(state) = p.source_states.get(index) else {
                    continue;
                };
                let listed = state.recents.iter().any(|c| c.id == conversation_id)
                    || state.search.iter().any(|c| c.id == conversation_id);
                if !listed {
                    continue;
                }
                let expected_row = format!("history:resume:{}:{}", source.project, conversation_id);
                if expected_row == row_id {
                    found = Some(source.clone());
                    break;
                }
            }
        }
        let Some(source) = found else {
            self.resume_record_error(
                &ResumeOrigin::Palette,
                "That conversation is no longer in the list. Reopen it and try again.".into(),
            );
            return false;
        };
        self.resume_submit(
            source,
            conversation_id.to_owned(),
            ResumeOrigin::Palette,
            None,
        )
    }

    /// Resume a History page row: the selected project gives the visible scope,
    /// while the row's qualified conversation id pins its owning host/project.
    pub fn resume_from_history(&mut self, id: &str) {
        if self.resume.in_flight.iter().any(|attempt| {
            attempt.is_history()
                && attempt.target.conversation_id == id
                && Some(attempt.target.visible_project.as_str())
                    == self.selected_project_id.as_deref()
        }) || self.resume.activations.iter().any(|pending| {
            pending.is_history()
                && pending.conversation_id() == id
                && Some(pending.target.visible_project.as_str())
                    == self.selected_project_id.as_deref()
        }) {
            return;
        }
        self.resume.history_error = None;
        self.resume.history_error_id = None;
        if self.conn == ConnState::Demo {
            let message = "Demo mode: resume is disabled. Open a live server to continue.";
            self.resume.history_error = Some(message.into());
            self.resume.history_error_id = Some(id.to_owned());
            return;
        }
        let Some(selected) = self.selected_project_id.clone() else {
            self.resume.history_error = Some("Select a project first.".into());
            self.resume.history_error_id = Some(id.to_owned());
            return;
        };
        let host = resume_host_of(id);
        let Some(source) = self
            .resume_current_sources()
            .into_iter()
            .find(|source| source.host.as_deref() == host)
        else {
            let message = "That conversation belongs to another project or host.";
            self.resume.history_error = Some(message.into());
            self.resume.history_error_id = Some(id.to_owned());
            return;
        };
        let origin = ResumeOrigin::History {
            conversation_id: id.to_owned(),
        };
        if source.visible_project != selected {
            self.resume_record_error(
                &origin,
                "That conversation belongs to another project or host.".into(),
            );
            return;
        }
        let _ = self.resume_submit(source, id.to_owned(), origin, None);
    }

    /// A `/resume` launch was accepted by the owner: navigate to its returned
    /// session after the workbench carries it, unless the user has moved on.
    pub(super) fn resume_session_ready(&mut self, session_id: String, anchor: FocusAnchor) {
        if session_id.trim().is_empty() {
            return;
        }
        if self
            .resume
            .activations
            .iter()
            .any(|pending| pending.session_id == session_id)
        {
            self.resume_after_sync();
            return;
        }
        let Some(selected) = self.selected_project_id.clone() else {
            return;
        };
        let host = resume_host_of(&session_id).map(str::to_owned);
        let source = self
            .resume_current_sources()
            .into_iter()
            .find(|source| source.host == host);
        self.resume.activations.push(PendingActivation {
            session_id: session_id.clone(),
            target: ResumeTarget {
                visible_project: selected,
                source,
                conversation_id: session_id,
                anchor,
            },
            origin: ResumeOrigin::Session,
        });
        if self.conn == ConnState::Live && self.net.is_some() {
            self.request_workbench_sync(false);
        }
        self.resume_activate_ready_changed();
    }

    /// Whether a History row's resume request is still in flight or awaiting the
    /// authoritative workbench before navigation.
    pub fn history_resume_busy(&self, id: &str) -> bool {
        let selected = self.selected_project_id.as_deref();
        self.resume.in_flight.iter().any(|attempt| {
            attempt.is_history()
                && attempt.target.conversation_id == id
                && Some(attempt.target.visible_project.as_str()) == selected
        }) || self.resume.activations.iter().any(|pending| {
            pending.is_history()
                && pending.conversation_id() == id
                && Some(pending.target.visible_project.as_str()) == selected
        })
    }

    /// The latest History resume error, if any.
    pub fn history_resume_error(&self) -> Option<&str> {
        if self.context.history_open.is_some()
            && self.context.history_open != self.resume.history_error_id
        {
            return None;
        }
        self.resume.history_error.as_deref()
    }

    /// Clear the History resume error (for example when the user dismisses it).
    pub fn history_resume_clear_error(&mut self) {
        self.resume.history_error = None;
        self.resume.history_error_id = None;
    }

    /// A workbench snapshot was applied: navigate to accepted resumes whose
    /// session now exists and still belongs to the user's unchanged selection.
    pub fn resume_after_sync(&mut self) {
        let _ = self.resume_activate_ready_changed();
    }

    /// A dropped socket abandons in-flight reads/activations; nothing is replayed.
    pub fn resume_on_disconnect(&mut self) {
        self.resume.palette.active = false;
        self.resume.palette.pending.clear();
        self.resume.palette.debounce_due_at = None;
        self.resume.in_flight.clear();
        self.resume.activations.clear();
        self.resume.palette.source_states.clear();
        self.resume.palette.sources.clear();
    }

    fn resume_activate_ready_changed(&mut self) -> bool {
        let mut changed = false;
        let mut index = 0;
        while index < self.resume.activations.len() {
            let (session_id, visible, anchor, source_ok) = {
                let pending = &self.resume.activations[index];
                (
                    pending.session_id.clone(),
                    pending.target.visible_project.clone(),
                    pending.target.anchor.clone(),
                    pending
                        .target
                        .source
                        .as_ref()
                        .is_none_or(|source| self.resume_source_current(source)),
                )
            };
            if !source_ok || !self.resume_anchor_current(&anchor) {
                self.resume.activations.remove(index);
                changed = true;
                continue;
            }
            let ready = self
                .sessions
                .iter()
                .any(|session| session.id == session_id && session.project_id == visible);
            if ready {
                self.resume.activations.remove(index);
                self.select_session(&session_id);
                changed = true;
                continue;
            }
            index += 1;
        }
        changed
    }

    fn resume_clear_origin_error(&mut self, origin: &ResumeOrigin) {
        match origin {
            ResumeOrigin::History { .. } => {
                self.resume.history_error = None;
                self.resume.history_error_id = None;
            }
            ResumeOrigin::Palette => {
                self.resume.palette.submit_error = None;
                if self.resume.palette.active {
                    self.resume_update_palette_error();
                }
            }
            ResumeOrigin::Session => {}
        }
    }

    fn resume_on_palette_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) -> bool {
        let Some(meta) = self.resume.palette.pending.remove(id) else {
            return false;
        };
        let p = &self.resume.palette;
        if !p.active || meta.epoch != p.epoch {
            return true;
        }
        let context_stale = p.visible_project != self.selected_project_id
            || !self.resume_source_current(&meta.source);
        if context_stale {
            let desired = self.nav.palette.query.text.trim().to_owned();
            self.resume_palette_begin(desired.clone(), !desired.is_empty());
            return true;
        }
        let Some(index) = p.sources.iter().position(|source| source == &meta.source) else {
            return true;
        };
        match meta.kind {
            PaletteRequestKind::Recents { offset, append } => {
                let current = self
                    .resume
                    .palette
                    .source_states
                    .get(index)
                    .is_some_and(|state| {
                        if append {
                            state.recents_more_request.as_deref() == Some(id)
                        } else {
                            state.recents_request.as_deref() == Some(id)
                        }
                    });
                if !current {
                    return true;
                }
                if !ok {
                    let message = error
                        .filter(|message| !message.trim().is_empty())
                        .unwrap_or_else(|| "Could not load saved conversations.".into());
                    if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                        if append {
                            state.recents_more_request = None;
                        } else {
                            state.recents_request = None;
                            state.recents_loaded = true;
                        }
                        state.recents_error = Some(message);
                    }
                    self.resume_update_palette_error();
                    return true;
                }
                let Some(list) = result.and_then(|value| {
                    serde_json::from_value::<HistoryConversationList>(value).ok()
                }) else {
                    if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                        if append {
                            state.recents_more_request = None;
                        } else {
                            state.recents_request = None;
                            state.recents_loaded = true;
                        }
                        state.recents_error =
                            Some("Invalid response for saved conversations.".into());
                    }
                    self.resume_update_palette_error();
                    return true;
                };
                let raw = list.conversations.len();
                let filtered: Vec<HistoryConversation> = list
                    .conversations
                    .into_iter()
                    .filter(|conversation| self.resume_conversation_valid(conversation))
                    .collect();
                if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                    if append {
                        state.recents_more_request = None;
                        let known: std::collections::HashSet<String> =
                            state.recents.iter().map(|c| c.id.clone()).collect();
                        state
                            .recents
                            .extend(filtered.into_iter().filter(|c| !known.contains(&c.id)));
                        state.recents_offset = offset.saturating_add(raw);
                    } else {
                        state.recents_request = None;
                        state.recents = filtered;
                        state.recents_offset = raw;
                        state.recents_loaded = true;
                    }
                    state.recents_has_more = raw == PAGE;
                    state.recents_error = None;
                }
                self.resume_update_palette_error();
                true
            }
            PaletteRequestKind::Search { query } => {
                let valid = self
                    .resume
                    .palette
                    .source_states
                    .get(index)
                    .is_some_and(|state| {
                        state.search_request.as_deref() == Some(id)
                            && state.search_query.as_deref() == Some(query.as_str())
                    });
                if !valid {
                    return true;
                }
                let desired = self.nav.palette.query.text.trim().to_owned();
                if query != desired || self.resume.palette.applied_query != desired {
                    if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                        if state.search_request.as_deref() == Some(id) {
                            state.search_request = None;
                        }
                    }
                    return true;
                }
                if !ok {
                    let message = error
                        .filter(|message| !message.trim().is_empty())
                        .unwrap_or_else(|| "Could not search saved conversations.".into());
                    if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                        state.search_request = None;
                        state.search_query = Some(query);
                        state.search.clear();
                        state.search_loaded = true;
                        state.search_error = Some(message);
                    }
                    self.resume_update_palette_error();
                    return true;
                }
                let Some(list) = result.and_then(|value| {
                    serde_json::from_value::<HistoryConversationList>(value).ok()
                }) else {
                    if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                        state.search_request = None;
                        state.search_query = Some(query);
                        state.search.clear();
                        state.search_loaded = true;
                        state.search_error =
                            Some("Invalid response for conversation search.".into());
                    }
                    self.resume_update_palette_error();
                    return true;
                };
                let filtered: Vec<HistoryConversation> = list
                    .conversations
                    .into_iter()
                    .filter(|conversation| self.resume_conversation_valid(conversation))
                    .collect();
                if let Some(state) = self.resume.palette.source_states.get_mut(index) {
                    state.search_request = None;
                    state.search_query = Some(query);
                    state.search = filtered;
                    state.search_loaded = true;
                    state.search_error = None;
                }
                self.resume_update_palette_error();
                true
            }
        }
    }

    fn resume_on_go_reply(
        &mut self,
        request_id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) -> bool {
        let Some(position) = self
            .resume
            .in_flight
            .iter()
            .position(|attempt| attempt.request_id == request_id)
        else {
            return false;
        };
        let attempt = self.resume.in_flight.remove(position);
        let origin = attempt.origin;
        let target = attempt.target;
        if !self.resume_anchor_current(&target.anchor) {
            // The user moved on while the launch was being accepted. Refresh the
            // workbench so the new agent is available, but never steal focus.
            if self.conn == ConnState::Live && self.net.is_some() {
                self.request_workbench_sync(false);
            }
            return true;
        }
        if !ok {
            let message = error
                .filter(|message| !message.trim().is_empty())
                .unwrap_or_else(|| "Could not resume the conversation.".into());
            self.resume_record_error(&origin, message);
            if self.conn == ConnState::Live && self.net.is_some() {
                self.request_workbench_sync(false);
            }
            return true;
        }
        let Some(resumed) =
            result.and_then(|value| serde_json::from_value::<HistoryResumed>(value).ok())
        else {
            self.resume_record_error(
                &origin,
                "The server returned an invalid resume reply.".into(),
            );
            if self.conn == ConnState::Live && self.net.is_some() {
                self.request_workbench_sync(false);
            }
            return true;
        };
        if let Some(source) = target.source.as_ref() {
            if !self.resume_source_current(source) {
                let message = if source.host.is_some() {
                    format!(
                        "{} changed before the conversation resumed. Refresh and try again.",
                        source.label()
                    )
                } else {
                    "The project changed before the conversation resumed. Refresh and try again."
                        .into()
                };
                self.resume_record_error(&origin, message);
                if self.conn == ConnState::Live && self.net.is_some() {
                    self.request_workbench_sync(false);
                }
                return true;
            }
            if resume_host_of(&resumed.session_id) != source.host.as_deref() {
                self.resume_record_error(
                    &origin,
                    "The server resumed the conversation on a different host.".into(),
                );
                if self.conn == ConnState::Live && self.net.is_some() {
                    self.request_workbench_sync(false);
                }
                return true;
            }
        }
        self.resume_clear_origin_error(&origin);
        let session_id = resumed.session_id;
        self.resume.activations.push(PendingActivation {
            session_id,
            target,
            origin,
        });
        if self.conn == ConnState::Live && self.net.is_some() {
            self.request_workbench_sync(false);
        }
        self.resume_after_sync();
        true
    }

    /// Route a `NetEvent::RpcReply` whose id belongs to this module.
    pub fn resume_on_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) -> bool {
        let Some(rest) = id.strip_prefix(RESUME_REQUEST_PREFIX) else {
            return false;
        };
        if rest.starts_with("pal:") {
            return self.resume_on_palette_reply(id, ok, result, error);
        }
        if rest.starts_with("go:") {
            return self.resume_on_go_reply(id, ok, result, error);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::projects::ProjectKind;
    use rune::{Key, KeyEvent, Mods, TextEdit};
    use serde_json::json;

    use crate::net::NetClient;
    use crate::state::palette::PalettePage;
    use crate::state::types::{ProjectEntry, RemoteProjectEntry, SessionEntry};
    use crate::state::{ConnState, Tab};

    #[test]
    fn palette_resume_merges_hosts_filters_and_waits_for_sync_after_enter() {
        let mut app = AppState::live();
        app.attach_net(NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.projects = vec![ProjectEntry {
            id: "project_local".into(),
            name: "Local".into(),
            path: "/srv/local".into(),
            kind: ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: vec![RemoteProjectEntry {
                host: "desk".into(),
                host_id: Some("host_desk".into()),
                project_id: "desk:project_remote".into(),
            }],
            logo: None,
        }];
        app.selected_project_id = Some("project_local".into());
        app.peers.insert("desk".into(), "host_desk".into());
        app.sessions = vec![SessionEntry {
            id: "session_running".into(),
            project_id: "project_local".into(),
            title: "Running agent".into(),
            process_id: "process_running".into(),
            status: "running".into(),
            activity: "working".into(),
            harness: "codex".into(),
            model: None,
            host: None,
            status_label: None,
            asking: None,
            close_request: None,
            snooze: None,
            parent_id: None,
            native_agents: Vec::new(),
            activity_at: Some("2026-12-17T10:00:00Z".into()),
            goal: None,
        }];
        app.selected_session_id = Some("session_running".into());
        app.tab = Tab::Conversation;
        app.open_palette();
        app.palette_push(PalettePage::Conversations);
        app.resume_palette_open();
        let requests: Vec<(String, ResumeSource, PaletteRequestKind)> = app
            .resume
            .palette
            .pending
            .iter()
            .map(|(id, meta)| (id.clone(), meta.source.clone(), meta.kind.clone()))
            .collect();
        assert_eq!(requests.len(), 2, "one direct read per host");
        let local_id = requests
            .iter()
            .find(|(_, source, _)| source.host.is_none())
            .map(|(id, _, _)| id.clone())
            .expect("local request");
        let remote_id = requests
            .iter()
            .find(|(_, source, _)| source.host.as_deref() == Some("desk"))
            .map(|(id, _, _)| id.clone())
            .expect("remote request");

        assert!(app.resume_on_reply(
            &local_id,
            true,
            Some(json!({"conversations": [
                {"id": "conv_local", "provider": "codex", "providerConversationId": "native_local",
                 "title": "Local recent", "updatedAt": "2026-12-17T10:00:00Z", "messageCount": 2},
                {"id": "conv_running", "provider": "codex", "providerConversationId": "native_running",
                 "title": "Already running", "sessionId": "session_running",
                 "updatedAt": "2026-12-17T12:00:00Z", "messageCount": 2},
                {"id": "conv_missing", "provider": "codex", "title": "No native ID",
                 "updatedAt": "2026-12-17T12:00:00Z", "messageCount": 2},
                {"id": "conv_unknown", "provider": "mystery", "providerConversationId": "x",
                 "title": "Unknown provider", "updatedAt": "2026-12-17T12:00:00Z", "messageCount": 2}
            ]})),
            None
        ));
        assert!(app.resume_on_reply(
            &remote_id,
            true,
            Some(json!({"conversations": [
                {"id": "desk:conv_remote", "provider": "claude",
                 "providerConversationId": "native_remote", "title": "Remote recent",
                 "updatedAt": "2026-12-17T10:00:00Z", "messageCount": 4}
            ]})),
            None
        ));

        let rows = app.palette_visible();
        let conversations: Vec<&PaletteRow> = rows
            .iter()
            .filter(|row| matches!(row.action, PaletteAction::ResumeConversation(_)))
            .collect();
        assert_eq!(
            conversations
                .iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>(),
            ["Local recent", "Remote recent"],
            "missing native IDs, unsupported providers and live sessions are filtered; ties prefer the active host"
        );
        assert!(
            conversations[0]
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains("This computer") && hint.contains("Codex"))
        );
        assert!(
            conversations[1]
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains("desk") && hint.contains("Claude Code"))
        );

        // Host filter choices from the page row.
        let filter_row = rows
            .iter()
            .position(|row| matches!(row.action, PaletteAction::OpenConversationHosts))
            .expect("host filter row with two hosts");
        app.palette_run_index(filter_row);
        assert_eq!(app.nav.palette.page(), &PalettePage::ConversationHosts);
        let hosts = app.palette_visible();
        let desk = hosts
            .iter()
            .position(|row| row.label == "desk" && row.current == false)
            .expect("desk host choice");
        app.palette_run_index(desk);
        assert_eq!(app.nav.palette.page(), &PalettePage::Conversations);
        let filtered = app
            .palette_visible()
            .iter()
            .filter(|row| matches!(row.action, PaletteAction::ResumeConversation(_)))
            .count();
        assert_eq!(filtered, 1);
        let rows = app.palette_visible();
        let remote = rows
            .iter()
            .position(|row| {
                matches!(&row.action, PaletteAction::ResumeConversation(id) if id == "desk:conv_remote")
            })
            .expect("filtered remote row");
        app.nav.palette.highlighted = remote;
        assert!(app.palette_key(&KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        }));
        assert!(
            !app.nav.palette.open,
            "Enter closes the palette after submitting"
        );
        assert_eq!(app.resume.in_flight.len(), 1);
        let attempt = app.resume.in_flight[0].clone();
        assert_eq!(
            attempt
                .target
                .source
                .as_ref()
                .map(|source| source.project.as_str()),
            Some("desk:project_remote")
        );
        assert_eq!(attempt.target.conversation_id, "desk:conv_remote");
        // Repeated activation cannot submit twice.
        assert!(!app.resume_from_palette(
            &format!("history:resume:desk:project_remote:desk:conv_remote"),
            "desk:conv_remote"
        ));
        assert_eq!(app.resume.in_flight.len(), 1);

        // The reply arrives before the workbench carries the new session.
        assert!(app.resume_on_reply(
            &attempt.request_id,
            true,
            Some(json!({
                "session_id": "desk:session_new",
                "process_id": "desk:process_new",
                "harness": "claude",
                "name": "Remote recent",
                "replaced_process_id": null
            })),
            None
        ));
        assert_eq!(app.selected_session_id.as_deref(), Some("session_running"));
        assert_eq!(app.resume.activations.len(), 1);
        app.sessions.push(SessionEntry {
            id: "desk:session_new".into(),
            project_id: "project_local".into(),
            title: "Remote recent".into(),
            process_id: "desk:process_new".into(),
            status: "running".into(),
            activity: "idle".into(),
            harness: "claude".into(),
            model: None,
            host: Some("desk".into()),
            status_label: None,
            asking: None,
            close_request: None,
            snooze: None,
            parent_id: None,
            native_agents: Vec::new(),
            activity_at: Some("2026-12-17T10:00:00Z".into()),
            goal: None,
        });
        app.resume_after_sync();
        assert_eq!(app.selected_session_id.as_deref(), Some("desk:session_new"));
        assert_eq!(app.tab, Tab::Conversation);
        assert!(app.resume.activations.is_empty());

        // A workbench update can automatically select the first session while
        // the user is still in History. Exercise both reply orders.
        for reply_first in [true, false] {
            app.tab = Tab::ProjectPages;
            app.context.page = ProjectPageKind::History;
            app.selected_session_id = None;
            let sessions = std::mem::take(&mut app.sessions);
            app.resume_from_history("conv_local");
            let id = app.resume.in_flight[0].request_id.clone();
            let reply = json!({"session_id":"session_running"});
            if reply_first {
                app.resume_on_reply(&id, true, Some(reply.clone()), None);
            }
            app.sessions = sessions;
            app.switch_session(Some("session_running".into()));
            app.resume_after_sync();
            if !reply_first {
                app.resume_on_reply(&id, true, Some(reply), None);
            }
            assert_eq!(app.tab, Tab::Conversation);
            assert!(app.resume.activations.is_empty());
        }
    }

    #[test]
    fn palette_resume_paginates_debounces_search_keeps_partial_results_and_guards_history() {
        let mut app = AppState::live();
        app.attach_net(NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.projects = vec![ProjectEntry {
            id: "project_local".into(),
            name: "Local".into(),
            path: "/srv/local".into(),
            kind: ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: vec![RemoteProjectEntry {
                host: "desk".into(),
                host_id: Some("host_desk".into()),
                project_id: "desk:project_remote".into(),
            }],
            logo: None,
        }];
        app.selected_project_id = Some("project_local".into());
        app.peers.insert("desk".into(), "host_desk".into());
        app.open_palette();
        app.palette_push(PalettePage::Conversations);
        app.resume_palette_open();
        let requests: Vec<(String, ResumeSource, PaletteRequestKind)> = app
            .resume
            .palette
            .pending
            .iter()
            .map(|(id, meta)| (id.clone(), meta.source.clone(), meta.kind.clone()))
            .collect();
        let local_id = requests
            .iter()
            .find(|(_, source, _)| source.host.is_none())
            .map(|(id, _, _)| id.clone())
            .expect("local request");
        let remote_id = requests
            .iter()
            .find(|(_, source, _)| source.host.as_deref() == Some("desk"))
            .map(|(id, _, _)| id.clone())
            .expect("remote request");
        let local_page: Vec<Value> = (0..PAGE)
            .map(|index| {
                json!({
                    "id": format!("conv_l{index}"),
                    "provider": "codex",
                    "providerConversationId": format!("native_l{index}"),
                    "title": format!("Local {index}"),
                    "updatedAt": "2026-12-17T10:00:00Z",
                    "messageCount": 1
                })
            })
            .collect();
        assert!(app.resume_on_reply(
            &local_id,
            true,
            Some(json!({"conversations": local_page})),
            None
        ));
        assert!(app.resume_on_reply(
            &remote_id,
            true,
            Some(json!({"conversations": [{
                "id": "desk:conv_remote", "provider": "claude",
                "providerConversationId": "native_remote", "title": "Remote 0",
                "updatedAt": "2026-12-17T11:00:00Z", "messageCount": 1
            }]})),
            None
        ));
        let load_more = app
            .palette_visible()
            .into_iter()
            .position(|row| matches!(row.action, PaletteAction::LoadMoreConversations))
            .expect("local source still has another page");
        app.palette_run_index(load_more);
        assert!(app.nav.palette.open, "Load more keeps the palette open");
        let more: Vec<(String, PaletteRequestKind)> = app
            .resume
            .palette
            .pending
            .iter()
            .map(|(id, meta)| (id.clone(), meta.kind.clone()))
            .collect();
        assert_eq!(more.len(), 1, "only the host with more results is asked");
        assert!(matches!(
            &more[0].1,
            PaletteRequestKind::Recents {
                offset: 30,
                append: true
            }
        ));
        assert!(app.resume_on_reply(
            &more[0].0,
            true,
            Some(json!({"conversations": [{
                "id": "conv_l30", "provider": "codex",
                "providerConversationId": "native_l30", "title": "Local 30",
                "updatedAt": "2026-12-17T09:00:00Z", "messageCount": 1
            }]})),
            None
        ));
        assert!(
            app.palette_visible()
                .iter()
                .any(|row| row.label == "Local 30")
        );

        // Typing is debounced, then searches each host directly.
        app.nav.palette.query = TextEdit::new("needle");
        app.palette_query_changed();
        let mut tx = rune::Tx::default();
        assert!(app.resume_poll(0.0, &mut tx));
        assert!(!app.resume_poll(0.1, &mut tx));
        assert_eq!(
            app.resume.palette.pending.len(),
            0,
            "no request during debounce"
        );
        assert!(app.resume_poll(0.2, &mut tx));
        let searches: Vec<(String, ResumeSource, PaletteRequestKind)> = app
            .resume
            .palette
            .pending
            .iter()
            .map(|(id, meta)| (id.clone(), meta.source.clone(), meta.kind.clone()))
            .collect();
        assert_eq!(searches.len(), 2, "both hosts searched directly");
        assert!(
            searches
                .iter()
                .all(|(_, _, kind)| matches!(kind, PaletteRequestKind::Search { query } if query.as_str() == "needle"))
        );
        let local_search = searches
            .iter()
            .find(|(_, source, _)| source.host.is_none())
            .map(|(id, _, _)| id.clone())
            .unwrap();
        let remote_search = searches
            .iter()
            .find(|(_, source, _)| source.host.as_deref() == Some("desk"))
            .map(|(id, _, _)| id.clone())
            .unwrap();
        assert!(app.resume_on_reply(&local_search, false, None, Some("host down".into())));
        assert!(app.resume_on_reply(
            &remote_search,
            true,
            Some(json!({"conversations": [{
                "id": "desk:conv_hit", "provider": "claude",
                "providerConversationId": "native_hit", "title": "Body match",
                "updatedAt": "2026-12-17T10:00:00Z", "messageCount": 3,
                "match": { "preview": "the needle appears in the body" }
            }]})),
            None
        ));
        let rows = app.palette_visible();
        assert!(rows.iter().any(|row| {
            matches!(&row.action, PaletteAction::ResumeConversation(id) if id == "desk:conv_hit")
        }));
        assert!(rows.iter().any(|row| {
            matches!(&row.action, PaletteAction::RetryConversations(project) if project == "project_local")
                && row.hint.as_deref() == Some("host down")
        }));
        assert!(app
            .nav
            .palette
            .error
            .as_deref()
            .is_some_and(|error| error.contains("host down") && error.contains("This computer")));

        // A reply for an older query cannot overwrite the newly typed query.
        app.nav.palette.query = TextEdit::new("old");
        app.palette_query_changed();
        assert!(app.resume_poll(0.3, &mut tx));
        assert!(app.resume_poll(0.5, &mut tx));
        let old_search = app
            .resume
            .palette
            .pending
            .iter()
            .find(|(_, meta)| {
                meta.source.host.as_deref() == Some("desk")
                    && matches!(&meta.kind, PaletteRequestKind::Search { query } if query.as_str() == "old")
            })
            .map(|(id, _)| id.clone())
            .expect("old search sent");
        app.nav.palette.query = TextEdit::new("newer");
        app.palette_query_changed();
        assert!(app.resume_on_reply(
            &old_search,
            true,
            Some(json!({"conversations": [{
                "id": "desk:conv_stale", "provider": "claude",
                "providerConversationId": "native_stale", "title": "Stale hit",
                "updatedAt": "2026-12-17T10:00:00Z", "messageCount": 1
            }]})),
            None
        ));
        assert!(
            !app.palette_visible()
                .iter()
                .any(|row| row.label == "Stale hit")
        );

        // History uses the same submission once, rejects stale selections and clears busy on error.
        app.resume_from_history("other:conv");
        assert!(
            app.history_resume_error()
                .is_some_and(|error| error.contains("another project"))
        );
        assert!(!app.history_resume_busy("other:conv"));
        app.history_resume_clear_error();
        let before = app.resume.in_flight.len();
        app.resume_from_history("desk:conv_remote");
        assert_eq!(app.resume.in_flight.len(), before + 1);
        assert!(app.history_resume_busy("desk:conv_remote"));
        app.resume_from_history("desk:conv_remote");
        assert_eq!(
            app.resume.in_flight.len(),
            before + 1,
            "repeated click sends once"
        );
        let history_id = app.resume.in_flight.last().unwrap().request_id.clone();
        assert!(app.resume_on_reply(&history_id, false, None, Some("already running".into())));
        assert!(
            app.history_resume_error()
                .is_some_and(|error| error.contains("already running"))
        );
        assert!(!app.history_resume_busy("desk:conv_remote"));
    }
}
