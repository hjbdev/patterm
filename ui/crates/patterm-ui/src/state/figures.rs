//! Sandboxed HTML figures (`html_render`) and MCP Apps in transcripts:
//! resolving content-addressed HTML documents and MCP App snapshots, syncing
//! inline/fullscreen overlays across Web (WASM iframe), Desktop (lazy CEF 158
//! OSR sidecar), and Android (hardened `WebMessagePort` WebView), and staging
//! `patterm.answer` / `ui/message` requests for explicit host confirmation.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use patterm_protocol::figures::{RenderedHtmlFigure, StoredMcpAppFigure};
use serde_json::Value;

use super::hosts::on_host;
use super::types::{ChatRow, FigureKind};
use super::{AppState, ConnState, Tab};
use crate::mcp_app_android::{self, AndroidAppEvent, AndroidAppSlot};
use crate::mcp_app_desktop::{self, DesktopAppEvent};
use crate::mcp_app_web::{self, WebAppSlot, WebSlotPayload};
use crate::net::NetCommand;

const DEFAULT_HTML_HEIGHT: f32 = 320.0;
const MIN_HTML_HEIGHT: f32 = 120.0;
const MAX_HTML_HEIGHT: f32 = 1600.0;

#[derive(Clone, Debug)]
pub(crate) enum FigureDef {
    Html { sha256: String },
    McpApp { sha256: String },
}

/// What a transcript card renders for one HTML figure reference.
pub(crate) enum HtmlFigureCardData {
    Loading,
    Error(String),
    Ready(Rc<RenderedHtmlFigure>),
}

/// What a transcript card renders for one MCP App figure reference.
pub(crate) enum McpAppCardData {
    Loading,
    Error(String),
    Ready(Rc<StoredMcpAppFigure>),
}

/// Unified slot payload shared by Web WASM, Desktop CEF OSR, and Android WebView.
#[derive(Clone)]
pub(crate) enum HtmlOverlayKind {
    McpApp(Rc<StoredMcpAppFigure>),
    HtmlFigure(Rc<RenderedHtmlFigure>),
}

impl HtmlOverlayKind {
    pub(crate) fn title(&self) -> &str {
        match self {
            Self::McpApp(fig) => &fig.title,
            Self::HtmlFigure(doc) => &doc.title,
        }
    }

    pub(crate) fn sha256(&self) -> &str {
        match self {
            Self::McpApp(fig) => &fig.sha256,
            Self::HtmlFigure(doc) => &doc.sha256,
        }
    }

    pub(crate) fn subtitle(&self) -> String {
        match self {
            Self::McpApp(fig) => fig.server_name.clone(),
            Self::HtmlFigure(doc) => doc
                .template
                .as_ref()
                .map(|t| format!("{} v{}", t.name, t.version))
                .unwrap_or_else(|| "HTML figure".to_owned()),
        }
    }
}

#[derive(Clone)]
enum Fetch<T> {
    Loading,
    Ready(T),
    Failed,
}

enum Pending {
    HtmlFigure(String),
    McpApp(String),
}

/// The session, agent process, and host a staged message/answer belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FigureIdentity {
    session_id: String,
    process_id: String,
    host: Option<String>,
    host_id: Option<String>,
}

/// Host-generated confirmation text shown beside a figure before sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FigureAnswerConfirmation {
    pub token: u64,
    pub text: String,
}

/// A sandboxed HTML figure's `patterm.answer` or MCP App's `ui/message`
/// request held for explicit host confirmation before sending as a user prompt.
struct StagedHtmlMessage {
    token: u64,
    web_token: Option<u32>,
    slot_key: String,
    text: String,
    identity: FigureIdentity,
}

#[derive(Clone)]
struct HtmlSlotState {
    kind: HtmlOverlayKind,
    host: Option<String>,
    rect: [f32; 4],
}

#[derive(Default)]
struct FiguresInner {
    epoch: u64,
    next_request: u64,
    next_stage: u64,
    pending: HashMap<String, Pending>,
    stored_html_figures: HashMap<String, Fetch<Rc<RenderedHtmlFigure>>>,
    stored_mcp_apps: HashMap<String, Fetch<Rc<StoredMcpAppFigure>>>,
    staged_message: Option<StagedHtmlMessage>,
    /// Live figure answer RPCs (`message_id -> (slot_key, web_token)`) waiting
    /// for the server's `agent_send:` reply before resolving the figure promise.
    in_flight_answers: HashMap<String, (String, u32)>,
    slot_heights: HashMap<String, f32>,
    fullscreen: Option<String>,
    viewport: Option<[f32; 4]>,
    slots: HashMap<String, HtmlSlotState>,
}

impl FiguresInner {
    fn new() -> Self {
        Self {
            epoch: 1,
            ..Default::default()
        }
    }

    fn request_id(&mut self) -> String {
        self.next_request = self.next_request.wrapping_add(1);
        format!("figure:{}:{}", self.epoch, self.next_request)
    }
}

/// Sandboxed HTML figures & MCP Apps cache/overlay state inside `AppState`.
pub struct FiguresState {
    inner: RefCell<FiguresInner>,
    waker: RefCell<Option<rune::Waker>>,
}

impl Default for FiguresState {
    fn default() -> Self {
        Self {
            inner: RefCell::new(FiguresInner::new()),
            waker: RefCell::new(None),
        }
    }
}

impl FiguresState {
    pub(crate) fn set_waker(&self, waker: rune::Waker) {
        mcp_app_desktop::set_waker(waker.clone());
        mcp_app_android::set_waker(waker.clone());
        *self.waker.borrow_mut() = Some(waker);
    }

    pub(crate) fn reset(&self) {
        let mut inner = self.inner.borrow_mut();
        let next = inner.epoch.wrapping_add(1).max(1);
        if let Some(staged) = inner.staged_message.take()
            && let Some(web_token) = staged.web_token
        {
            mcp_app_web::resolve_message(web_token, false);
            mcp_app_desktop::resolve_message(&staged.slot_key, web_token, false);
            mcp_app_android::resolve_message(&staged.slot_key, web_token, false);
        }
        for (_, (slot_key, web_token)) in inner.in_flight_answers.drain() {
            mcp_app_web::resolve_message(web_token, false);
            mcp_app_desktop::resolve_message(&slot_key, web_token, false);
            mcp_app_android::resolve_message(&slot_key, web_token, false);
        }
        mcp_app_web::clear();
        mcp_app_desktop::clear();
        mcp_app_android::clear();
        *inner = FiguresInner {
            epoch: next,
            ..Default::default()
        };
    }
}

/// Validates a `[patterm_figure:<id>]` identifier (`^[A-Za-z0-9_][A-Za-z0-9_-]{0,47}$`).
pub(crate) fn valid_figure_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_alphanumeric() || first == b'_') {
        return false;
    }
    bytes.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether `hash` is a 64-character lowercase SHA-256 hex string, optionally
/// prefixed by a paired host (`peer:<sha256>`).
pub(crate) fn stored_hash(hash: &str) -> bool {
    let local = local_hash(hash);
    local.len() == 64 && local.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn local_hash(hash: &str) -> &str {
    hash.rsplit_once(':').map_or(hash, |(_, rest)| rest)
}

fn stored_html_figure_doc_path(host: Option<&str>, sha256: &str) -> String {
    on_host(&format!("/api/figures/{}/document", local_hash(sha256)), host)
}

fn stored_mcp_app_path(host: Option<&str>, sha256: &str) -> String {
    on_host(&format!("/api/mcp-apps/{}", local_hash(sha256)), host)
}

enum Resource<T> {
    Loading,
    Ready(T),
    Error,
}

fn parse_answer_row(row: &ChatRow) -> Option<(String, String)> {
    if row.role != patterm_protocol::conversation::Role::User
        || row.kind != patterm_protocol::conversation::MessageKind::Text
    {
        return None;
    }
    let trimmed = row.text.trim();
    let rest = trimmed.strip_prefix("Answer to ")?;
    let id = rest.split_once(':')?.0;
    if !valid_figure_id(id) {
        return None;
    }
    Some((id.to_owned(), trimmed.to_owned()))
}

impl AppState {
    fn conversation_figure_host(&self) -> Option<String> {
        self.active_session()
            .and_then(|session| session.host.clone())
            .filter(|host| !host.is_empty())
    }

    pub(crate) fn figure_answers(&self) -> HashMap<String, String> {
        let mut answers = HashMap::new();
        for row in self.conversation.older.rows.iter().chain(self.messages.iter()) {
            if self.conversation.send_failure(&row.id).is_some() {
                continue;
            }
            if let Some((id, text)) = parse_answer_row(row) {
                answers.insert(id, text);
            }
        }
        answers
    }

    pub(crate) fn figures_can_answer(&self) -> bool {
        self.prompt_target_ready() && !self.conversation_ended() && !self.prompt_pending()
    }

    fn figures_identity(&self) -> Option<FigureIdentity> {
        let session = self.active_session()?;
        if session.id.is_empty() || session.process_id.is_empty() {
            return None;
        }
        Some(FigureIdentity {
            session_id: session.id.clone(),
            process_id: session.process_id.clone(),
            host: session.host.clone().filter(|host| !host.is_empty()),
            host_id: match session.host.as_ref().filter(|name| !name.is_empty()) {
                Some(name) => Some(self.peers.get(name)?.clone()),
                None => None,
            },
        })
    }

    /// IDs of retired native PsychoScript figures in this conversation, so
    /// their `[patterm_figure:<id>]` tokens show a quiet retired-history note.
    pub(crate) fn retired_native_figure_ids(&self) -> impl Iterator<Item = &str> {
        self.conversation.older.rows.iter().chain(self.messages.iter()).flat_map(|row| {
            row.retired_native_figure_id.as_deref().into_iter().chain(
                row.execute_figures
                    .iter()
                    .filter(|entry| entry.kind == FigureKind::RetiredNative)
                    .map(|entry| entry.id.as_str()),
            )
        })
    }

    /// All HTML figures and MCP Apps produced by earlier tool calls in the
    /// visible conversation, latest call winning per ID.
    pub(crate) fn figure_registry(&self) -> HashMap<String, FigureDef> {
        let mut out = HashMap::new();
        for row in self.conversation.older.rows.iter().chain(self.messages.iter()) {
            if let Some(id) = &row.retired_native_figure_id {
                out.remove(id);
            }
            if let Some(html_fig) = &row.html_figure {
                out.insert(
                    html_fig.id.clone(),
                    FigureDef::Html {
                        sha256: html_fig.sha256.clone(),
                    },
                );
            }
            for entry in &row.execute_figures {
                match entry.kind {
                    FigureKind::Html => {
                        out.insert(
                            entry.id.clone(),
                            FigureDef::Html {
                                sha256: entry.sha256.clone(),
                            },
                        );
                    }
                    FigureKind::McpApp => {
                        out.insert(
                            entry.id.clone(),
                            FigureDef::McpApp {
                                sha256: entry.sha256.clone(),
                            },
                        );
                    }
                    FigureKind::RetiredNative => {
                        out.remove(&entry.id);
                    }
                }
            }
        }
        out
    }

    fn ensure_html_figure(
        &self,
        host: Option<&str>,
        sha256: &str,
    ) -> Resource<Rc<RenderedHtmlFigure>> {
        let local = local_hash(sha256);
        if !stored_hash(local) {
            return Resource::Error;
        }
        let key = format!("{}:{local}", host.unwrap_or(""));
        let mut command = None;
        let state = {
            let mut inner = self.figures.inner.borrow_mut();
            match inner.stored_html_figures.get(&key) {
                Some(Fetch::Ready(doc)) => Resource::Ready(doc.clone()),
                Some(Fetch::Failed) => Resource::Error,
                Some(Fetch::Loading) => Resource::Loading,
                None => {
                    if self.conn == ConnState::Live && self.net.is_some() {
                        inner.stored_html_figures.insert(key.clone(), Fetch::Loading);
                        let id = inner.request_id();
                        inner.pending.insert(id.clone(), Pending::HtmlFigure(key.clone()));
                        let path = stored_html_figure_doc_path(host, sha256);
                        command = Some(NetCommand::HttpGet { id, path });
                        Resource::Loading
                    } else {
                        inner.stored_html_figures.insert(key, Fetch::Failed);
                        Resource::Error
                    }
                }
            }
        };
        if let Some(command) = command
            && let Some(net) = &self.net
        {
            net.send(command);
        }
        state
    }

    /// Resolves one HTML figure hash to loading, error, or its assembled document.
    pub(crate) fn html_figure_card(&self, sha256: &str) -> HtmlFigureCardData {
        let host = self.conversation_figure_host();
        match self.ensure_html_figure(host.as_deref(), sha256) {
            Resource::Loading => HtmlFigureCardData::Loading,
            Resource::Error => {
                HtmlFigureCardData::Error("This figure is not saved on this host.".into())
            }
            Resource::Ready(doc) => HtmlFigureCardData::Ready(doc),
        }
    }

    fn ensure_mcp_app(&self, host: Option<&str>, sha256: &str) -> Resource<Rc<StoredMcpAppFigure>> {
        let local = local_hash(sha256);
        if !stored_hash(local) {
            return Resource::Error;
        }
        let key = format!("{}:{local}", host.unwrap_or(""));
        let mut command = None;
        let state = {
            let mut inner = self.figures.inner.borrow_mut();
            match inner.stored_mcp_apps.get(&key) {
                Some(Fetch::Ready(app)) => Resource::Ready(app.clone()),
                Some(Fetch::Failed) => Resource::Error,
                Some(Fetch::Loading) => Resource::Loading,
                None => {
                    if self.conn == ConnState::Live && self.net.is_some() {
                        inner.stored_mcp_apps.insert(key.clone(), Fetch::Loading);
                        let id = inner.request_id();
                        inner.pending.insert(id.clone(), Pending::McpApp(key.clone()));
                        let path = stored_mcp_app_path(host, sha256);
                        command = Some(NetCommand::HttpGet { id, path });
                        Resource::Loading
                    } else {
                        inner.stored_mcp_apps.insert(key, Fetch::Failed);
                        Resource::Error
                    }
                }
            }
        };
        if let Some(command) = command
            && let Some(net) = &self.net
        {
            net.send(command);
        }
        state
    }

    /// Resolves one MCP App figure hash to loading, error, or its stored payload.
    pub(crate) fn mcp_app_card(&self, sha256: &str) -> McpAppCardData {
        let host = self.conversation_figure_host();
        match self.ensure_mcp_app(host.as_deref(), sha256) {
            Resource::Loading => McpAppCardData::Loading,
            Resource::Error => {
                McpAppCardData::Error("This MCP App is not saved on this host.".into())
            }
            Resource::Ready(figure) => McpAppCardData::Ready(figure),
        }
    }

    /// Full standalone URL (`/figures/{sha256}`) for opening an HTML figure in
    /// a browser tab or fallback window.
    pub(crate) fn html_figure_open_url(&self, sha256: &str) -> String {
        self.overlay_host_url("/figures", sha256, self.conversation_figure_host().as_deref(), false)
    }

    /// Full standalone URL (`/mcp-apps/{sha256}`) for opening an MCP App in a
    /// browser tab or fallback window.
    pub(crate) fn mcp_app_open_url(&self, sha256: &str) -> String {
        self.overlay_host_url(
            "/mcp-apps",
            sha256,
            self.conversation_figure_host().as_deref(),
            false,
        )
    }

    fn overlay_host_url(
        &self,
        prefix: &str,
        sha256: &str,
        host: Option<&str>,
        embed: bool,
    ) -> String {
        let local = local_hash(sha256);
        let path = on_host(&format!("{prefix}/{local}"), host);
        let base = self.server_url.trim_end_matches('/');
        let url = if base.is_empty() {
            path
        } else {
            format!("{base}{path}")
        };
        if !embed {
            return url;
        }
        if url.contains('?') {
            format!("{url}&embed=1")
        } else {
            format!("{url}?embed=1")
        }
    }

    /// Scheme + host (+ port) of Patterm's own server URL for host-origin cookie
    /// and bridge isolation in desktop CEF OSR and Android WebView.
    pub(crate) fn mcp_app_host_origin(&self) -> String {
        let trimmed = self.server_url.trim().trim_end_matches('/');
        if let Some(scheme_end) = trimmed.find("://") {
            let after_scheme = &trimmed[scheme_end + 3..];
            if let Some(path_start) = after_scheme.find('/') {
                return trimmed[..scheme_end + 3 + path_start].to_owned();
            }
        }
        trimmed.to_owned()
    }

    pub(crate) fn mcp_app_slot_rect(&self, slot_key: &str) -> Option<[f32; 4]> {
        self.figures.inner.borrow().slots.get(slot_key).map(|slot| slot.rect)
    }

    pub(crate) fn mcp_app_fullscreen_entry(&self) -> Option<(String, HtmlOverlayKind)> {
        let inner = self.figures.inner.borrow();
        let key = inner.fullscreen.as_ref()?;
        let slot = inner.slots.get(key)?;
        Some((key.clone(), slot.kind.clone()))
    }

    pub(crate) fn mcp_app_height(&self, slot_key: &str) -> f32 {
        self.figures
            .inner
            .borrow()
            .slot_heights
            .get(slot_key)
            .copied()
            .unwrap_or(DEFAULT_HTML_HEIGHT)
    }

    pub(crate) fn html_figure_height(&self, slot_key: &str, preferred: Option<i64>) -> f32 {
        if let Some(h) = self.figures.inner.borrow().slot_heights.get(slot_key).copied() {
            return h;
        }
        preferred
            .map(|h| (h as f32).clamp(MIN_HTML_HEIGHT, MAX_HTML_HEIGHT))
            .unwrap_or(DEFAULT_HTML_HEIGHT)
    }

    pub(crate) fn mcp_app_set_height(&mut self, slot_key: &str, height: f32) {
        if !height.is_finite() {
            return;
        }
        let clamped = height.clamp(MIN_HTML_HEIGHT, MAX_HTML_HEIGHT);
        self.figures
            .inner
            .borrow_mut()
            .slot_heights
            .insert(slot_key.to_owned(), clamped);
    }

    pub(crate) fn mcp_app_is_fullscreen(&self, slot_key: &str) -> bool {
        self.figures.inner.borrow().fullscreen.as_deref() == Some(slot_key)
    }

    pub(crate) fn mcp_app_set_fullscreen(&mut self, slot_key: &str, fullscreen: bool) {
        let previous = {
            let mut inner = self.figures.inner.borrow_mut();
            let prev = inner.fullscreen.clone();
            if fullscreen {
                inner.fullscreen = Some(slot_key.to_owned());
            } else if inner.fullscreen.as_deref() == Some(slot_key) {
                inner.fullscreen = None;
            }
            prev
        };
        if let Some(prev) = previous
            && prev != slot_key
        {
            mcp_app_desktop::set_display_mode(&prev, false);
        }
        mcp_app_desktop::set_display_mode(slot_key, fullscreen);
        self.mcp_app_sync_web_overlays();
    }

    pub(crate) fn mcp_app_close_fullscreen(&mut self) -> bool {
        let closed = self.figures.inner.borrow_mut().fullscreen.take();
        if let Some(key) = closed {
            mcp_app_desktop::set_display_mode(&key, false);
            self.mcp_app_sync_web_overlays();
            true
        } else {
            false
        }
    }

    pub(crate) fn mcp_app_set_viewport(&mut self, rect: [f32; 4]) {
        self.figures.inner.borrow_mut().viewport = Some(rect);
        self.mcp_app_sync_web_overlays();
    }

    pub(crate) fn mcp_app_register_slot(
        &mut self,
        slot_key: String,
        kind: HtmlOverlayKind,
        rect: [f32; 4],
    ) {
        let host = self.conversation_figure_host();
        {
            let mut inner = self.figures.inner.borrow_mut();
            inner.slots.insert(slot_key, HtmlSlotState { kind, host, rect });
        }
        self.mcp_app_sync_web_overlays();
    }

    /// Stages a sandboxed HTML figure's `patterm.answer` or MCP App's
    /// `ui/message` for explicit host-rendered user confirmation.
    pub(crate) fn mcp_app_stage_message(
        &mut self,
        slot_key: &str,
        text: String,
        web_token: Option<u32>,
    ) -> bool {
        let trimmed = text.trim();
        if !self.figures_can_answer() || trimmed.is_empty() {
            return false;
        }
        let Some(identity) = self.figures_identity() else {
            return false;
        };
        let mut inner = self.figures.inner.borrow_mut();
        if inner.staged_message.is_some() {
            return false;
        }
        inner.next_stage = inner.next_stage.wrapping_add(1);
        inner.staged_message = Some(StagedHtmlMessage {
            token: inner.next_stage,
            web_token,
            slot_key: slot_key.to_owned(),
            text: trimmed.to_owned(),
            identity,
        });
        true
    }

    pub(crate) fn mcp_app_message_confirmation(
        &self,
        slot_key: &str,
    ) -> Option<FigureAnswerConfirmation> {
        if !self.figures_can_answer() {
            return None;
        }
        let identity = self.figures_identity()?;
        let inner = self.figures.inner.borrow();
        let staged = inner.staged_message.as_ref()?;
        if staged.slot_key != slot_key || staged.identity != identity {
            return None;
        }
        Some(FigureAnswerConfirmation {
            token: staged.token,
            text: staged.text.clone(),
        })
    }

    pub(crate) fn mcp_app_confirm_message(&mut self, token: u64) -> bool {
        let matches = self
            .figures
            .inner
            .borrow()
            .staged_message
            .as_ref()
            .is_some_and(|staged| staged.token == token);
        if !matches {
            return false;
        }
        let Some(staged) = self.figures.inner.borrow_mut().staged_message.take() else {
            return false;
        };
        if !self.figures_can_answer() || self.figures_identity().as_ref() != Some(&staged.identity)
        {
            if let Some(web_token) = staged.web_token {
                mcp_app_web::resolve_message(web_token, false);
                mcp_app_desktop::resolve_message(&staged.slot_key, web_token, false);
                mcp_app_android::resolve_message(&staged.slot_key, web_token, false);
            }
            return false;
        }
        match self.send_figure_answer_prompt(&staged.text) {
            None => {
                if let Some(web_token) = staged.web_token {
                    mcp_app_web::resolve_message(web_token, false);
                    mcp_app_desktop::resolve_message(&staged.slot_key, web_token, false);
                    mcp_app_android::resolve_message(&staged.slot_key, web_token, false);
                }
                false
            }
            Some(None) => {
                if let Some(web_token) = staged.web_token {
                    mcp_app_web::resolve_message(web_token, true);
                    mcp_app_desktop::resolve_message(&staged.slot_key, web_token, true);
                    mcp_app_android::resolve_message(&staged.slot_key, web_token, true);
                }
                true
            }
            Some(Some(message_id)) => {
                if let Some(web_token) = staged.web_token {
                    self.figures
                        .inner
                        .borrow_mut()
                        .in_flight_answers
                        .insert(message_id, (staged.slot_key, web_token));
                }
                true
            }
        }
    }

    pub(crate) fn settle_figure_answer(&self, message_id: &str, accepted: bool) {
        let entry = self.figures.inner.borrow_mut().in_flight_answers.remove(message_id);
        if let Some((slot_key, web_token)) = entry {
            mcp_app_web::resolve_message(web_token, accepted);
            mcp_app_desktop::resolve_message(&slot_key, web_token, accepted);
            mcp_app_android::resolve_message(&slot_key, web_token, accepted);
        }
    }

    pub(crate) fn mcp_app_cancel_message(&mut self, token: u64) -> bool {
        let matches = self
            .figures
            .inner
            .borrow()
            .staged_message
            .as_ref()
            .is_some_and(|staged| staged.token == token);
        if !matches {
            return false;
        }
        let Some(staged) = self.figures.inner.borrow_mut().staged_message.take() else {
            return false;
        };
        if let Some(web_token) = staged.web_token {
            mcp_app_web::resolve_message(web_token, false);
            mcp_app_desktop::resolve_message(&staged.slot_key, web_token, false);
            mcp_app_android::resolve_message(&staged.slot_key, web_token, false);
        }
        true
    }

    fn mcp_apps_visible_for_web(&self) -> bool {
        self.tab == Tab::Conversation
            && !self.passive_library()
            && !self.has_blocking_modal()
            && !self.nav.palette.open
            && self.nav.popover.is_none()
            && !self.project_menu_open
            && !self.nav.agent_menu_open
            && !self.shell.notification_tray_open
            && !self.shell.bot_picker_open
            && !self.context.mobile_sheet_open
            && self.gallery.selected.is_none()
    }

    /// Counts how many times `[patterm_figure:{figure_id}]` appeared in
    /// earlier assistant messages before `row_id`, plus `local_occurrence`
    /// inside `row_id`, so the first explicit placement reuses the exact same
    /// slot key (`mcp-app-{figure_id}`) as an automatic MCP App card while
    /// later duplicate placements get distinct keys.
    pub(crate) fn mcp_app_placement_occurrence(
        &self,
        row_id: &str,
        figure_id: &str,
        local_occurrence: usize,
    ) -> usize {
        let mut prior = 0usize;
        for row in self.conversation.older.rows.iter().chain(self.transcript_rows()) {
            if row.id == row_id {
                break;
            }
            if row.role == patterm_protocol::conversation::Role::Assistant
                && row.text.contains("[patterm_figure:")
            {
                for part in crate::views::figures::split_figure_tokens(&row.text) {
                    if let crate::views::figures::ReplyFigurePart::Figure { id } = part
                        && id == figure_id
                    {
                        prior += 1;
                    }
                }
            }
        }
        prior + local_occurrence
    }

    fn active_html_slot_keys(&self) -> HashSet<String> {
        let registry = self.figure_registry();
        let mut placed_counts: HashMap<String, usize> = HashMap::new();
        let mut keys = HashSet::new();
        let rows = self.conversation.older.rows.iter().chain(self.transcript_rows());
        for row in rows.clone() {
            if row.role == patterm_protocol::conversation::Role::Assistant
                && row.text.contains("[patterm_figure:")
            {
                for part in crate::views::figures::split_figure_tokens(&row.text) {
                    if let crate::views::figures::ReplyFigurePart::Figure { id } = part {
                        let occurrence = placed_counts.entry(id.clone()).or_insert(0);
                        match registry.get(&id) {
                            Some(FigureDef::McpApp { .. }) => {
                                keys.insert(crate::views::figures::mcp_app_slot_key(
                                    "",
                                    &id,
                                    *occurrence,
                                ));
                            }
                            Some(FigureDef::Html { .. }) => {
                                keys.insert(crate::views::figures::html_figure_slot_key(
                                    "",
                                    &id,
                                    *occurrence,
                                ));
                            }
                            None => {}
                        }
                        *occurrence += 1;
                    }
                }
            }
        }
        for row in rows {
            for entry in &row.execute_figures {
                if entry.kind == FigureKind::McpApp && !placed_counts.contains_key(&entry.id) {
                    keys.insert(crate::views::figures::mcp_app_slot_key("", &entry.id, 0));
                }
            }
        }
        keys
    }

    pub(super) fn mcp_app_sync_web_overlays(&self) {
        let visible = self.mcp_apps_visible_for_web();
        let active_keys = self.active_html_slot_keys();
        let answers = self.figure_answers();
        let can_answer = self.figures_can_answer();
        let (viewport, slots) = {
            let mut inner = self.figures.inner.borrow_mut();
            if let Some(fs_key) = inner.fullscreen.as_deref()
                && self.expanded_rows.contains(&format!("{fs_key}:source"))
            {
                inner.fullscreen = None;
            }
            let fullscreen_key = inner.fullscreen.clone();
            inner.slots.retain(|key, _| {
                let source_open = self.expanded_rows.contains(&format!("{key}:source"));
                !source_open
                    && (fullscreen_key.as_deref() == Some(key.as_str())
                        || active_keys.contains(key))
            });
            let slots: Vec<(String, HtmlSlotState, bool)> = inner
                .slots
                .iter()
                .map(|(key, slot)| {
                    (
                        key.clone(),
                        slot.clone(),
                        fullscreen_key.as_deref() == Some(key.as_str()),
                    )
                })
                .collect();
            (inner.viewport, slots)
        };

        // Web (WASM): sync inline/fullscreen DOM iframes.
        if cfg!(target_arch = "wasm32") {
            let web_slots: Vec<WebAppSlot> = slots
                .iter()
                .map(|(key, slot, fullscreen)| WebAppSlot {
                    key: key.clone(),
                    sha256: slot.kind.sha256().to_owned(),
                    host: slot.host.clone(),
                    rect: slot.rect,
                    fullscreen: *fullscreen,
                    payload: match &slot.kind {
                        HtmlOverlayKind::McpApp(fig) => WebSlotPayload::McpApp((**fig).clone()),
                        HtmlOverlayKind::HtmlFigure(doc) => WebSlotPayload::HtmlFigure {
                            doc: (**doc).clone(),
                            answers: answers.clone(),
                            can_answer,
                        },
                    },
                })
                .collect();
            mcp_app_web::sync(visible, viewport, &web_slots);
        }

        // Android: sync inline hardened WebView overlays over JNI.
        if cfg!(target_os = "android") {
            let host_origin = self.mcp_app_host_origin();
            let android_slots: Vec<AndroidAppSlot> = slots
                .iter()
                .map(|(key, slot, fullscreen)| {
                    let prefix = match &slot.kind {
                        HtmlOverlayKind::McpApp(_) => "/mcp-apps",
                        HtmlOverlayKind::HtmlFigure(_) => "/figures",
                    };
                    AndroidAppSlot {
                        key: key.clone(),
                        sha256: slot.kind.sha256().to_owned(),
                        url: self.overlay_host_url(
                            prefix,
                            slot.kind.sha256(),
                            slot.host.as_deref(),
                            true,
                        ),
                        host_origin: host_origin.clone(),
                        title: slot.kind.title().to_owned(),
                        rect: slot.rect,
                        fullscreen: *fullscreen,
                        answers: answers.clone(),
                        can_answer,
                    }
                })
                .collect();
            mcp_app_android::sync(visible, viewport, &android_slots);
        }

        // Desktop: lazily manage CEF OSR sidecar views without reparenting.
        if !cfg!(any(target_arch = "wasm32", target_os = "android")) {
            let retained: HashSet<String> = slots.iter().map(|(k, _, _)| k.clone()).collect();
            mcp_app_desktop::retain_slots(&retained);
            if !slots.is_empty() && mcp_app_desktop::is_available() {
                let host_origin = self.mcp_app_host_origin();
                let cookie = self.net.as_ref().and_then(|n| n.session_cookie());
                for (key, slot, _) in &slots {
                    let w = (slot.rect[2].round() as u32).max(240);
                    let h = (slot.rect[3].round() as u32).max(120);
                    let prefix = match &slot.kind {
                        HtmlOverlayKind::McpApp(_) => "/mcp-apps",
                        HtmlOverlayKind::HtmlFigure(_) => "/figures",
                    };
                    let url = self.overlay_host_url(
                        prefix,
                        slot.kind.sha256(),
                        slot.host.as_deref(),
                        true,
                    );
                    mcp_app_desktop::ensure_slot(
                        key,
                        slot.kind.sha256(),
                        &url,
                        &host_origin,
                        cookie.clone(),
                        w,
                        h,
                        1.0,
                    );
                    if matches!(slot.kind, HtmlOverlayKind::HtmlFigure(_)) {
                        mcp_app_desktop::sync_figure_state(key, &answers, can_answer);
                    }
                }
            }
        }
    }

    /// A `figure:*` GET reply: update the HTML figure or MCP App cache.
    pub(crate) fn figures_on_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let mut inner = self.figures.inner.borrow_mut();
        let Some(pending) = inner.pending.remove(id) else {
            return;
        };
        let _ = error;
        match pending {
            Pending::HtmlFigure(key) => {
                let state = if ok {
                    match result
                        .and_then(|value| serde_json::from_value::<RenderedHtmlFigure>(value).ok())
                    {
                        Some(doc) => Fetch::Ready(Rc::new(doc)),
                        None => Fetch::Failed,
                    }
                } else {
                    Fetch::Failed
                };
                inner.stored_html_figures.insert(key, state);
            }
            Pending::McpApp(key) => {
                let state = if ok {
                    match result
                        .and_then(|value| serde_json::from_value::<StoredMcpAppFigure>(value).ok())
                    {
                        Some(app) => Fetch::Ready(Rc::new(app)),
                        None => Fetch::Failed,
                    }
                } else {
                    Fetch::Failed
                };
                inner.stored_mcp_apps.insert(key, state);
            }
        }
    }

    /// Drain desktop CEF OSR / Android WebView events, prune stale staged
    /// confirmations, and sync visible HTML/MCP App overlays.
    pub(crate) fn figures_poll(&mut self, _now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = false;
        let keep_msg = {
            let inner = self.figures.inner.borrow();
            inner.staged_message.as_ref().is_none_or(|staged| {
                self.figures_can_answer()
                    && self.figures_identity().as_ref() == Some(&staged.identity)
            })
        };
        if !keep_msg && let Some(staged) = self.figures.inner.borrow_mut().staged_message.take() {
            if let Some(web_token) = staged.web_token {
                mcp_app_web::resolve_message(web_token, false);
                mcp_app_desktop::resolve_message(&staged.slot_key, web_token, false);
                mcp_app_android::resolve_message(&staged.slot_key, web_token, false);
            }
            changed = true;
        }
        for ev in mcp_app_desktop::poll_events() {
            changed = true;
            match ev {
                DesktopAppEvent::FrameUpdated { .. } | DesktopAppEvent::Error { .. } => {}
                DesktopAppEvent::SizeChanged { slot_key, height } => {
                    self.mcp_app_set_height(&slot_key, height);
                }
                DesktopAppEvent::DisplayModeChanged {
                    slot_key,
                    fullscreen,
                } => {
                    self.mcp_app_set_fullscreen(&slot_key, fullscreen);
                }
                DesktopAppEvent::Message {
                    slot_key,
                    text,
                    token,
                } => {
                    if !self.mcp_app_stage_message(&slot_key, text, Some(token)) {
                        mcp_app_desktop::resolve_message(&slot_key, token, false);
                    }
                }
                DesktopAppEvent::OpenLink { url } => {
                    let _ = tx.open_url_then(&url, |_: &mut AppState, _, _| {});
                }
            }
        }
        for ev in mcp_app_android::poll_events() {
            changed = true;
            match ev {
                AndroidAppEvent::SizeChanged { slot_key, height } => {
                    self.mcp_app_set_height(&slot_key, height);
                }
                AndroidAppEvent::DisplayModeChanged {
                    slot_key,
                    fullscreen,
                } => {
                    self.mcp_app_set_fullscreen(&slot_key, fullscreen);
                }
                AndroidAppEvent::Message {
                    slot_key,
                    text,
                    token,
                } => {
                    if !self.mcp_app_stage_message(&slot_key, text, Some(token)) {
                        mcp_app_android::resolve_message(&slot_key, token, false);
                    }
                }
            }
        }
        self.mcp_app_sync_web_overlays();
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;

    #[test]
    fn stored_hashes_accept_host_qualified_ids_and_answers_filter_failed_rows() {
        let hash = "a".repeat(64);
        assert!(stored_hash(&hash));
        assert!(stored_hash(&format!("mac-studio:{hash}")));
        assert!(!stored_hash("not-a-hash"));
        assert!(!stored_hash(&"A".repeat(64)));

        let mut state = AppState::demo();
        state.messages = vec![
            ChatRow {
                id: "u1".into(),
                role: patterm_protocol::conversation::Role::User,
                kind: patterm_protocol::conversation::MessageKind::Text,
                text: "Answer to share_format: Export (export)".into(),
                ..ChatRow::default()
            },
            ChatRow {
                id: "u2".into(),
                role: patterm_protocol::conversation::Role::User,
                kind: patterm_protocol::conversation::MessageKind::Text,
                text: "Answer to failed_q: No (no)".into(),
                ..ChatRow::default()
            },
        ];
        state.conversation.optimistic.insert("u2".into(), Some("network error".into()));
        let answers = state.figure_answers();
        assert_eq!(
            answers.get("share_format").map(String::as_str),
            Some("Answer to share_format: Export (export)")
        );
        assert!(!answers.contains_key("failed_q"));
    }

    #[test]
    fn chat_rows_capture_html_figure_calls_and_execute_refs() {
        use patterm_protocol::conversation::{Message, MessageKind, Role, Tool};
        let html_sha = "c".repeat(64);
        let exec_sha = "d".repeat(64);
        let mut tool = Tool::new("mcp__patterm__html_render");
        tool.state = Some(serde_json::json!("completed"));
        tool.input = Some(serde_json::json!({
            "id": "chart_1",
            "title": "Chart",
            "html": "<p>Hi</p>",
        }));
        tool.result = Some(serde_json::json!({
            "ok": true,
            "ref": "[patterm_figure:chart_1]",
            "sha256": html_sha,
        }));
        let mut msg = Message::new("m1", Role::Assistant, MessageKind::Tool, "");
        msg.tool = Some(tool);
        let row = crate::state::chat_row::from_message(msg, false);
        let call = row.html_figure.expect("html_render call captured");
        assert_eq!(call.id, "chart_1");
        assert_eq!(call.sha256, html_sha);

        let mut exec = Tool::new("mcp__patterm__execute");
        exec.state = Some(serde_json::json!("completed"));
        exec.result = Some(serde_json::json!({
            "ok": true,
            "figures": [
                { "id": "exec_html", "sha256": exec_sha },
                { "id": "exec_app", "sha256": "e".repeat(64), "kind": "mcp_app" },
                { "id": "old_native", "sha256": "f".repeat(64), "kind": "native" },
            ]
        }));
        let mut exec_msg = Message::new("m2", Role::Assistant, MessageKind::Tool, "");
        exec_msg.tool = Some(exec);
        let exec_row = crate::state::chat_row::from_message(exec_msg, false);
        assert_eq!(exec_row.execute_figures.len(), 3);
        assert_eq!(exec_row.execute_figures[0].kind, FigureKind::Html);
        assert_eq!(exec_row.execute_figures[1].kind, FigureKind::McpApp);
        assert_eq!(exec_row.execute_figures[2].kind, FigureKind::RetiredNative);
    }

    #[test]
    fn html_figures_and_mcp_apps_resolve_resize_fullscreen_and_require_message_confirmation() {
        let mut s = AppState::demo();
        s.tab = Tab::Conversation;
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.server_url = "http://127.0.0.1:8787".into();
        s.conn = ConnState::Live;

        let hash = "a".repeat(64);
        assert_eq!(
            s.html_figure_open_url(&hash),
            format!("http://127.0.0.1:8787/figures/{hash}")
        );
        assert_eq!(
            s.mcp_app_open_url(&hash),
            format!("http://127.0.0.1:8787/mcp-apps/{hash}")
        );
        assert_eq!(
            s.overlay_host_url("/figures", &hash, None, true),
            format!("http://127.0.0.1:8787/figures/{hash}?embed=1")
        );
        assert_eq!(
            s.overlay_host_url("/figures", &hash, Some("workstation"), true),
            format!("http://127.0.0.1:8787/figures/{hash}?host=workstation&embed=1")
        );
        assert_eq!(
            s.overlay_host_url("/mcp-apps", &hash, None, true),
            format!("http://127.0.0.1:8787/mcp-apps/{hash}?embed=1")
        );
        assert_eq!(
            s.overlay_host_url("/mcp-apps", &hash, Some("workstation"), true),
            format!("http://127.0.0.1:8787/mcp-apps/{hash}?host=workstation&embed=1")
        );
        assert_eq!(s.mcp_app_host_origin(), "http://127.0.0.1:8787");

        // HTML figure document fetch & resolve.
        assert!(matches!(s.html_figure_card(&hash), HtmlFigureCardData::Loading));
        let html_req_id = {
            let inner = s.figures.inner.borrow();
            inner
                .pending
                .iter()
                .find(|(_, pending)| matches!(pending, Pending::HtmlFigure(_)))
                .map(|(id, _)| id.clone())
                .expect("html figure fetch pending")
        };
        s.figures_on_reply(
            &html_req_id,
            true,
            Some(serde_json::json!({
                "sha256": hash,
                "title": "Revenue HTML",
                "height": 360,
                "html": "<!doctype html><body>Chart</body>",
                "sourceHtml": "<p>Chart</p>",
            })),
            None,
        );
        assert!(matches!(s.html_figure_card(&hash), HtmlFigureCardData::Ready(_)));

        // MCP App fetch & resolve.
        assert!(matches!(s.mcp_app_card(&hash), McpAppCardData::Loading));
        let app_req_id = {
            let inner = s.figures.inner.borrow();
            inner
                .pending
                .iter()
                .find(|(_, pending)| matches!(pending, Pending::McpApp(_)))
                .map(|(id, _)| id.clone())
                .expect("mcp app fetch pending")
        };
        s.figures_on_reply(
            &app_req_id,
            true,
            Some(serde_json::json!({
                "sha256": hash,
                "serverId": "srv_1",
                "serverName": "charts",
                "toolName": "show_chart",
                "toolDescription": "Shows a chart",
                "title": "charts: show_chart",
                "resourceUri": "ui://charts/revenue",
                "toolInput": { "range": "7d" },
                "toolResult": { "content": [{ "type": "text", "text": "Revenue up 12%" }] },
                "html": "<html><body>Chart</body></html>",
                "csp": {},
                "permissions": {},
                "prefersBorder": true,
                "createdAt": "2026-12-30T00:00:00Z"
            })),
            None,
        );
        let ready_fig = match s.mcp_app_card(&hash) {
            McpAppCardData::Ready(fig) => {
                assert_eq!(fig.server_name, "charts");
                fig
            }
            _ => panic!("mcp app did not become ready"),
        };

        // Overlay slot reconciliation across automatic -> placed handoff,
        // Source inspector toggle, and older pages.
        s.messages = vec![ChatRow {
            id: "exec_slot".into(),
            role: patterm_protocol::conversation::Role::Assistant,
            kind: patterm_protocol::conversation::MessageKind::Tool,
            execute_figures: vec![crate::state::types::FigureStoredRef {
                id: "app_slot".into(),
                sha256: hash.clone(),
                kind: FigureKind::McpApp,
            }],
            ..ChatRow::default()
        }];
        s.mcp_app_register_slot(
            "mcp-app-app_slot".into(),
            HtmlOverlayKind::McpApp(ready_fig.clone()),
            [10.0, 40.0, 600.0, 320.0],
        );
        let mut tx = rune::Tx::default();
        s.figures_poll(0.0, &mut tx);
        assert!(s.figures.inner.borrow().slots.contains_key("mcp-app-app_slot"));

        s.messages.push(ChatRow {
            id: "reply_place".into(),
            role: patterm_protocol::conversation::Role::Assistant,
            kind: patterm_protocol::conversation::MessageKind::Text,
            text: "Placed:\n\n[patterm_figure:app_slot]\n".into(),
            ..ChatRow::default()
        });
        s.figures_poll(0.0, &mut tx);
        assert_eq!(s.figures.inner.borrow().slots.len(), 1);
        assert!(s.figures.inner.borrow().slots.contains_key("mcp-app-app_slot"));

        s.expanded_rows.insert("mcp-app-app_slot:source".into());
        s.figures_poll(0.0, &mut tx);
        assert!(!s.figures.inner.borrow().slots.contains_key("mcp-app-app_slot"));
        s.expanded_rows.remove("mcp-app-app_slot:source");

        // Older page MCP App remains active.
        let older_hash = "b".repeat(64);
        s.conversation.older.rows.push(ChatRow {
            id: "exec_older".into(),
            role: patterm_protocol::conversation::Role::Assistant,
            kind: patterm_protocol::conversation::MessageKind::Tool,
            execute_figures: vec![crate::state::types::FigureStoredRef {
                id: "app_older".into(),
                sha256: older_hash,
                kind: FigureKind::McpApp,
            }],
            ..ChatRow::default()
        });
        s.mcp_app_register_slot(
            "mcp-app-app_older".into(),
            HtmlOverlayKind::McpApp(ready_fig),
            [10.0, 10.0, 600.0, 320.0],
        );
        s.figures_poll(0.0, &mut tx);
        assert!(s.figures.inner.borrow().slots.contains_key("mcp-app-app_older"));

        // Height clamping and fullscreen toggle.
        s.mcp_app_set_height("slot_1", 20.0);
        assert_eq!(s.mcp_app_height("slot_1"), MIN_HTML_HEIGHT);
        s.mcp_app_set_height("slot_1", 5000.0);
        assert_eq!(s.mcp_app_height("slot_1"), MAX_HTML_HEIGHT);
        s.mcp_app_set_fullscreen("slot_1", true);
        assert!(s.mcp_app_is_fullscreen("slot_1"));
        assert!(s.mcp_app_close_fullscreen());
        assert!(!s.mcp_app_is_fullscreen("slot_1"));

        // Mobile home screen hides overlays when pressing Back.
        s.startup.phone.set(Some(true));
        s.mobile_screen = crate::state::types::MobileScreen::Detail;
        assert!(s.mcp_apps_visible_for_web());
        s.open_mobile_home();
        assert!(!s.mcp_apps_visible_for_web());
        s.mobile_screen = crate::state::types::MobileScreen::Detail;
        assert!(s.mcp_apps_visible_for_web());

        // `ui/message` / `patterm.answer` stages for explicit host confirmation.
        s.conn = ConnState::Demo;
        assert!(s.mcp_app_stage_message("slot_1", "Apply filter 7d".into(), None));
        let confirm = s.mcp_app_message_confirmation("slot_1").expect("staged message");
        assert_eq!(confirm.text, "Apply filter 7d");
        assert!(s.mcp_app_cancel_message(confirm.token));
        assert!(s.mcp_app_message_confirmation("slot_1").is_none());

        assert!(s.mcp_app_stage_message("slot_1", "Apply filter 30d".into(), None));
        let confirm = s.mcp_app_message_confirmation("slot_1").expect("staged again");
        assert!(s.mcp_app_confirm_message(confirm.token));
        let last_user = s
            .messages
            .iter()
            .rev()
            .find(|row| row.role == patterm_protocol::conversation::Role::User)
            .map(|row| row.text.clone());
        assert_eq!(last_user.as_deref(), Some("Apply filter 30d"));

        // Live sends stay pending until `on_agent_send_failed` / `on_agent_send_reply`,
        // and a failed send is omitted from `figure_answers()`.
        s.conn = ConnState::Live;
        assert!(s.mcp_app_stage_message("slot_1", "Answer to q_live: Yes (yes)".into(), Some(42),));
        let confirm = s.mcp_app_message_confirmation("slot_1").expect("live staged");
        assert!(s.mcp_app_confirm_message(confirm.token));
        let in_flight_id = s
            .figures
            .inner
            .borrow()
            .in_flight_answers
            .keys()
            .next()
            .cloned()
            .expect("live answer tracked until send reply");
        s.on_agent_send_failed(&in_flight_id, "agent failed to wake".into());
        assert!(
            s.figures.inner.borrow().in_flight_answers.is_empty(),
            "failed send settles in-flight answer"
        );
        assert!(
            !s.figure_answers().contains_key("q_live"),
            "failed answer is excluded from figure_answers"
        );

        // When the transcript echo arrives before `on_agent_send_reply`,
        // `confirm_delivery` settles the in-flight answer so it never hangs.
        assert!(s.mcp_app_stage_message("slot_1", "Answer to q_echo: Yes (yes)".into(), Some(43),));
        let confirm = s.mcp_app_message_confirmation("slot_1").expect("echo staged");
        assert!(s.mcp_app_confirm_message(confirm.token));
        let echoed_id = s
            .figures
            .inner
            .borrow()
            .in_flight_answers
            .keys()
            .next()
            .cloned()
            .expect("echo answer tracked");
        s.confirm_delivery(&echoed_id);
        assert!(
            s.figures.inner.borrow().in_flight_answers.is_empty(),
            "transcript echo settles in-flight answer before RPC reply"
        );
        s.on_agent_send_reply(&echoed_id, Some(&serde_json::json!({ "delivery": "accepted" })));
        assert!(s.figures.inner.borrow().in_flight_answers.is_empty());
    }
}
