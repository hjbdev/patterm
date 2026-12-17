//! Shared saved-conversation history data and helpers.
//!
//! Palette recents/search, the History page's multi-host list/search, and
//! `/resume`'s picker all read the same `GET /api/projects/{id}/history`
//! endpoints. This module owns the DTOs, source fan-out/merge helpers, query
//! paths, and the one resumability check (provider, native id, project, live
//! session) so those views cannot drift apart.

use std::collections::HashSet;

use patterm_protocol::harnesses::HarnessId;
use serde::Deserialize;
use serde_json::Value;

use super::context::{MONTHS, civil_from_days, iso_days, short_time, weekday};
use super::{AppState, ConnState, url_encode_component};

/// Search debounce shared by palette history, the History page, and `/resume`.
pub(super) const HISTORY_SEARCH_DEBOUNCE_SECS: f64 = 0.18;

/// One history conversation, as `GET /api/projects/{id}/history` and
/// `/history/search` return it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryEntry {
    pub id: String,
    pub provider: String,
    pub provider_conversation_id: Option<String>,
    pub title: Option<String>,
    pub native_title: Option<String>,
    pub cwd: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub imported_at: Option<String>,
    pub session_closed_at: Option<String>,
    pub message_count: i64,
    pub status: String,
    pub session_id: Option<String>,
    /// The project it belongs to, qualified on another host.
    pub project_id: Option<String>,
    pub process_id: Option<String>,
    /// Search hit metadata from `GET /api/projects/{id}/history/search`.
    #[serde(rename = "match")]
    pub matched: Option<HistoryMatch>,
    pub root: Option<HistoryRoot>,
    pub thread_role: Option<String>,
    /// The paired host this row was read from; absent for this host's records.
    #[serde(skip)]
    pub host: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryMatch {
    pub message_id: Option<String>,
    pub preview: Option<String>,
    /// Found by semantic search alone.
    pub semantic: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct HistoryRoot {
    pub id: String,
    pub title: Option<String>,
}

/// The conversation list reply shared by every history read.
#[derive(Default, Deserialize)]
pub struct HistoryList {
    #[serde(default)]
    pub conversations: Vec<HistoryEntry>,
}

impl HistoryList {
    pub fn parse(value: Value) -> Option<Vec<HistoryEntry>> {
        serde_json::from_value::<Self>(value)
            .ok()
            .map(|list| list.conversations)
    }
}

#[derive(Deserialize)]
pub struct HistoryResumed {
    pub session_id: String,
}

impl HistoryResumed {
    pub fn parse(value: Value) -> Option<Self> {
        serde_json::from_value(value).ok()
    }
}

/// The history providers the filter offers, in the server's order.
pub const HISTORY_PROVIDERS: [(&str, &str); 4] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("opencode", "OpenCode"),
    ("agy", "Antigravity"),
];

impl HistoryEntry {
    /// The matched passage excerpt, when this is a search hit.
    pub fn preview(&self) -> Option<&str> {
        self.matched
            .as_ref()
            .and_then(|matched| matched.preview.as_deref())
            .filter(|preview| !preview.trim().is_empty())
    }

    pub fn is_semantic(&self) -> bool {
        self.matched
            .as_ref()
            .is_some_and(|matched| matched.semantic == Some(true))
    }

    /// The host name shown beside a paired host's result.
    pub fn host_label(&self) -> Option<&str> {
        self.host.as_deref().filter(|host| !host.is_empty())
    }

    pub fn display_title(&self) -> String {
        let raw = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .or_else(|| {
                self.native_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
            })
            .unwrap_or("Untitled conversation");
        super::video_notes::title(raw).unwrap_or_else(|| raw.to_owned())
    }

    /// `/resume`'s row label, which falls back to the native id before "Untitled".
    pub fn label(&self) -> String {
        let raw = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .or_else(|| {
                self.native_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
            })
            .or_else(|| {
                self.provider_conversation_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
            })
            .unwrap_or("Untitled conversation");
        super::video_notes::title(raw).unwrap_or_else(|| raw.to_owned())
    }

    /// `/resume`'s meta line: last activity or closing, then the count and directory.
    pub fn describe(&self) -> String {
        let count = format!(
            "{} {}",
            self.message_count,
            if self.message_count == 1 {
                "message"
            } else {
                "messages"
            }
        );
        let active = self
            .updated_at
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                self.imported_at
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or("");
        let closed = self
            .session_closed_at
            .as_deref()
            .filter(|value| !value.trim().is_empty());
        let at = |value: Option<&str>| {
            value
                .and_then(super::routines::parse_iso)
                .unwrap_or(i64::MIN)
        };
        let when = match closed {
            Some(closed) if at(Some(closed)) > at(Some(active)) => {
                format!("closed {}", short_time(closed))
            }
            _ => short_time(active),
        };
        [when, count, self.cwd.clone().unwrap_or_default()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }

    pub fn when(&self) -> String {
        short_time(self.time())
    }

    /// When it was last active (`threadTime`).
    pub fn time(&self) -> &str {
        self.updated_at
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                self.started_at
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or("")
    }

    /// The row's corner time against `today` (`shortTime` in `historyFamilies.ts`): the clock
    /// today, the weekday this week, then the date.
    pub fn corner_time(&self, today: i64) -> String {
        let iso = self.time();
        let Some(day) = iso_days(iso) else {
            return String::new();
        };
        if day >= today {
            return super::routines::parse_iso(iso)
                .map(|t| {
                    super::routines::format_iso(t + super::routines::local_offset_at(t))[11..16]
                        .to_owned()
                })
                .unwrap_or_default();
        }
        if day >= today - 6 {
            return weekday(day)[..3].to_owned();
        }
        let (_, m, d) = civil_from_days(day);
        format!("{d} {}", MONTHS[(m - 1).clamp(0, 11) as usize])
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// The provider and native-id check shared by every resume surface.
pub(super) fn resumable_entry_base(entry: &HistoryEntry) -> bool {
    !entry.id.trim().is_empty()
        && HarnessId::parse(entry.provider.trim()).is_some()
        && non_empty(entry.provider_conversation_id.as_deref()).is_some()
}

pub(super) fn history_project_allowed(
    entry: &HistoryEntry,
    selected_project: Option<&str>,
    source_project: Option<&str>,
) -> bool {
    match entry.project_id.as_deref() {
        Some(row) => {
            selected_project.is_some_and(|selected| row == selected)
                || source_project.is_some_and(|source| row == source)
        }
        None => true,
    }
}

pub(super) fn history_provider_matches(entry: &HistoryEntry, provider: Option<&str>) -> bool {
    provider.is_none_or(|provider| entry.provider.trim() == provider.trim())
}

/// Server-compatible activity time: max(coalesce(updated_at, imported_at),
/// session_closed_at), falling back to started_at for history-only rows.
pub(super) fn history_activity_at(entry: &HistoryEntry) -> Option<i64> {
    let active = non_empty(entry.updated_at.as_deref())
        .or_else(|| non_empty(entry.imported_at.as_deref()))
        .and_then(super::routines::parse_iso);
    let closed = non_empty(entry.session_closed_at.as_deref()).and_then(super::routines::parse_iso);
    match (active, closed) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => non_empty(entry.started_at.as_deref()).and_then(super::routines::parse_iso),
    }
}

pub(super) fn history_activity_when(entry: &HistoryEntry) -> Option<String> {
    let active =
        non_empty(entry.updated_at.as_deref()).or_else(|| non_empty(entry.imported_at.as_deref()));
    let closed = non_empty(entry.session_closed_at.as_deref());
    let at = |value: Option<&str>| {
        value
            .and_then(super::routines::parse_iso)
            .unwrap_or(i64::MIN)
    };
    match (active, closed) {
        (Some(a), Some(b)) if at(Some(b)) > at(Some(a)) => Some(b.to_owned()),
        (Some(a), _) => Some(a.to_owned()),
        (None, Some(b)) => Some(b.to_owned()),
        (None, None) => non_empty(entry.started_at.as_deref()).map(str::to_owned),
    }
}

/// Palette's hint preview: control markers removed and whitespace collapsed.
pub(super) fn history_clean_preview(entry: &HistoryEntry) -> Option<String> {
    let preview = entry.matched.as_ref()?.preview.as_deref()?;
    let cleaned = preview
        .replace(['\u{2}', '\u{3}'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!cleaned.is_empty()).then_some(cleaned)
}

pub(super) fn history_local_matches(
    source_label: Option<&str>,
    entry: &HistoryEntry,
    query: &str,
) -> bool {
    let q = query.to_lowercase();
    let contains = |value: &str| value.to_lowercase().contains(&q);
    contains(&entry.display_title())
        || contains(&entry.provider)
        || contains(super::palette::harness_label(&entry.provider))
        || source_label.is_some_and(contains)
        || entry.host.as_deref().is_some_and(contains)
        || entry.cwd.as_deref().is_some_and(contains)
        || entry
            .matched
            .as_ref()
            .and_then(|matched| matched.preview.as_deref())
            .is_some_and(contains)
}

/// One paired-host source: the selected project or a linked project on a
/// paired host, with the peer identity pinned when the source was captured.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HistorySource {
    /// The project whose page/palette opened the picker or History page.
    pub visible_project: String,
    /// The project read from (and posted to): qualified for a paired host.
    pub project: String,
    /// The paired host's display name, absent for this host.
    pub host: Option<String>,
    /// The paired host's permanent id, pinned when the source was captured.
    pub host_id: Option<String>,
}

impl HistorySource {
    pub fn label(&self) -> String {
        self.host.clone().unwrap_or_else(|| "This computer".into())
    }

    pub fn is_local(&self) -> bool {
        self.host.is_none()
    }

    pub fn signature(&self) -> String {
        format!(
            "{}@{}",
            self.project,
            self.host_id.as_deref().unwrap_or_default()
        )
    }
}

pub(super) fn history_host_of(id: &str) -> Option<&str> {
    id.split_once(':')
        .map(|(host, _)| host)
        .filter(|host| !host.is_empty())
}

/// One merged row with the source index it came from.
#[derive(Clone, Debug)]
pub(super) struct SourcedHistoryEntry {
    pub source_index: usize,
    pub entry: HistoryEntry,
}

/// Newest activity first across sources; ties keep source order (active host
/// first), then each source's order, then row id. Duplicate ids collapse.
pub(super) fn merge_history_recents(
    lists: &[(usize, &[HistoryEntry])],
) -> Vec<SourcedHistoryEntry> {
    let mut items: Vec<(i64, usize, usize, HistoryEntry)> = Vec::new();
    for &(source_index, list) in lists {
        for (order, entry) in list.iter().enumerate() {
            items.push((
                history_activity_at(entry).unwrap_or(i64::MIN),
                source_index,
                order,
                entry.clone(),
            ));
        }
    }
    items.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.id.cmp(&b.3.id))
    });
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter_map(|(_, source_index, _, entry)| {
            seen.insert(entry.id.clone())
                .then_some(SourcedHistoryEntry {
                    source_index,
                    entry,
                })
        })
        .collect()
}

/// Each host's relevance order stays intact; numeric scores from different
/// machines are never compared, so results interleave rank by rank in source
/// order. Duplicate ids collapse.
pub(super) fn merge_history_search(lists: &[(usize, &[HistoryEntry])]) -> Vec<SourcedHistoryEntry> {
    let max = lists.iter().map(|(_, list)| list.len()).max().unwrap_or(0);
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for rank in 0..max {
        for &(source_index, list) in lists {
            if let Some(entry) = list.get(rank)
                && seen.insert(entry.id.clone())
            {
                rows.push(SourcedHistoryEntry {
                    source_index,
                    entry: entry.clone(),
                });
            }
        }
    }
    rows
}

/// Query parameters and path builders shared by every history read.
#[derive(Clone, Debug)]
pub(super) struct HistoryRead {
    pub limit: usize,
    pub offset: usize,
    pub provider: Option<String>,
    pub resumable: bool,
    pub include_duplicates: Option<bool>,
    pub include_approval_reviews: Option<bool>,
}

impl HistoryRead {
    pub fn list(limit: usize, offset: usize) -> Self {
        Self {
            limit,
            offset,
            provider: None,
            resumable: false,
            include_duplicates: None,
            include_approval_reviews: None,
        }
    }

    pub fn search(limit: usize) -> Self {
        Self {
            offset: 0,
            ..Self::list(limit, 0)
        }
    }

    pub fn provider(mut self, provider: Option<&str>) -> Self {
        self.provider = provider.map(str::to_owned);
        self
    }

    pub fn resumable(mut self) -> Self {
        self.resumable = true;
        self
    }

    pub fn search_options(mut self, include_duplicates: bool, include_reviews: bool) -> Self {
        self.include_duplicates = Some(include_duplicates);
        self.include_approval_reviews = Some(include_reviews);
        self
    }

    pub fn list_path(&self, project: &str) -> String {
        let mut params = Vec::new();
        if self.resumable {
            params.push("resumable=true".to_owned());
        }
        if let Some(provider) = &self.provider {
            params.push(format!("provider={}", url_encode_component(provider)));
        }
        params.push(format!("limit={}", self.limit));
        params.push(format!("offset={}", self.offset));
        format!(
            "/api/projects/{}/history?{}",
            url_encode_component(project),
            params.join("&")
        )
    }

    pub fn search_path(&self, project: &str, query: &str) -> String {
        let mut params = vec![format!("query={}", url_encode_component(query))];
        if let Some(include_duplicates) = self.include_duplicates {
            params.push(format!("include_duplicates={include_duplicates}"));
        }
        if let Some(include_reviews) = self.include_approval_reviews {
            params.push(format!("include_approval_reviews={include_reviews}"));
        }
        if let Some(provider) = &self.provider {
            params.push(format!("provider={}", url_encode_component(provider)));
        }
        if self.resumable {
            params.push("resumable=true".to_owned());
        }
        params.push(format!("limit={}", self.limit));
        format!(
            "/api/projects/{}/history/search?{}",
            url_encode_component(project),
            params.join("&")
        )
    }
}

impl AppState {
    fn history_source_projects_for(&self, visible: &str) -> Vec<String> {
        let mut projects = if self.selected_project_id.as_deref() == Some(visible) {
            self.history_projects()
        } else {
            Vec::new()
        };
        if projects.is_empty() {
            projects.push(visible.to_owned());
        }
        projects
    }

    fn history_sources_for(&self, visible: &str) -> Vec<HistorySource> {
        let mut sources = Vec::new();
        for project in self.history_source_projects_for(visible) {
            if sources
                .iter()
                .any(|source: &HistorySource| source.project == project)
            {
                continue;
            }
            let host = history_host_of(&project).map(str::to_owned);
            let host_id = host
                .as_deref()
                .and_then(|name| self.peers.get(name).cloned());
            sources.push(HistorySource {
                visible_project: visible.to_owned(),
                project,
                host,
                host_id,
            });
        }
        sources
    }

    /// One source per linked project, or just the owning peer on a standalone
    /// project, with peer identity pinned from the workbench.
    pub(super) fn current_history_sources(&self) -> Vec<HistorySource> {
        let Some(visible) = self.selected_project_id.as_deref() else {
            return Vec::new();
        };
        self.history_sources_for(visible)
    }

    /// Whether a captured host name still names the permanent peer id it was
    /// captured with; local sources have no peer id.
    pub(super) fn history_peer_matches(&self, host: Option<&str>, host_id: Option<&str>) -> bool {
        match host {
            Some(host) => self.peers.get(host).map(String::as_str) == host_id,
            None => host_id.is_none(),
        }
    }

    pub(super) fn history_source_current(&self, source: &HistorySource) -> bool {
        if self.selected_project_id.as_deref() != Some(source.visible_project.as_str()) {
            return false;
        }
        self.history_peer_matches(source.host.as_deref(), source.host_id.as_deref())
            && self
                .history_sources_for(&source.visible_project)
                .iter()
                .any(|current| current.project == source.project)
    }

    pub(super) fn history_source_signature(&self) -> String {
        self.current_history_sources()
            .iter()
            .map(HistorySource::signature)
            .collect::<Vec<_>>()
            .join("|")
    }

    fn history_entry_live(&self, entry: &HistoryEntry, project: Option<&str>) -> bool {
        if entry.session_id.as_deref().is_some_and(|id| {
            self.sessions.iter().any(|session| {
                session.id == id && !super::conversation::session_ended(&session.status)
            })
        }) {
            return true;
        }
        // The imported row can still point to the previous Patterm session.
        // Match the native conversation only on the owning host and harness.
        let Some(native) = entry.provider_conversation_id.as_deref() else {
            return false;
        };
        let host = entry
            .host
            .as_deref()
            .or_else(|| project.and_then(history_host_of));
        self.held_workbench.as_ref().is_some_and(|held| {
            held.snapshot
                .projects
                .iter()
                .flat_map(|p| &p.project_sessions)
                .any(|s| {
                    s.host.as_deref() == host
                        && s.harness.as_deref() == Some(entry.provider.as_str())
                        && s.resume_id.as_deref() == Some(native)
                        && s.exited_at.is_none()
                        && s.process_status.as_deref() == Some("running")
                })
        })
    }

    /// The single resumability filter used when listing candidates for resume:
    /// supported provider, native id, owning project/source, optional provider
    /// filter, and not already owned by a running session (detached in Demo).
    pub(super) fn resume_entry_ready(
        &self,
        entry: &HistoryEntry,
        selected_project: Option<&str>,
        source_project: Option<&str>,
        provider_filter: Option<&str>,
    ) -> bool {
        history_provider_matches(entry, provider_filter)
            && resumable_entry_base(entry)
            && history_project_allowed(entry, selected_project, source_project)
            && (self.conn == ConnState::Demo
                || !self.history_entry_live(entry, source_project.or(selected_project)))
    }

    /// Shared check for the History page's Resume action. Reads live state each
    /// time so a workbench change cannot leave a stale flag in a row.
    pub fn history_entry_resumable(&self, entry: &HistoryEntry) -> bool {
        let source_project = entry.project_id.as_deref().filter(|project| {
            self.current_history_sources()
                .iter()
                .any(|source| source.project == *project)
        });
        self.resume_entry_ready(
            entry,
            self.selected_project_id.as_deref(),
            source_project,
            None,
        )
    }

    /// Qualify a paired host's bare row ids and remember where it was read.
    pub(super) fn attach_history_source(entry: &mut HistoryEntry, host: Option<&str>) {
        if let Some(host) = host {
            if !entry.id.contains(':') {
                entry.id = format!("{host}:{}", entry.id);
            }
            if let Some(root) = &mut entry.root
                && !root.id.is_empty()
                && !root.id.contains(':')
            {
                root.id = format!("{host}:{}", root.id);
            }
        }
        entry.host = host.map(str::to_owned);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str, updated: Option<&str>, closed: Option<&str>) -> HistoryEntry {
        HistoryEntry {
            id: id.into(),
            provider: "codex".into(),
            provider_conversation_id: Some(format!("native_{id}")),
            updated_at: updated.map(str::to_owned),
            session_closed_at: closed.map(str::to_owned),
            ..HistoryEntry::default()
        }
    }

    #[test]
    fn merged_recents_order_by_activity_and_ties_by_source() {
        let local = vec![
            entry("local_old", Some("2026-12-17T09:00:00Z"), None),
            entry("local_tie", Some("2026-12-17T10:00:00Z"), None),
            entry(
                "local_closed",
                Some("2026-12-17T09:00:00Z"),
                Some("2026-12-17T11:00:00Z"),
            ),
        ];
        let remote = vec![
            entry("remote_tie", Some("2026-12-17T10:00:00Z"), None),
            entry("remote_new", Some("2026-12-17T12:00:00Z"), None),
        ];
        let merged = merge_history_recents(&[(0, &local), (1, &remote)]);
        let ids: Vec<&str> = merged.iter().map(|row| row.entry.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "remote_new",
                "local_closed",
                "local_tie",
                "remote_tie",
                "local_old"
            ]
        );
        let sources: Vec<usize> = merged.iter().map(|row| row.source_index).collect();
        assert_eq!(sources, [1, 0, 0, 1, 0]);
    }

    #[test]
    fn search_merge_interleaves_hosts_and_dedups() {
        let local = vec![
            entry("local_1", None, None),
            entry("shared", None, None),
            entry("local_3", None, None),
        ];
        let remote = vec![entry("remote_1", None, None), entry("shared", None, None)];
        let merged = merge_history_search(&[(0, &local), (1, &remote)]);
        let ids: Vec<&str> = merged.iter().map(|row| row.entry.id.as_str()).collect();
        assert_eq!(ids, ["local_1", "remote_1", "shared", "local_3"]);
        assert_eq!(
            merged
                .iter()
                .map(|row| row.source_index)
                .collect::<Vec<_>>(),
            [0, 1, 0, 0]
        );
    }

    #[test]
    fn history_read_builds_encoded_list_and_search_paths() {
        let list = HistoryRead::list(30, 60).resumable();
        assert_eq!(
            list.list_path("desk:project remote"),
            "/api/projects/desk%3Aproject%20remote/history?resumable=true&limit=30&offset=60"
        );
        let search = HistoryRead::search(40)
            .provider(Some("codex"))
            .search_options(false, true);
        assert_eq!(
            search.search_path("p", "deploy now"),
            "/api/projects/p/history/search?query=deploy%20now&include_duplicates=false&include_approval_reviews=true&provider=codex&limit=40"
        );
    }

    #[test]
    fn shared_dto_parses_legacy_and_new_fields_and_semantic_preview() {
        let rows = HistoryList::parse(json!({"conversations": [{
            "id": "conv",
            "provider": "agy",
            "providerConversationId": "native",
            "importedAt": "2026-12-17T09:00:00Z",
            "sessionClosedAt": "2026-12-17T10:00:00Z",
            "projectId": "desk:project_remote",
            "root": {"id": "root", "title": "Root"},
            "match": {"preview": "needle", "semantic": true}
        }]}))
        .unwrap();
        let row = &rows[0];
        assert_eq!(row.provider, "agy");
        assert_eq!(row.provider_conversation_id.as_deref(), Some("native"));
        assert_eq!(row.imported_at.as_deref(), Some("2026-12-17T09:00:00Z"));
        assert_eq!(
            row.session_closed_at.as_deref(),
            Some("2026-12-17T10:00:00Z")
        );
        assert!(row.is_semantic());
        assert_eq!(row.preview(), Some("needle"));
        assert!(resumable_entry_base(row));
        assert!(history_project_allowed(
            row,
            Some("desk:project_remote"),
            None
        ));
        assert!(!history_project_allowed(row, Some("other"), None));
        assert!(history_project_allowed(
            row,
            Some("local"),
            Some("desk:project_remote")
        ));
    }
}
