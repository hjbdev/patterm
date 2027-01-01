//! Cross-harness conversation handoff modal state and RPC lifecycle.
//!
//! Supports handing off either a live (or recently exited) top-level Integrated
//! agent (`patterm:agent:handoff` over WebSocket) or an imported historical
//! conversation (`POST /api/history/handoff`). Runs the 3-beat center-takeover
//! animation concurrently with the server RPC, holds gracefully at the halo
//! beat if the launch is still finishing, flashes lock-in on completion, and
//! opens the new handed-off session automatically.

use std::time::Duration;

use patterm_protocol::harnesses::HarnessId;
use rune::Tx;
use rune_kit::ComboboxState;
use serde_json::{Value, json};

use crate::net::NetCommand;
use crate::state::{AppState, ConnState, Tab};

/// Total duration of the takeover glide + lock-in beat (seconds).
const TAKEOVER_DURATION_S: f64 = 1.15;
/// Progress where the target rests in the center halo while awaiting RPC completion.
const HOLD_PROGRESS: f64 = 0.84;
/// How long the emerald lock-in check lingers before closing and navigating (seconds).
const SETTLE_HOLD_S: f64 = 0.36;

/// What conversation is being handed off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffSource {
    LiveAgent {
        session_id: String,
        process_id: String,
        project_id: String,
        from_harness: String,
        from_model: Option<String>,
        title: String,
        working: bool,
    },
    HistoryConversation {
        conversation_id: String,
        project_id: String,
        from_harness: String,
        title: String,
    },
}

impl HandoffSource {
    pub fn from_harness(&self) -> &str {
        match self {
            Self::LiveAgent { from_harness, .. } => from_harness,
            Self::HistoryConversation { from_harness, .. } => from_harness,
        }
    }

    pub fn project_id(&self) -> &str {
        match self {
            Self::LiveAgent { project_id, .. } => project_id,
            Self::HistoryConversation { project_id, .. } => project_id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum HandoffPhase {
    #[default]
    Idle,
    /// RPC is in flight and/or takeover glide is advancing (`0.0..=1.0`).
    Running {
        request_id: String,
        started_at: Option<f64>,
        progress: f32,
        /// Filled once the server returns the new `session_id` (or offline demo completes).
        launched_session_id: Option<String>,
    },
    /// Lock-in completed; briefly showing the emerald check before closing & opening.
    Settling {
        started_at: Option<f64>,
        launched_session_id: Option<String>,
    },
}

#[derive(Clone, Debug, Default)]
pub struct HandoffModalState {
    pub open: bool,
    pub source: Option<HandoffSource>,
    pub target: Option<HarnessId>,
    /// Selected model ID, or empty string for harness default.
    pub model: String,
    /// Selected reasoning level, or empty string for default.
    pub reasoning: String,
    pub model_combo: ComboboxState,
    pub reasoning_combo: ComboboxState,
    pub phase: HandoffPhase,
    pub error: Option<String>,
    pub seq: u64,
}

impl HandoffModalState {
    pub fn is_busy(&self) -> bool {
        matches!(
            self.phase,
            HandoffPhase::Running { .. } | HandoffPhase::Settling { .. }
        )
    }

    /// Animation progress in `0.0..=1.0` for the Center Takeover stage.
    pub fn progress(&self) -> f32 {
        match &self.phase {
            HandoffPhase::Idle => 0.0,
            HandoffPhase::Running { progress, .. } => *progress,
            HandoffPhase::Settling { .. } => 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.open = false;
        self.source = None;
        self.phase = HandoffPhase::Idle;
        self.error = None;
        self.model_combo = ComboboxState::default();
        self.reasoning_combo = ComboboxState::default();
    }
}

impl AppState {
    /// Opens the Handoff modal for the currently selected live agent session.
    pub fn open_handoff_active(&mut self) {
        let Some(sess) = self.active_session().cloned() else {
            return;
        };
        self.open_handoff_session(&sess.id);
    }

    /// Opens the Handoff modal for a specific session ID (from sidebar menu or active thread).
    pub fn open_handoff_session(&mut self, session_id: &str) {
        let Some(sess) = self.sessions.iter().find(|s| s.id == session_id).cloned() else {
            return;
        };
        if sess.process_id.is_empty() || sess.parent_id.is_some() {
            return;
        }
        let working = sess.status == "running" && sess.activity.is_working();
        let from_model = self
            .conversation
            .snapshot
            .as_ref()
            .filter(|_| self.selected_session_id.as_deref() == Some(session_id))
            .and_then(|snap| {
                snap.controls
                    .selectors
                    .iter()
                    .find(|sel| sel.id == "model")
                    .map(|sel| sel.value.clone())
                    .filter(|v| !v.is_empty() && v != "default")
            })
            .or_else(|| sess.model.clone());
        self.open_handoff_modal(HandoffSource::LiveAgent {
            session_id: sess.id,
            process_id: sess.process_id,
            project_id: sess.project_id,
            from_harness: sess.harness,
            from_model,
            title: sess.title,
            working,
        });
    }

    /// Opens the Handoff modal for an imported historical conversation.
    pub fn open_handoff_history(&mut self, conversation_id: &str) {
        let Some(entry) = self.context.history_entry(conversation_id).cloned() else {
            return;
        };
        let project_id = self.context_project_id().unwrap_or_default();
        if project_id.is_empty() {
            return;
        }
        self.open_handoff_modal(HandoffSource::HistoryConversation {
            conversation_id: entry.id.clone(),
            project_id,
            from_harness: entry.provider.clone(),
            title: entry.display_title().to_owned(),
        });
    }

    fn open_handoff_modal(&mut self, source: HandoffSource) {
        let harnesses = self.handoff_harnesses();
        let from_id = HarnessId::parse(source.from_harness());
        let default_target = harnesses
            .iter()
            .copied()
            .find(|h| Some(*h) != from_id)
            .or_else(|| harnesses.first().copied())
            .unwrap_or(HarnessId::Codex);

        self.handoff.open = true;
        self.handoff.source = Some(source);
        self.handoff.phase = HandoffPhase::Idle;
        self.handoff.error = None;
        self.handoff.model_combo = ComboboxState::default();
        self.handoff.reasoning_combo = ComboboxState::default();
        self.select_handoff_harness(default_target);
    }

    pub fn close_handoff_modal(&mut self) {
        if self.handoff.is_busy() {
            return;
        }
        self.handoff.reset();
    }

    /// Installed harnesses available as handoff targets (or all four in offline demo).
    pub fn handoff_harnesses(&self) -> Vec<HarnessId> {
        let installed = self.launch_harnesses();
        if installed.is_empty() {
            HarnessId::ALL.to_vec()
        } else {
            installed
        }
    }

    /// Model choices `(id, label)` for the selected target harness.
    pub fn handoff_model_options(&self, harness: HarnessId) -> Vec<(String, String)> {
        let models = self.launch_models_for(harness);
        if !models.is_empty() {
            let mut out: Vec<(String, String)> = models
                .iter()
                .map(|m| {
                    let label = if m.label.is_empty() {
                        m.id.clone()
                    } else {
                        m.label.clone()
                    };
                    (m.id.clone(), label)
                })
                .collect();
            out.insert(0, (String::new(), "Default".to_owned()));
            return out;
        }
        // On a live server, never fabricate unverified fallback model IDs when
        // model discovery returned nothing; let the harness CLI use its own default.
        let mut out = vec![(String::new(), "Default".to_owned())];
        if self.conn == ConnState::Live {
            return out;
        }
        // Offline demo-mode placeholders only.
        let defaults: &[(&str, &str)] = match harness {
            HarnessId::Codex => &[
                ("gpt-5.4", "GPT-5.4"),
                ("gpt-5.4-mini", "GPT-5.4 Mini"),
                ("o3", "o3"),
            ],
            HarnessId::Claude => &[
                ("claude-opus-4-6", "Claude Opus 4.6"),
                ("claude-sonnet-4-6", "Claude Sonnet 4.6"),
            ],
            HarnessId::Agy => &[
                ("gemini-3-pro", "Gemini 3 Pro"),
                ("gemini-3-flash", "Gemini 3 Flash"),
            ],
            HarnessId::OpenCode => &[
                ("openai/gpt-5.4", "GPT-5.4"),
                ("anthropic/claude-sonnet-4-6", "Claude Sonnet 4.6"),
            ],
        };
        for (id, label) in defaults {
            out.push(((*id).to_owned(), (*label).to_owned()));
        }
        out
    }

    /// Reasoning level choices `(value, label)` for the selected harness & model.
    pub fn handoff_reasoning_options(
        &self,
        harness: HarnessId,
        model: &str,
    ) -> Vec<(String, String)> {
        let model_opt = (!model.is_empty()).then_some(model);
        let levels = self.launch_reasoning_levels(harness, model_opt);
        let mut out = vec![(String::new(), "Default".to_owned())];
        if !levels.is_empty() {
            for level in levels {
                out.push((level.clone(), title_case(&level)));
            }
            return out;
        }
        if self.launch_models_for(harness).is_empty() {
            for level in ["low", "medium", "high"] {
                out.push((level.to_owned(), title_case(level)));
            }
        }
        out
    }

    pub fn select_handoff_harness(&mut self, harness: HarnessId) {
        self.handoff.target = Some(harness);
        self.handoff.error = None;
        self.handoff.model_combo = ComboboxState::default();
        self.handoff.reasoning_combo = ComboboxState::default();

        // Pick default preset's model/reasoning when configured and present,
        // otherwise stay on CLI Default ("") so we never send an unverified ID.
        let profile = self.selected_launch_profile(harness, 0);
        let models = self.handoff_model_options(harness);
        self.handoff.model = profile
            .model
            .filter(|m| models.iter().any(|(id, _)| id == m))
            .unwrap_or_default();

        let levels = self.handoff_reasoning_options(harness, &self.handoff.model);
        self.handoff.reasoning = profile
            .reasoning
            .filter(|r| levels.iter().any(|(id, _)| id == r))
            .unwrap_or_default();
    }

    pub fn select_handoff_model(&mut self, model: String) {
        self.handoff.model = model;
        self.handoff.model_combo = ComboboxState::default();
        self.handoff.error = None;
        if let Some(harness) = self.handoff.target {
            let levels = self.handoff_reasoning_options(harness, &self.handoff.model);
            if !levels.iter().any(|(id, _)| id == &self.handoff.reasoning) {
                self.handoff.reasoning.clear();
            }
        }
    }

    pub fn select_handoff_reasoning(&mut self, reasoning: String) {
        self.handoff.reasoning = reasoning;
        self.handoff.reasoning_combo = ComboboxState::default();
        self.handoff.error = None;
    }

    /// Starts the handoff: launches the real RPC (or offline demo animation)
    /// concurrently with the 3-beat center-takeover transition.
    pub fn submit_handoff(&mut self) {
        if !self.handoff.open || self.handoff.is_busy() {
            return;
        }
        let Some(source) = self.handoff.source.clone() else {
            return;
        };
        let Some(target) = self.handoff.target else {
            return;
        };
        self.handoff.error = None;
        self.handoff.model_combo = ComboboxState::default();
        self.handoff.reasoning_combo = ComboboxState::default();
        self.handoff.seq = self.handoff.seq.wrapping_add(1);
        let request_id = format!("handoff:{}", self.handoff.seq);

        let model = (!self.handoff.model.is_empty()).then(|| self.handoff.model.clone());
        let reasoning =
            (!self.handoff.reasoning.is_empty()).then(|| self.handoff.reasoning.clone());

        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                self.handoff.error = Some("Not connected to server.".into());
                return;
            };
            match &source {
                HandoffSource::LiveAgent {
                    process_id,
                    project_id,
                    ..
                } => {
                    net.send(NetCommand::Rpc {
                        id: request_id.clone(),
                        tool: "patterm:agent:handoff".into(),
                        arguments: json!({
                            "process_id": process_id,
                            "project_id": project_id,
                            "harness": target,
                            "model": model,
                            "reasoning": reasoning,
                            "force": false,
                            "keep_original": false,
                        }),
                    });
                }
                HandoffSource::HistoryConversation {
                    conversation_id,
                    project_id,
                    ..
                } => {
                    net.send(NetCommand::HttpPost {
                        id: request_id.clone(),
                        path: "/api/history/handoff".into(),
                        body: Some(json!({
                            "conversation_id": conversation_id,
                            "project_id": project_id,
                            "harness": target,
                            "model": model,
                            "reasoning": reasoning,
                        })),
                    });
                }
            }
            self.handoff.phase = HandoffPhase::Running {
                request_id,
                started_at: None,
                progress: 0.0,
                launched_session_id: None,
            };
        } else {
            // Demo mode: run the takeover animation cleanly without hitting a live host.
            self.handoff.phase = HandoffPhase::Running {
                request_id,
                started_at: None,
                progress: 0.0,
                launched_session_id: Some(String::new()),
            };
        }
    }

    pub(crate) fn on_handoff_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let matches_active = matches!(
            &self.handoff.phase,
            HandoffPhase::Running { request_id, .. } if request_id == id
        );
        if !matches_active {
            return;
        }
        if !ok {
            self.handoff.phase = HandoffPhase::Idle;
            self.handoff.error = Some(error.unwrap_or_else(|| "Handoff failed.".into()));
            return;
        }
        let session_id = result
            .as_ref()
            .and_then(|v| v.get("session_id").or_else(|| v.get("sessionId")))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default();
        if let HandoffPhase::Running {
            launched_session_id,
            ..
        } = &mut self.handoff.phase
        {
            *launched_session_id = Some(session_id);
        }
    }

    /// Advances the center-takeover animation and navigates to the new session
    /// once both the RPC and lock-in beat finish.
    pub(crate) fn handoff_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        if !self.handoff.open {
            return false;
        }
        match &mut self.handoff.phase {
            HandoffPhase::Idle => false,
            HandoffPhase::Running {
                started_at,
                progress,
                launched_session_id,
                ..
            } => {
                let start = *started_at.get_or_insert(now);
                let raw = ((now - start) / TAKEOVER_DURATION_S).clamp(0.0, 1.0);
                let rpc_done = launched_session_id.is_some();
                if !rpc_done {
                    // Advance smoothly up to HOLD_PROGRESS and gently wait for the RPC.
                    let clamped = (raw as f32).min(HOLD_PROGRESS as f32);
                    *progress = clamped;
                    tx.wake_after(Duration::from_millis(16));
                    true
                } else if raw >= 1.0 {
                    let launched = launched_session_id.clone();
                    self.handoff.phase = HandoffPhase::Settling {
                        started_at: Some(now),
                        launched_session_id: launched,
                    };
                    tx.wake_after(Duration::from_millis(16));
                    true
                } else {
                    *progress = raw as f32;
                    tx.wake_after(Duration::from_millis(16));
                    true
                }
            }
            HandoffPhase::Settling {
                started_at,
                launched_session_id,
            } => {
                let start = *started_at.get_or_insert(now);
                if now - start >= SETTLE_HOLD_S {
                    let session = launched_session_id.clone().filter(|s| !s.is_empty());
                    self.handoff.reset();
                    if let Some(session_id) = session {
                        self.open_launched(session_id);
                        self.tab = Tab::Conversation;
                    }
                    true
                } else {
                    tx.wake_after(Duration::from_millis(16));
                    false
                }
            }
        }
    }
}

fn title_case(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_opencode_defaults_to_cli_default_when_catalog_empty() {
        let mut state = AppState::live();
        state.conn = ConnState::Live;
        state.select_handoff_harness(HarnessId::OpenCode);
        assert_eq!(state.handoff.model, "");
        assert_eq!(
            state.handoff_model_options(HarnessId::OpenCode),
            vec![(String::new(), "Default".to_owned())]
        );
    }
}
