//! Native Rune figures in transcripts: resolving inline scripts, paired-host
//! stored pages and template versions, sandbox instances, and interactive
//! `patterm.answer` choices. A script's answer is staged for explicit
//! host-rendered confirmation before it can be sent as an ordinary user prompt.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use patterm_protocol::figures::{
    NativeFigurePage, NativeTemplatePage, StoredMcpAppFigure, StoredNativeFigure,
};
use serde_json::Value;

use super::hosts::on_host;
use super::types::{ChatRow, FigureCreate, FigureKind, FigureSource};
use super::{AppState, ConnState, Tab, url_encode_component};
use crate::figure::{FigureAnswerRequest, NativeFigureHost, valid_figure_id};
use crate::mcp_app_android::{self, AndroidAppEvent, AndroidAppSlot};
use crate::mcp_app_desktop::{self, DesktopAppEvent};
use crate::mcp_app_web::{self, WebAppSlot};
use crate::net::NetCommand;

const MAX_INSTANCES: usize = 96;
const DEFAULT_MCP_APP_HEIGHT: f32 = 320.0;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const MIN_MCP_APP_HEIGHT: f32 = 120.0;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const MAX_MCP_APP_HEIGHT: f32 = 1200.0;

#[derive(Clone, Debug)]
pub(crate) enum FigureDef {
    Inline(FigureCreate),
    Stored { sha256: String },
    McpApp { sha256: String },
}

/// What a transcript card renders for one figure reference.
pub(crate) enum FigureCardData {
    Loading,
    Error(String),
    Ready(Rc<NativeFigureHost>),
}

/// What a transcript card renders for one MCP App figure reference.
pub(crate) enum McpAppCardData {
    Loading,
    Error(String),
    Ready(Rc<StoredMcpAppFigure>),
}

#[derive(Clone)]
enum Fetch<T> {
    Loading,
    Ready(T),
    Failed,
}

enum Pending {
    Template(String),
    Stored(String),
    McpApp(String),
}

/// The session, agent process, and host a staged answer belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FigureIdentity {
    session_id: String,
    process_id: String,
    host: Option<String>,
    host_id: Option<String>,
}

/// A figure's answer request held for explicit host-rendered confirmation.
struct StagedFigureAnswer {
    token: u64,
    host: Rc<NativeFigureHost>,
    answer_id: String,
    text: String,
    identity: FigureIdentity,
}

/// Host-generated confirmation text shown beside a figure before sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FigureAnswerConfirmation {
    pub token: u64,
    pub text: String,
}

/// A sandboxed MCP App's `ui/message` request held for explicit host
/// confirmation before it can be sent as an ordinary user prompt.
struct StagedMcpAppMessage {
    token: u64,
    web_token: Option<u32>,
    slot_key: String,
    text: String,
    identity: FigureIdentity,
}

#[derive(Clone)]
struct McpAppSlotState {
    sha256: String,
    host: Option<String>,
    rect: [f32; 4],
    figure: Rc<StoredMcpAppFigure>,
}

#[derive(Default)]
struct FiguresInner {
    epoch: u64,
    next_request: u64,
    next_stage: u64,
    pending: HashMap<String, Pending>,
    templates: HashMap<String, Fetch<NativeTemplatePage>>,
    stored: HashMap<String, Fetch<StoredNativeFigure>>,
    stored_mcp_apps: HashMap<String, Fetch<Rc<StoredMcpAppFigure>>>,
    instances: VecDeque<(String, Rc<NativeFigureHost>)>,
    staged: Option<StagedFigureAnswer>,
    staged_app_message: Option<StagedMcpAppMessage>,
    mcp_app_heights: HashMap<String, f32>,
    mcp_app_fullscreen: Option<String>,
    mcp_app_viewport: Option<[f32; 4]>,
    mcp_app_slots: HashMap<String, McpAppSlotState>,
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

/// Native figure runtime owned by `AppState`. Interior mutability lets a
/// view resolve and compile a figure while polling and net replies update
/// the cache through `&mut AppState`.
pub struct NativeFiguresState {
    inner: RefCell<FiguresInner>,
    waker: RefCell<Option<rune::Waker>>,
}

impl Default for NativeFiguresState {
    fn default() -> Self {
        Self {
            inner: RefCell::new(FiguresInner::new()),
            waker: RefCell::new(None),
        }
    }
}

impl NativeFiguresState {
    pub(crate) fn set_waker(&self, waker: rune::Waker) {
        *self.waker.borrow_mut() = Some(waker);
    }

    pub(crate) fn attach_waker(&self, host: &NativeFigureHost) {
        if let Some(waker) = self.waker.borrow().clone() {
            host.set_waker(waker);
        }
    }

    /// Drop every VM and cached host response, and prevent replies owed to
    /// earlier requests from landing after a thread switch or reconnect.
    pub(crate) fn reset(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.epoch = inner.epoch.wrapping_add(1);
        inner.pending.clear();
        inner.templates.clear();
        inner.stored.clear();
        inner.stored_mcp_apps.clear();
        inner.instances.clear();
        inner.staged = None;
        if let Some(staged) = inner.staged_app_message.take()
            && let Some(web_token) = staged.web_token
        {
            mcp_app_web::resolve_message(web_token, false);
            mcp_app_desktop::resolve_message(&staged.slot_key, web_token, false);
            mcp_app_android::resolve_message(&staged.slot_key, web_token, false);
        }
        inner.mcp_app_heights.clear();
        inner.mcp_app_fullscreen = None;
        inner.mcp_app_viewport = None;
        inner.mcp_app_slots.clear();
        drop(inner);
        mcp_app_web::clear();
        mcp_app_desktop::clear();
        mcp_app_android::clear();
    }
}

enum Resource<T> {
    Ready(T),
    Loading,
    Error,
}

/// Whether a string is a stored figure hash, optionally host-qualified.
pub(crate) fn stored_hash(value: &str) -> bool {
    let hash = value.rsplit_once(':').map_or(value, |(prefix, rest)| {
        if prefix.is_empty() || rest.len() != 64 {
            value
        } else {
            rest
        }
    });
    hash.len() == 64 && hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn local_hash(value: &str) -> &str {
    match value.rsplit_once(':') {
        Some((prefix, rest))
            if !prefix.is_empty()
                && rest.len() == 64
                && rest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) =>
        {
            rest
        }
        _ => value,
    }
}

fn template_page_path(host: Option<&str>, name: &str, version: u32) -> String {
    let base = format!(
        "/api/native-figure-templates/page?name={}&version={}",
        url_encode_component(name),
        version
    );
    on_host(&base, host)
}

fn stored_figure_path(host: Option<&str>, sha256: &str) -> String {
    let local = local_hash(sha256);
    on_host(&format!("/api/native-figures/{local}"), host)
}

fn stored_mcp_app_path(host: Option<&str>, sha256: &str) -> String {
    let local = local_hash(sha256);
    on_host(&format!("/api/mcp-apps/{local}"), host)
}

pub(crate) fn answer_text(request: &FigureAnswerRequest) -> String {
    if request.picks.len() == 1 && request.picks[0].item.is_none() {
        let pick = &request.picks[0];
        return format!("Answer to {}: {} ({})", request.id, pick.label, pick.value);
    }
    let lines: Vec<String> = request
        .picks
        .iter()
        .map(|pick| match &pick.item {
            Some(item) => format!("- {item}: {} ({})", pick.label, pick.value),
            None => format!("- {} ({})", pick.label, pick.value),
        })
        .collect();
    format!("Answer to {}:\n{}", request.id, lines.join("\n"))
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

    /// The host-rendered confirmation for a staged answer belonging to `host`.
    pub(crate) fn figure_answer_confirmation(
        &self,
        host: &Rc<NativeFigureHost>,
    ) -> Option<FigureAnswerConfirmation> {
        if !self.figures_can_answer() {
            return None;
        }
        let identity = self.figures_identity()?;
        let inner = self.figures.inner.borrow();
        let staged = inner.staged.as_ref()?;
        if !Rc::ptr_eq(&staged.host, host) || staged.identity != identity {
            return None;
        }
        Some(FigureAnswerConfirmation {
            token: staged.token,
            text: staged.text.clone(),
        })
    }

    fn figure_stage_answer(
        &mut self,
        host: Rc<NativeFigureHost>,
        request: FigureAnswerRequest,
    ) -> bool {
        if !self.figures_can_answer() || !valid_figure_id(&request.id) || request.picks.is_empty() {
            return false;
        }
        let Some(identity) = self.figures_identity() else {
            return false;
        };
        if self.figure_answers().contains_key(&request.id) {
            return false;
        }
        let text = answer_text(&request);
        {
            let mut inner = self.figures.inner.borrow_mut();
            if inner.staged.is_some() || host.dismissed.get() {
                return false;
            }
            inner.next_stage = inner.next_stage.wrapping_add(1);
            inner.staged = Some(StagedFigureAnswer {
                token: inner.next_stage,
                host,
                answer_id: request.id,
                text,
                identity,
            });
        }
        true
    }

    /// Explicit user confirmation of a staged answer: send its exact plain
    /// text as an ordinary prompt, unless the stage is stale, duplicate or
    /// pinned to a different session/process/host.
    pub(crate) fn figure_confirm_answer(&mut self, token: u64) -> bool {
        let matches = self
            .figures
            .inner
            .borrow()
            .staged
            .as_ref()
            .is_some_and(|staged| staged.token == token);
        if !matches {
            return false;
        }
        let Some(staged) = self.figures.inner.borrow_mut().staged.take() else {
            return false;
        };
        if !self.figures_can_answer()
            || self.figures_identity().as_ref() != Some(&staged.identity)
            || self.figure_answers().contains_key(&staged.answer_id)
        {
            return false;
        }
        self.send_figure_answer_prompt(&staged.text)
    }

    /// Cancel a staged answer. The same answer stays suppressed until a new
    /// pointer gesture so an unsolicited script loop cannot reopen it.
    pub(crate) fn figure_cancel_answer(&mut self, token: u64) -> bool {
        let matches = self
            .figures
            .inner
            .borrow()
            .staged
            .as_ref()
            .is_some_and(|staged| staged.token == token);
        if !matches {
            return false;
        }
        let mut inner = self.figures.inner.borrow_mut();
        let Some(staged) = inner.staged.take() else {
            return false;
        };
        staged.host.dismissed.set(true);
        true
    }

    /// Drop a staged answer for a thread or host that moved on, or whose
    /// answer was already sent. Returns whether state changed.
    fn figures_prune_staged(&mut self) -> bool {
        let keep = {
            let inner = self.figures.inner.borrow();
            let Some(staged) = inner.staged.as_ref() else {
                return false;
            };
            self.figures_can_answer()
                && self.figures_identity().as_ref() == Some(&staged.identity)
                && !self.figure_answers().contains_key(&staged.answer_id)
                && inner.instances.iter().any(|(_, host)| Rc::ptr_eq(host, &staged.host))
        };
        if keep {
            return false;
        }
        self.figures.inner.borrow_mut().staged = None;
        true
    }

    pub(crate) fn html_figure_ids(&self) -> impl Iterator<Item = &str> {
        self.conversation
            .older
            .rows
            .iter()
            .chain(&self.messages)
            .filter(|row| !row.tool_failed && !row.tool_running)
            .flat_map(|row| {
                row.html_figure_id.as_deref().into_iter().chain(
                    row.execute_figures
                        .iter()
                        .filter(|entry| entry.kind == FigureKind::LegacyHtml)
                        .map(|entry| entry.id.as_str()),
                )
            })
    }

    /// Every figure (native Rune or MCP App) defined in this transcript by id,
    /// latest row winning.
    pub(crate) fn figure_registry(&self) -> HashMap<String, FigureDef> {
        let mut out = HashMap::new();
        for row in self.conversation.older.rows.iter().chain(self.transcript_rows()) {
            if let Some(id) = &row.html_figure_id {
                out.remove(id);
            }
            if let Some(create) = &row.figure {
                out.insert(create.id.clone(), FigureDef::Inline(create.clone()));
            }
            for stored in &row.execute_figures {
                match stored.kind {
                    FigureKind::Native => {
                        out.insert(
                            stored.id.clone(),
                            FigureDef::Stored {
                                sha256: stored.sha256.clone(),
                            },
                        );
                    }
                    FigureKind::McpApp => {
                        out.insert(
                            stored.id.clone(),
                            FigureDef::McpApp {
                                sha256: stored.sha256.clone(),
                            },
                        );
                    }
                    FigureKind::LegacyHtml => {
                        out.remove(&stored.id);
                    }
                }
            }
        }
        out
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

    /// Full standalone URL (`/mcp-apps/{sha256}`) for opening an MCP App in a
    /// browser tab or from the native desktop/Android client.
    pub(crate) fn mcp_app_open_url(&self, sha256: &str) -> String {
        let local = local_hash(sha256);
        let host = self.conversation_figure_host();
        let path = on_host(&format!("/mcp-apps/{local}"), host.as_deref());
        let base = self.server_url.trim_end_matches('/');
        if base.is_empty() {
            path
        } else {
            format!("{base}{path}")
        }
    }

    /// Embedded URL (`/mcp-apps/{sha256}?embed=1`) loaded by the desktop CEF
    /// OSR sidecar and Android inline WebView so Rune renders the card chrome.
    pub(crate) fn mcp_app_embed_url_for_host(&self, sha256: &str, host: Option<&str>) -> String {
        let local = local_hash(sha256);
        let path = on_host(&format!("/mcp-apps/{local}"), host);
        let base = self.server_url.trim_end_matches('/');
        let url = if base.is_empty() {
            path
        } else {
            format!("{base}{path}")
        };
        if url.contains('?') {
            format!("{url}&embed=1")
        } else {
            format!("{url}?embed=1")
        }
    }

    pub(crate) fn mcp_app_slot_rect(&self, slot_key: &str) -> Option<[f32; 4]> {
        self.figures.inner.borrow().mcp_app_slots.get(slot_key).map(|slot| slot.rect)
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

    pub(crate) fn mcp_app_fullscreen_entry(&self) -> Option<(String, Rc<StoredMcpAppFigure>)> {
        let inner = self.figures.inner.borrow();
        let key = inner.mcp_app_fullscreen.as_ref()?;
        let slot = inner.mcp_app_slots.get(key)?;
        Some((key.clone(), slot.figure.clone()))
    }

    pub(crate) fn mcp_app_height(&self, slot_key: &str) -> f32 {
        self.figures
            .inner
            .borrow()
            .mcp_app_heights
            .get(slot_key)
            .copied()
            .unwrap_or(DEFAULT_MCP_APP_HEIGHT)
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub(crate) fn mcp_app_set_height(&mut self, slot_key: &str, height: f32) {
        if !height.is_finite() {
            return;
        }
        let clamped = height.clamp(MIN_MCP_APP_HEIGHT, MAX_MCP_APP_HEIGHT);
        self.figures
            .inner
            .borrow_mut()
            .mcp_app_heights
            .insert(slot_key.to_owned(), clamped);
    }

    pub(crate) fn mcp_app_is_fullscreen(&self, slot_key: &str) -> bool {
        self.figures.inner.borrow().mcp_app_fullscreen.as_deref() == Some(slot_key)
    }

    pub(crate) fn mcp_app_set_fullscreen(&mut self, slot_key: &str, fullscreen: bool) {
        let previous = {
            let mut inner = self.figures.inner.borrow_mut();
            let prev = inner.mcp_app_fullscreen.clone();
            if fullscreen {
                inner.mcp_app_fullscreen = Some(slot_key.to_owned());
            } else if inner.mcp_app_fullscreen.as_deref() == Some(slot_key) {
                inner.mcp_app_fullscreen = None;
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
        let closed = self.figures.inner.borrow_mut().mcp_app_fullscreen.take();
        if let Some(key) = closed {
            mcp_app_desktop::set_display_mode(&key, false);
            self.mcp_app_sync_web_overlays();
            true
        } else {
            false
        }
    }

    pub(crate) fn mcp_app_set_viewport(&mut self, rect: [f32; 4]) {
        self.figures.inner.borrow_mut().mcp_app_viewport = Some(rect);
        self.mcp_app_sync_web_overlays();
    }

    pub(crate) fn mcp_app_register_slot(
        &mut self,
        slot_key: String,
        figure: Rc<StoredMcpAppFigure>,
        rect: [f32; 4],
    ) {
        let host = self.conversation_figure_host();
        {
            let mut inner = self.figures.inner.borrow_mut();
            inner.mcp_app_slots.insert(
                slot_key,
                McpAppSlotState {
                    sha256: figure.sha256.clone(),
                    host,
                    rect,
                    figure,
                },
            );
        }
        self.mcp_app_sync_web_overlays();
    }

    /// Stages a sandboxed MCP App's `ui/message` for explicit host-rendered
    /// user confirmation (never sends without an explicit user click).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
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
        if inner.staged_app_message.is_some() {
            return false;
        }
        inner.next_stage = inner.next_stage.wrapping_add(1);
        inner.staged_app_message = Some(StagedMcpAppMessage {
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
        let staged = inner.staged_app_message.as_ref()?;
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
            .staged_app_message
            .as_ref()
            .is_some_and(|staged| staged.token == token);
        if !matches {
            return false;
        }
        let Some(staged) = self.figures.inner.borrow_mut().staged_app_message.take() else {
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
        let sent = self.send_figure_answer_prompt(&staged.text);
        if let Some(web_token) = staged.web_token {
            mcp_app_web::resolve_message(web_token, sent);
            mcp_app_desktop::resolve_message(&staged.slot_key, web_token, sent);
            mcp_app_android::resolve_message(&staged.slot_key, web_token, sent);
        }
        sent
    }

    pub(crate) fn mcp_app_cancel_message(&mut self, token: u64) -> bool {
        let matches = self
            .figures
            .inner
            .borrow()
            .staged_app_message
            .as_ref()
            .is_some_and(|staged| staged.token == token);
        if !matches {
            return false;
        }
        let Some(staged) = self.figures.inner.borrow_mut().staged_app_message.take() else {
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
    /// slot key (`mcp-app-{figure_id}`) as the automatic card while any later
    /// duplicate placement gets a distinct key.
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

    fn active_mcp_app_slot_keys(&self) -> std::collections::HashSet<String> {
        let registry = self.figure_registry();
        let mut placed_counts: HashMap<String, usize> = HashMap::new();
        let mut keys = std::collections::HashSet::new();
        let rows = self.conversation.older.rows.iter().chain(self.transcript_rows());
        for row in rows.clone() {
            if row.role == patterm_protocol::conversation::Role::Assistant
                && row.text.contains("[patterm_figure:")
            {
                for part in crate::views::figures::split_figure_tokens(&row.text) {
                    if let crate::views::figures::ReplyFigurePart::Figure { id } = part {
                        let occurrence = placed_counts.entry(id.clone()).or_insert(0);
                        if matches!(registry.get(&id), Some(FigureDef::McpApp { .. })) {
                            keys.insert(crate::views::figures::mcp_app_slot_key(
                                "",
                                &id,
                                *occurrence,
                            ));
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
        let active_keys = self.active_mcp_app_slot_keys();
        let (viewport, slots) = {
            let mut inner = self.figures.inner.borrow_mut();
            if let Some(fs_key) = inner.mcp_app_fullscreen.as_deref()
                && self.expanded_rows.contains(&format!("{fs_key}:source"))
            {
                inner.mcp_app_fullscreen = None;
            }
            let fullscreen_key = inner.mcp_app_fullscreen.clone();
            inner.mcp_app_slots.retain(|key, _| {
                let source_open = self.expanded_rows.contains(&format!("{key}:source"));
                !source_open
                    && (fullscreen_key.as_deref() == Some(key.as_str())
                        || active_keys.contains(key))
            });
            let slots: Vec<WebAppSlot> = inner
                .mcp_app_slots
                .iter()
                .map(|(key, slot)| WebAppSlot {
                    key: key.clone(),
                    sha256: slot.sha256.clone(),
                    host: slot.host.clone(),
                    rect: slot.rect,
                    fullscreen: fullscreen_key.as_deref() == Some(key.as_str()),
                    figure: (*slot.figure).clone(),
                })
                .collect();
            (inner.mcp_app_viewport, slots)
        };
        mcp_app_web::sync(visible, viewport, &slots);

        // Android: sync inline hardened WebView overlays over JNI.
        if cfg!(target_os = "android") {
            let host_origin = self.mcp_app_host_origin();
            let android_slots: Vec<AndroidAppSlot> = slots
                .iter()
                .map(|slot| AndroidAppSlot {
                    key: slot.key.clone(),
                    sha256: slot.sha256.clone(),
                    url: self.mcp_app_embed_url_for_host(&slot.sha256, slot.host.as_deref()),
                    host_origin: host_origin.clone(),
                    title: slot.figure.title.clone(),
                    rect: slot.rect,
                    fullscreen: slot.fullscreen,
                })
                .collect();
            mcp_app_android::sync(visible, viewport, &android_slots);
        }

        // Desktop: lazily manage CEF OSR sidecar views without reparenting.
        if !cfg!(any(target_arch = "wasm32", target_os = "android")) {
            let retained: std::collections::HashSet<String> =
                slots.iter().map(|s| s.key.clone()).collect();
            mcp_app_desktop::retain_slots(&retained);
            if !slots.is_empty() && mcp_app_desktop::is_available() {
                let host_origin = self.mcp_app_host_origin();
                let cookie = self.net.as_ref().and_then(|n| n.session_cookie());
                for slot in &slots {
                    let w = (slot.rect[2].round() as u32).max(240);
                    let h = (slot.rect[3].round() as u32).max(120);
                    let url = self.mcp_app_embed_url_for_host(&slot.sha256, slot.host.as_deref());
                    mcp_app_desktop::ensure_slot(
                        &slot.key,
                        &slot.sha256,
                        &url,
                        &host_origin,
                        cookie.clone(),
                        w,
                        h,
                        1.0,
                    );
                }
            }
        }
    }

    fn ensure_template(&self, host: Option<&str>, name: &str, version: u32) -> Resource<String> {
        let key = format!("{}:{name}@{version}", host.unwrap_or(""));
        let mut command = None;
        let state = {
            let mut inner = self.figures.inner.borrow_mut();
            match inner.templates.get(&key) {
                Some(Fetch::Ready(page)) => Resource::Ready(page.script.clone()),
                Some(Fetch::Failed) => Resource::Error,
                Some(Fetch::Loading) => Resource::Loading,
                None => {
                    if self.conn == ConnState::Live && self.net.is_some() {
                        inner.templates.insert(key.clone(), Fetch::Loading);
                        let id = inner.request_id();
                        inner.pending.insert(id.clone(), Pending::Template(key.clone()));
                        let path = template_page_path(host, name, version);
                        command = Some(NetCommand::HttpGet { id, path });
                        Resource::Loading
                    } else {
                        inner.templates.insert(key, Fetch::Failed);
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

    fn ensure_stored(&self, host: Option<&str>, sha256: &str) -> Resource<StoredNativeFigure> {
        let local = local_hash(sha256);
        if !stored_hash(local) {
            return Resource::Error;
        }
        let key = format!("{}:{local}", host.unwrap_or(""));
        let mut command = None;
        let state = {
            let mut inner = self.figures.inner.borrow_mut();
            match inner.stored.get(&key) {
                Some(Fetch::Ready(page)) => Resource::Ready(page.clone()),
                Some(Fetch::Failed) => Resource::Error,
                Some(Fetch::Loading) => Resource::Loading,
                None => {
                    if self.conn == ConnState::Live && self.net.is_some() {
                        inner.stored.insert(key.clone(), Fetch::Loading);
                        let id = inner.request_id();
                        inner.pending.insert(id.clone(), Pending::Stored(key.clone()));
                        let path = stored_figure_path(host, sha256);
                        command = Some(NetCommand::HttpGet { id, path });
                        Resource::Loading
                    } else {
                        inner.stored.insert(key, Fetch::Failed);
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

    fn ready_figure(
        &self,
        title: &str,
        script: &str,
        data: &Value,
        source_text: String,
    ) -> FigureCardData {
        let answers = self.figure_answers();
        let can_answer = self.figures_can_answer();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        title.hash(&mut hasher);
        script.hash(&mut hasher);
        source_text.hash(&mut hasher);
        serde_json::to_string(data).unwrap_or_default().hash(&mut hasher);
        can_answer.hash(&mut hasher);
        let mut answers: Vec<_> = answers.iter().collect();
        answers.sort_by(|left, right| left.0.cmp(right.0));
        for (id, text) in &answers {
            id.hash(&mut hasher);
            text.hash(&mut hasher);
        }
        let key = format!("{:016x}", hasher.finish());
        {
            let inner = self.figures.inner.borrow();
            if let Some((_, host)) = inner.instances.iter().find(|(existing, _)| *existing == key) {
                return FigureCardData::Ready(host.clone());
            }
        }
        let host = NativeFigureHost::new(
            title,
            script,
            data,
            source_text,
            answers.into_iter().map(|(id, text)| (id.clone(), text.clone())).collect(),
            can_answer,
        );
        if let Some(waker) = self.figures.waker.borrow().clone() {
            host.set_waker(waker);
        }
        let host = Rc::new(host);
        let mut inner = self.figures.inner.borrow_mut();
        while inner.instances.len() >= MAX_INSTANCES {
            inner.instances.pop_front();
        }
        inner.instances.push_back((key, host.clone()));
        FigureCardData::Ready(host)
    }

    fn template_figure(
        &self,
        host: Option<&str>,
        title: &str,
        name: &str,
        version: u32,
        data: Value,
    ) -> FigureCardData {
        let source_text = format!(
            "{name} version {version}\n\n{}",
            serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
        );
        match self.ensure_template(host, name, version) {
            Resource::Loading => FigureCardData::Loading,
            Resource::Error => FigureCardData::Error(format!(
                "Template {name} version {version} is not saved on this host."
            )),
            Resource::Ready(script) => self.ready_figure(title, &script, &data, source_text),
        }
    }

    fn stored_figure(&self, host: Option<&str>, stored: StoredNativeFigure) -> FigureCardData {
        match stored.page {
            NativeFigurePage::Script { title, script, .. } => {
                let source = script.clone();
                self.ready_figure(&title, &script, &Value::Null, source)
            }
            NativeFigurePage::Template {
                title,
                template,
                data,
                ..
            } => {
                let Some(reference) =
                    stored.template.filter(|reference| reference.name == template)
                else {
                    return FigureCardData::Error(
                        "This page's template version was not recorded, so it cannot be shown."
                            .into(),
                    );
                };
                self.template_figure(host, &title, &reference.name, reference.version, data)
            }
        }
    }

    /// Resolve one figure definition to a loading state, an error, or a
    /// live sandbox host ready to view.
    pub(crate) fn figure_card(&self, def: &FigureDef) -> FigureCardData {
        let host = self.conversation_figure_host();
        let host = host.as_deref();
        match def {
            FigureDef::Inline(create) => match &create.source {
                FigureSource::Script { script } => {
                    if script.trim().is_empty() {
                        return FigureCardData::Error(
                            "No figure script was captured for this page.".into(),
                        );
                    }
                    self.ready_figure(&create.title, script, &Value::Null, script.clone())
                }
                FigureSource::Template {
                    name,
                    version,
                    data,
                } => {
                    if let Some(version) = version {
                        return self.template_figure(
                            host,
                            &create.title,
                            name,
                            *version,
                            data.clone(),
                        );
                    }
                    // An imported history row may have lost the reply's
                    // template version; the stored copy still records it.
                    let Some(sha) = &create.sha256 else {
                        return FigureCardData::Error(
                            "This page's template version was not recorded, so it cannot be shown."
                                .into(),
                        );
                    };
                    match self.ensure_stored(host, sha) {
                        Resource::Loading => FigureCardData::Loading,
                        Resource::Error => FigureCardData::Error(
                            "This page's template version was not recorded, so it cannot be shown."
                                .into(),
                        ),
                        Resource::Ready(stored) => match &stored.template {
                            Some(reference) if reference.name == *name => self.template_figure(
                                host,
                                &create.title,
                                name,
                                reference.version,
                                data.clone(),
                            ),
                            _ => FigureCardData::Error(
                                "This page's template version was not recorded, so it cannot be shown."
                                    .into(),
                            ),
                        },
                    }
                }
            },
            FigureDef::Stored { sha256 } => match self.ensure_stored(host, sha256) {
                Resource::Loading => FigureCardData::Loading,
                Resource::Error => {
                    FigureCardData::Error("This page is not saved on this host.".into())
                }
                Resource::Ready(stored) => self.stored_figure(host, stored),
            },
            FigureDef::McpApp { .. } => {
                FigureCardData::Error("Use mcp_app_card for MCP App figures.".into())
            }
        }
    }

    /// A `figure:*` GET reply: update the template or stored-page cache. A
    /// reply from before a reset is ignored because its request id is gone.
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
        match pending {
            Pending::Template(key) => {
                let state = if ok {
                    match result.and_then(|value| serde_json::from_value(value).ok()) {
                        Some(page) => Fetch::Ready(page),
                        None => Fetch::Failed,
                    }
                } else {
                    let _ = error;
                    Fetch::Failed
                };
                inner.templates.insert(key, state);
            }
            Pending::Stored(key) => {
                let state = if ok {
                    match result.and_then(|value| serde_json::from_value(value).ok()) {
                        Some(page) => Fetch::Ready(page),
                        None => Fetch::Failed,
                    }
                } else {
                    let _ = error;
                    Fetch::Failed
                };
                inner.stored.insert(key, state);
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
                    let _ = error;
                    Fetch::Failed
                };
                inner.stored_mcp_apps.insert(key, state);
            }
        }
    }

    /// Poll running figure VMs and stage any `patterm.answer` choices for
    /// explicit host confirmation. Returns whether state changed for redraw.
    pub(crate) fn figures_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let hosts: Vec<Rc<NativeFigureHost>> = self
            .figures
            .inner
            .borrow()
            .instances
            .iter()
            .map(|(_, host)| host.clone())
            .collect();
        let mut changed = false;
        for host in &hosts {
            changed |= host.poll(now, tx);
        }
        let mut requests = Vec::new();
        for host in hosts {
            for request in host.take_pending() {
                requests.push((host.clone(), request));
            }
        }
        for (host, request) in requests {
            if self.figure_stage_answer(host, request) {
                changed = true;
            }
        }
        changed |= self.figures_prune_staged();
        // Prune stale staged MCP App messages if the session moved on.
        let keep_app_msg = {
            let inner = self.figures.inner.borrow();
            inner.staged_app_message.as_ref().is_none_or(|staged| {
                self.figures_can_answer()
                    && self.figures_identity().as_ref() == Some(&staged.identity)
            })
        };
        if !keep_app_msg
            && let Some(staged) = self.figures.inner.borrow_mut().staged_app_message.take()
        {
            if let Some(web_token) = staged.web_token {
                mcp_app_web::resolve_message(web_token, false);
                mcp_app_desktop::resolve_message(&staged.slot_key, web_token, false);
                mcp_app_android::resolve_message(&staged.slot_key, web_token, false);
            }
            changed = true;
        }
        // Drain desktop CEF OSR sidecar events.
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
        // Drain Android WebView reverse JNI events.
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
        // Sync visible MCP App inline overlays (WASM DOM, Android WebView, Desktop CEF OSR).
        self.mcp_app_sync_web_overlays();
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::figure::FigureAnswerPick;
    use crate::state::AppState;

    #[test]
    fn figure_answer_text_matches_vue_format() {
        let one = FigureAnswerRequest {
            id: "share_format".into(),
            picks: vec![FigureAnswerPick {
                item: None,
                label: "Export".into(),
                value: "export".into(),
            }],
        };
        assert_eq!(answer_text(&one), "Answer to share_format: Export (export)");
        let many = FigureAnswerRequest {
            id: "q1".into(),
            picks: vec![
                FigureAnswerPick {
                    item: Some("Colour".into()),
                    label: "Blue".into(),
                    value: "blue".into(),
                },
                FigureAnswerPick {
                    item: None,
                    label: "Yes".into(),
                    value: "yes".into(),
                },
            ],
        };
        assert_eq!(
            answer_text(&many),
            "Answer to q1:\n- Colour: Blue (blue)\n- Yes (yes)"
        );
    }

    #[test]
    fn native_figure_paths_encode_template_names_and_follow_the_host() {
        let hash = "a".repeat(64);
        assert_eq!(stored_figure_path(None, &hash), format!("/api/native-figures/{hash}"));
        assert_eq!(
            stored_figure_path(Some("mac-studio"), &hash),
            format!("/api/native-figures/{hash}?host=mac-studio")
        );
        assert_eq!(
            stored_figure_path(Some("mac-studio"), &format!("mac-studio:{hash}")),
            format!("/api/native-figures/{hash}?host=mac-studio")
        );
        assert_eq!(
            template_page_path(Some("mac studio"), "cards/verdict", 2),
            "/api/native-figure-templates/page?name=cards%2Fverdict&version=2&host=mac%20studio"
        );
    }

    #[test]
    fn inline_template_and_stored_pages_resolve_through_synthetic_replies() {
        let mut s = AppState::demo();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        let def = FigureDef::Inline(FigureCreate {
            id: "fig_t".into(),
            title: "Cards".into(),
            source: FigureSource::Template {
                name: "cards/verdict".into(),
                version: Some(2),
                data: serde_json::json!({ "n": 3 }),
            },
            height: None,
            sha256: None,
        });
        assert!(matches!(s.figure_card(&def), FigureCardData::Loading));
        let request_id = {
            let inner = s.figures.inner.borrow();
            assert_eq!(inner.pending.len(), 1);
            inner.pending.keys().next().cloned().unwrap()
        };
        assert_eq!(request_id, "figure:1:1");
        let script = r#"
const ui = require("@rune/ui");
const patterm = require("patterm");
module.exports = { render() { return ui.col([], [ui.text(`n=${patterm.data.n}`)]); } };
"#;
        s.figures_on_reply(
            &request_id,
            true,
            Some(serde_json::json!({ "script": script, "sha256": "b".repeat(64) })),
            None,
        );
        match s.figure_card(&def) {
            FigureCardData::Ready(host) => {
                assert_eq!(host.title(), "Cards");
                assert!(host.error().is_none(), "script error: {:?}", host.error());
                assert!(host.source().contains("cards/verdict version 2"));
            }
            _ => panic!("template figure did not become ready"),
        }

        // A stored page on a paired host resolves after its reply and uses
        // that host's copy of the figure.
        s.selected_project_id = Some("proj_rune".into());
        s.selected_session_id = Some("sess_mobile".into());
        assert_eq!(
            s.active_session().and_then(|session| session.host.as_deref()),
            Some("mac-studio")
        );
        let hash = "c".repeat(64);
        let stored = FigureDef::Stored {
            sha256: format!("mac-studio:{hash}"),
        };
        assert!(matches!(s.figure_card(&stored), FigureCardData::Loading));
        let request_id = {
            let inner = s.figures.inner.borrow();
            inner
                .pending
                .iter()
                .find(|(_, pending)| matches!(pending, Pending::Stored(_)))
                .map(|(id, _)| id.clone())
                .expect("stored request pending")
        };
        s.figures_on_reply(
            &request_id,
            true,
            Some(serde_json::json!({
                "page": { "title": "Stored", "script": script },
            })),
            None,
        );
        match s.figure_card(&stored) {
            FigureCardData::Ready(host) => {
                assert_eq!(host.title(), "Stored");
                assert!(host.error().is_none());
            }
            _ => panic!("stored figure did not become ready"),
        }

        // Resetting for a switch or auth change drops pending work and replies.
        s.figures.reset();
        assert!(s.figures.inner.borrow().instances.is_empty());
        s.figures_on_reply(&request_id, true, None, None);
        assert!(matches!(s.figure_card(&stored), FigureCardData::Loading));
    }

    #[test]
    fn chat_rows_capture_native_figure_calls_and_execute_refs() {
        use patterm_protocol::conversation::{Message, MessageKind, Role, Tool};
        let script =
            "module.exports = { render() { return require(\"@rune/ui\").text(\"ok\"); } };";
        let mut tool = Tool::new("mcp__patterm__figure_render");
        tool.input = Some(serde_json::json!({
            "id": "fig_1",
            "title": "Chart",
            "script": script,
        }));
        tool.result = Some(serde_json::json!({
            "ok": true,
            "ref": "[patterm_figure:fig_1]",
            "sha256": "d".repeat(64),
        }));
        tool.state = Some(serde_json::json!("completed"));
        let row = crate::state::chat_row::from_message(
            Message {
                tool: Some(tool),
                ..Message::new("tool_1", Role::Assistant, MessageKind::Tool, "")
            },
            false,
        );
        let create = row.figure.as_ref().expect("native figure call parsed");
        assert_eq!(create.id, "fig_1");
        assert_eq!(create.title, "Chart");
        assert!(matches!(create.source, FigureSource::Script { script: ref s } if s == script));

        let mut execute = Tool::new("mcp__patterm__execute");
        execute.result = Some(serde_json::json!({
            "ok": true,
            "figures": [
                { "id": "fig_2", "sha256": "e".repeat(64), "kind": "native" },
                { "id": "app_1", "sha256": "f".repeat(64), "kind": "mcp_app" },
                { "id": "html_2", "sha256": "c".repeat(64) }
            ],
        }));
        execute.state = Some(serde_json::json!("completed"));
        let executed = crate::state::chat_row::from_message(
            Message {
                tool: Some(execute),
                ..Message::new("tool_2", Role::Assistant, MessageKind::Tool, "")
            },
            false,
        );
        assert_eq!(executed.execute_figures.len(), 3);
        assert_eq!(executed.execute_figures[0].kind, FigureKind::Native);
        assert_eq!(executed.execute_figures[1].kind, FigureKind::McpApp);
        assert_eq!(executed.execute_figures[2].kind, FigureKind::LegacyHtml);
        let mut state = AppState::demo();
        state.messages.push(row);
        state.messages.push(executed);
        let mut html = Tool::new("mcp__patterm__html_render");
        html.result = Some(serde_json::json!({"ref": "[patterm_figure:html_1]"}));
        html.state = Some(serde_json::json!("completed"));
        state.conversation.older.rows.push(crate::state::chat_row::from_message(
            Message {
                tool: Some(html.clone()),
                ..Message::new("old", Role::Assistant, MessageKind::Tool, "")
            },
            false,
        ));
        html.state = Some(serde_json::json!("failed"));
        state.messages.push(crate::state::chat_row::from_message(
            Message {
                tool: Some(html),
                ..Message::new("failed", Role::Assistant, MessageKind::Tool, "")
            },
            false,
        ));
        assert_eq!(state.html_figure_ids().collect::<Vec<_>>(), ["html_1", "html_2"]);
        let registry = state.figure_registry();
        assert!(matches!(registry.get("fig_1"), Some(FigureDef::Inline(_))));
        assert!(matches!(registry.get("fig_2"), Some(FigureDef::Stored { .. })));
        assert!(matches!(registry.get("app_1"), Some(FigureDef::McpApp { .. })));
    }

    #[test]
    fn figure_answers_stage_pin_identity_and_require_explicit_confirmation() {
        let host = || {
            Rc::new(NativeFigureHost::new(
                "Native choice",
                "module.exports = { render() { return require(\"@rune/ui\").text(\"ok\"); } };",
                &serde_json::Value::Null,
                "source".into(),
                HashMap::new(),
                true,
            ))
        };
        let request = || FigureAnswerRequest {
            id: "pick".into(),
            picks: vec![FigureAnswerPick {
                item: None,
                label: "Yes".into(),
                value: "yes".into(),
            }],
        };
        let no_user_message = |s: &AppState| {
            s.messages.iter().all(|row| {
                row.role != patterm_protocol::conversation::Role::User
                    || !row.text.starts_with("Answer to ")
            })
        };
        let mut s = AppState::demo();

        let h = host();
        assert!(s.figure_stage_answer(h.clone(), request()));
        let confirmation = s.figure_answer_confirmation(&h).expect("staged for its host");
        assert_eq!(confirmation.text, "Answer to pick: Yes (yes)");
        assert!(no_user_message(&s), "staging never sends before confirmation");
        assert!(!s.figure_confirm_answer(confirmation.token + 1));
        assert!(s.figure_answer_confirmation(&h).is_some());

        // Cancel clears it, and the same script answer cannot reopen until a
        // fresh pointer press re-arms the figure.
        assert!(s.figure_cancel_answer(confirmation.token));
        assert!(s.figure_answer_confirmation(&h).is_none());
        assert!(h.dismissed.get());
        let mut changed = request();
        changed.id = "different".into();
        assert!(!s.figure_stage_answer(h.clone(), changed));
        assert!(!s.figure_stage_answer(h.clone(), request()));
        assert!(s.figure_answer_confirmation(&h).is_none());
        h.dismissed.set(false);
        assert!(s.figure_stage_answer(h.clone(), request()));
        let confirmation = s.figure_answer_confirmation(&h).expect("staged again");
        assert!(no_user_message(&s));

        // A changed session, process, or host makes the stage stale.
        s.selected_session_id = Some("sess_review".into());
        assert!(!s.figure_confirm_answer(confirmation.token));
        assert!(no_user_message(&s));
        assert!(s.figure_answer_confirmation(&h).is_none());
        s.selected_session_id = Some("sess_rune_spike".into());

        assert!(s.figure_stage_answer(h.clone(), request()));
        let confirmation = s.figure_answer_confirmation(&h).expect("staged");
        let process_before = s.active_session().unwrap().process_id.clone();
        s.sessions
            .iter_mut()
            .find(|session| session.id == "sess_rune_spike")
            .unwrap()
            .process_id = "agent_other".into();
        assert!(!s.figure_confirm_answer(confirmation.token));
        assert!(no_user_message(&s));
        s.sessions
            .iter_mut()
            .find(|session| session.id == "sess_rune_spike")
            .unwrap()
            .process_id = process_before;

        assert!(s.figure_stage_answer(h.clone(), request()));
        let confirmation = s.figure_answer_confirmation(&h).expect("staged");
        s.sessions
            .iter_mut()
            .find(|session| session.id == "sess_rune_spike")
            .unwrap()
            .host = Some("mac-studio".into());
        assert!(!s.figure_confirm_answer(confirmation.token));
        assert!(!s.figure_stage_answer(h.clone(), request()));
        s.peers.insert("mac-studio".into(), "peer-1".into());
        assert!(s.figure_stage_answer(h.clone(), request()));
        let confirmation = s.figure_answer_confirmation(&h).expect("known peer");
        s.peers.insert("mac-studio".into(), "peer-2".into());
        assert!(!s.figure_confirm_answer(confirmation.token));
        assert!(no_user_message(&s));
        s.sessions
            .iter_mut()
            .find(|session| session.id == "sess_rune_spike")
            .unwrap()
            .host = None;

        // Clearing on switch/disconnect drops the stage without sending.
        assert!(s.figure_stage_answer(h.clone(), request()));
        s.figures.reset();
        assert!(s.figure_answer_confirmation(&h).is_none());

        for blocked in 0..4 {
            assert!(s.figure_stage_answer(h.clone(), request()));
            let token = s.figure_answer_confirmation(&h).unwrap().token;
            match blocked {
                0 => s.conversation.restarting = true,
                1 => s.conversation.starting_new = true,
                2 => {
                    s.conversation.uncertain = Some(crate::state::conversation::UncertainSend {
                        message_id: "pending".into(),
                        text: "prompt".into(),
                        message: "Delivery unknown".into(),
                        command: None,
                    })
                }
                _ => s.conn = crate::state::ConnState::Live,
            }
            assert!(!s.figure_confirm_answer(token));
            assert!(no_user_message(&s));
            s.conversation.restarting = false;
            s.conversation.starting_new = false;
            s.conversation.uncertain = None;
            s.conn = crate::state::ConnState::Demo;
        }

        // Confirmation sends the exact text once; duplicates and stale tokens
        // are rejected.
        s.composer = crate::state::TextEdit::new("keep this draft");
        assert!(s.figure_stage_answer(h.clone(), request()));
        let confirmation = s.figure_answer_confirmation(&h).expect("staged");
        assert!(s.figure_confirm_answer(confirmation.token));
        let answer = s
            .messages
            .iter()
            .rev()
            .find(|row| row.role == patterm_protocol::conversation::Role::User)
            .map(|row| row.text.clone());
        assert_eq!(answer.as_deref(), Some("Answer to pick: Yes (yes)"));
        assert_eq!(s.composer.text, "keep this draft");
        assert!(!s.figure_confirm_answer(confirmation.token));
        assert!(!s.figure_stage_answer(h.clone(), request()));
        assert_eq!(
            s.messages
                .iter()
                .filter(|row| {
                    row.role == patterm_protocol::conversation::Role::User
                        && row.text.starts_with("Answer to ")
                })
                .count(),
            1
        );
    }

    #[test]
    fn stored_hashes_accept_host_qualified_ids_and_answers_filter_failed_rows() {
        let hash = "a".repeat(64);
        assert!(stored_hash(&hash));
        assert!(stored_hash(&format!("mac-studio:{hash}")));
        assert_eq!(local_hash(&format!("mac-studio:{hash}")), hash);
        assert!(!stored_hash("not-a-hash"));

        let mut state = AppState::demo();
        state.messages.push(ChatRow {
            id: "answer_row".into(),
            role: patterm_protocol::conversation::Role::User,
            kind: patterm_protocol::conversation::MessageKind::Text,
            text: "Answer to share_format: Export (export)".into(),
            ..ChatRow::default()
        });
        assert!(state.figure_answers().contains_key("share_format"));
        state.conversation.optimistic.insert("answer_row".into(), Some("failed".into()));
        assert!(!state.figure_answers().contains_key("share_format"));
    }

    #[test]
    fn mcp_apps_resolve_resize_fullscreen_and_require_message_confirmation() {
        let mut s = AppState::demo();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.server_url = "http://127.0.0.1:8787".into();
        s.conn = ConnState::Live;

        let hash = "a".repeat(64);
        assert_eq!(
            s.mcp_app_open_url(&hash),
            format!("http://127.0.0.1:8787/mcp-apps/{hash}")
        );
        assert_eq!(
            s.mcp_app_embed_url_for_host(&hash, None),
            format!("http://127.0.0.1:8787/mcp-apps/{hash}?embed=1")
        );
        assert_eq!(
            s.mcp_app_embed_url_for_host(&hash, Some("workstation")),
            format!("http://127.0.0.1:8787/mcp-apps/{hash}?host=workstation&embed=1")
        );
        assert_eq!(s.mcp_app_host_origin(), "http://127.0.0.1:8787");
        assert!(matches!(s.mcp_app_card(&hash), McpAppCardData::Loading));
        let request_id = {
            let inner = s.figures.inner.borrow();
            inner
                .pending
                .iter()
                .find(|(_, pending)| matches!(pending, Pending::McpApp(_)))
                .map(|(id, _)| id.clone())
                .expect("mcp app fetch pending")
        };
        s.figures_on_reply(
            &request_id,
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
                assert_eq!(fig.tool_name, "show_chart");
                fig
            }
            _ => panic!("MCP App figure did not become ready"),
        };

        // Registered web overlay slots must survive idle figures_poll ticks
        // while the MCP App remains in the conversation, deduplicate when a
        // reply places the token, survive when loaded in older.rows, and drop
        // once Source opens.
        s.messages.push(ChatRow {
            id: "exec_slot".into(),
            role: patterm_protocol::conversation::Role::Assistant,
            kind: patterm_protocol::conversation::MessageKind::Tool,
            execute_figures: vec![crate::state::types::FigureStoredRef {
                id: "app_slot".into(),
                sha256: hash.clone(),
                kind: FigureKind::McpApp,
            }],
            ..ChatRow::default()
        });
        s.mcp_app_register_slot(
            "mcp-app-app_slot".into(),
            ready_fig.clone(),
            [10.0, 20.0, 600.0, 320.0],
        );
        let mut tx = rune::Tx::default();
        for _ in 0..10 {
            s.figures_poll(0.0, &mut tx);
        }
        assert!(
            s.figures.inner.borrow().mcp_app_slots.contains_key("mcp-app-app_slot"),
            "idle polls must not evict an active MCP App web overlay slot"
        );
        // Once an assistant reply places `[patterm_figure:app_slot]`, the
        // first explicit placement preserves the exact same `mcp-app-app_slot`
        // slot key so the mounted iframe (and any unsaved user input inside it)
        // is retained and repositioned rather than torn down and recreated.
        s.messages.push(ChatRow {
            id: "reply_place".into(),
            role: patterm_protocol::conversation::Role::Assistant,
            kind: patterm_protocol::conversation::MessageKind::Text,
            text: "Placed:\n\n[patterm_figure:app_slot]\n".into(),
            ..ChatRow::default()
        });
        s.figures_poll(0.0, &mut tx);
        assert_eq!(s.figures.inner.borrow().mcp_app_slots.len(), 1);
        assert!(
            s.figures.inner.borrow().mcp_app_slots.contains_key("mcp-app-app_slot"),
            "placing the figure token must keep the same mounted slot key"
        );
        // Opening Source drops the overlay slot.
        s.expanded_rows.insert("mcp-app-app_slot:source".into());
        s.figures_poll(0.0, &mut tx);
        assert!(
            !s.figures.inner.borrow().mcp_app_slots.contains_key("mcp-app-app_slot"),
            "opening Source must drop the inline web overlay slot"
        );
        s.expanded_rows.remove("mcp-app-app_slot:source");

        // Independent captures with identical SHA values keep distinct slot keys.
        s.messages.push(ChatRow {
            id: "exec_slot_2".into(),
            role: patterm_protocol::conversation::Role::Assistant,
            kind: patterm_protocol::conversation::MessageKind::Tool,
            execute_figures: vec![crate::state::types::FigureStoredRef {
                id: "app_slot_2".into(),
                sha256: hash.clone(),
                kind: FigureKind::McpApp,
            }],
            ..ChatRow::default()
        });
        s.mcp_app_register_slot(
            "mcp-app-app_slot".into(),
            ready_fig.clone(),
            [10.0, 40.0, 600.0, 320.0],
        );
        s.mcp_app_register_slot(
            "mcp-app-app_slot_2".into(),
            ready_fig.clone(),
            [10.0, 400.0, 600.0, 320.0],
        );
        s.figures_poll(0.0, &mut tx);
        assert!(s.figures.inner.borrow().mcp_app_slots.contains_key("mcp-app-app_slot"));
        assert!(s.figures.inner.borrow().mcp_app_slots.contains_key("mcp-app-app_slot_2"));

        // Earlier-page MCP Apps stored in `conversation.older.rows` stay active.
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
        s.mcp_app_register_slot("mcp-app-app_older".into(), ready_fig, [10.0, 10.0, 600.0, 320.0]);
        s.figures_poll(0.0, &mut tx);
        assert!(
            s.figures.inner.borrow().mcp_app_slots.contains_key("mcp-app-app_older"),
            "MCP App loaded in conversation.older.rows must remain active"
        );

        // Height clamping and fullscreen toggle.
        s.mcp_app_set_height("slot_1", 20.0);
        assert_eq!(s.mcp_app_height("slot_1"), MIN_MCP_APP_HEIGHT);
        s.mcp_app_set_height("slot_1", 5000.0);
        assert_eq!(s.mcp_app_height("slot_1"), MAX_MCP_APP_HEIGHT);
        s.mcp_app_set_fullscreen("slot_1", true);
        assert!(s.mcp_app_is_fullscreen("slot_1"));
        assert!(s.mcp_app_close_fullscreen());
        assert!(!s.mcp_app_is_fullscreen("slot_1"));

        // Mobile home screen hides MCP App overlays even when the conversation
        // tab and session remain populated after pressing Back.
        s.startup.phone.set(Some(true));
        s.mobile_screen = crate::state::types::MobileScreen::Detail;
        assert!(s.mcp_apps_visible_for_web());
        s.open_mobile_home();
        assert!(!s.mcp_apps_visible_for_web());
        s.mobile_screen = crate::state::types::MobileScreen::Detail;
        assert!(s.mcp_apps_visible_for_web());

        // `ui/message` stages for explicit host confirmation and pins identity.
        s.conn = ConnState::Demo;
        assert!(s.mcp_app_stage_message("slot_1", "Apply filter 7d".into(), None));
        let confirm = s.mcp_app_message_confirmation("slot_1").expect("staged app message");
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
    }
}
