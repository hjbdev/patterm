//! Central per-request permission evaluation state machine, short-lived session
//! allow cache, flicker/notification suppression, and forward-only SQLite
//! decision logging for Patterm Auto mode.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use patterm_history::Redactor;
use patterm_protocol::auto_permissions::{
    AutoPermissionDecisionRow, AutoPermissionDecisionsPage, AutoPermissionDecisionsQuery,
    AutoPermissionMode, AutoPermissionSettings, AutoPermissionStats,
};
use patterm_protocol::conversation::{AutoApprovedEntry, DeliveryStatus, Snapshot};
use patterm_protocol::harness_host::PermissionReply;
use sha2::{Digest as _, Sha256};
use tokio::task::AbortHandle;

use super::classifier::DecisionClassifierClient;
use super::policy::{
    DialogueEntry, EvalContext, PrefilterDecision, ScoreDecision, build_classifier_state,
    extract_dialogue, extract_orchestrator_user_context, fingerprint_sha256, prefilter,
    score_verdict,
};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::mcp::permissions::Approvals;
use crate::time::{iso, now_iso};
use crate::util::lock;

const SESSION_CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_APPROVED_SUMMARY_PER_PROCESS: usize = 50;
const MAX_LOG_ROWS: i64 = 2_000;
const MAX_LOG_AGE_DAYS: i64 = 14;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RequestKey {
    process_id: String,
    request_id: String,
    fingerprint: String,
}

enum RequestState {
    Evaluating { abort: AbortHandle },
    ApprovedAuto { abort: Option<AbortHandle> },
    Escalated { reason: String, decision_id: String },
    Shadowed { decision_id: String },
}

/// Unclipped permission fields carried into async redaction so secrets crossing
/// the 140-char preview boundary are redacted before any truncation occurs.
#[derive(Clone)]
struct SummarySource {
    action: String,
    command: Option<String>,
    first_resource: Option<String>,
}

impl SummarySource {
    fn from_ctx(ctx: &EvalContext) -> Self {
        let p = &ctx.permission;
        if let Some(mcp) = &ctx.mcp {
            let action = if p.action.contains(&mcp.tool_name) {
                p.action.clone()
            } else {
                format!("{}: {}.{}", p.action, mcp.server_name, mcp.tool_name)
            };
            // Never log serialized/clipped MCP tool argument previews (`p.resources`) in the
            // decision log or auto-approved summary, so quoted/escaped or truncated tool args
            // cannot leak credentials.
            return Self {
                action,
                command: None,
                first_resource: None,
            };
        }
        if Approvals::handles(&p.id) {
            return Self {
                action: p.action.clone(),
                command: None,
                first_resource: None,
            };
        }
        Self {
            action: p.action.clone(),
            command: p.command.clone(),
            first_resource: p.resources.first().cloned(),
        }
    }

    fn format_redacted(&self, redactor: &Redactor) -> String {
        let action = redactor.redact(Some(&self.action)).text;
        let action_trimmed = action.trim();
        if let Some(cmd) = self.command.as_deref().filter(|s| !s.trim().is_empty()) {
            let masked = redactor.redact(Some(cmd)).text;
            let line = masked.lines().next().unwrap_or(&masked).trim();
            let clipped: String = line.chars().take(140).collect();
            if action_trimmed.is_empty()
                || action_trimmed == masked.trim()
                || action_trimmed == line
            {
                return clipped;
            }
            return format!("{action_trimmed}: {clipped}");
        }
        if let Some(first) = self
            .first_resource
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let masked = redactor.redact(Some(first)).text;
            let clipped: String = masked.chars().take(140).collect();
            if action_trimmed.is_empty() || action_trimmed == masked.trim() {
                return clipped;
            }
            return format!("{action_trimmed}: {clipped}");
        }
        action_trimmed.chars().take(160).collect()
    }
}

struct CachedAllow {
    reason: String,
    expires_at: Instant,
}

#[derive(Default)]
struct BrokerInner {
    requests: HashMap<RequestKey, RequestState>,
    /// Index of latest fingerprint seen for `(process_id, request_id)` so
    /// withdrawals, user clicks, and snapshot filtering find entries in O(1).
    latest_fingerprint: HashMap<(String, String), String>,
    /// Session allow cache keyed by `sha256(session_id|turn_boundary|fingerprint)`.
    allow_cache: HashMap<String, CachedAllow>,
    /// Per-session cache keys for targeted invalidation on turn boundary or stop.
    session_cache_keys: HashMap<String, HashSet<String>>,
    /// Recent auto-approved entries per process for the collapsible UI summary.
    approved_history: HashMap<String, VecDeque<AutoApprovedEntry>>,
    /// Incremented on every Auto mode settings change so in-flight evaluations
    /// from an earlier mode or scope can never auto-approve.
    settings_generation: u64,
}

/// Central permission broker attached to `AppState`.
#[derive(Default)]
pub struct PermissionBroker {
    inner: Mutex<BrokerInner>,
    redactor: Redactor,
}

impl PermissionBroker {
    /// Observes a snapshot's permissions and starts evaluations for any new
    /// requests when Patterm Auto mode is `Shadow` or `On` for this session.
    /// Mutates `snapshot` in place to:
    /// - withhold requests currently `Evaluating` or `ApprovedAuto` (keeping
    ///   `status = Working` and `auto_reviewing = true` when all permissions
    ///   are withheld so UI cards, notifications, and `ParentRequests` never
    ///   flicker),
    /// - annotate escalated cards with `auto_reason` and hide native `Always
    ///   allow` (`always = Some(false)`) when Auto mode manages the harness
    ///   (keeping `Always allow` on Patterm's own `patterm_mcp_perm_*` cards),
    /// - attach `auto_managed` and `auto_approved`.
    #[allow(clippy::too_many_arguments)]
    pub fn process_snapshot(
        &self,
        app: &App,
        process_id: &str,
        session_id: &str,
        harness: &str,
        session_role: &str,
        cwd: &str,
        project_name: &str,
        worktrees: &[String],
        parent_process_id: Option<&str>,
        untrusted_external_context: bool,
        settings: &AutoPermissionSettings,
        snapshot: &mut Snapshot,
    ) {
        // Always observe the latest snapshot (even when Off/excluded) so deferred
        // Antigravity toggles clear only on native mode confirmation and never stick.
        app.auto_permissions.observe_snapshot(process_id, snapshot);

        let evaluates = settings.evaluates_harness(harness, session_role);
        let manages = settings.manages_harness(harness, session_role);
        let is_on = evaluates && settings.mode == AutoPermissionMode::On;

        // Prune withdrawn requests and abort any orphaned evaluations.
        let active_ids: HashSet<String> =
            snapshot.permissions.iter().map(|p| p.id.clone()).collect();
        self.prune_withdrawn(process_id, &active_ids);

        if !evaluates {
            snapshot.auto_managed =
                (manages && !app.auto_permissions.is_process_unapplied(process_id)).then_some(true);
            snapshot.auto_reviewing = None;
            snapshot.auto_approved = self.approved_entries(process_id);
            return;
        }

        let trusted_dialogue = extract_dialogue(&snapshot.messages, parent_process_id, false);
        let untrusted_dialogue = extract_dialogue(&snapshot.messages, parent_process_id, true);
        let turn_boundary = snapshot.last_turn_boundary_at.clone().unwrap_or_default();

        let mut visible = Vec::with_capacity(snapshot.permissions.len());
        let mut any_evaluating = false;
        let mut any_withheld = false;

        for mut perm in std::mem::take(&mut snapshot.permissions) {
            let mcp = Approvals::handles(&perm.id)
                .then(|| app.approvals.inspect_pending(&perm.id))
                .flatten();
            let perm_untrusted = untrusted_external_context
                || mcp.as_ref().is_some_and(|m| m.untrusted_external_context);
            let dialogue = if perm_untrusted {
                &untrusted_dialogue
            } else {
                &trusted_dialogue
            };
            let ctx = EvalContext {
                harness: harness.to_owned(),
                session_role: session_role.to_owned(),
                project_name: project_name.to_owned(),
                cwd: cwd.to_owned(),
                worktrees: worktrees.to_vec(),
                parent_process_id: parent_process_id.map(str::to_owned),
                untrusted_external_context: perm_untrusted,
                original_user_request: dialogue.original_user_request.clone(),
                latest_user_prompt: dialogue.latest_user_prompt.clone(),
                recent_assistant_intent: dialogue.recent_assistant_intent.clone(),
                recent_dialogue: dialogue.recent_dialogue.clone(),
                orchestrator_user_context: Vec::new(),
                permission: perm.clone(),
                mcp,
            };
            let fingerprint = fingerprint_sha256(&ctx);
            let key = RequestKey {
                process_id: process_id.to_owned(),
                request_id: perm.id.clone(),
                fingerprint: fingerprint.clone(),
            };

            let state_tag = {
                let mut guard = lock(&self.inner);
                if let Some(prev_fp) = guard
                    .latest_fingerprint
                    .get(&(process_id.to_owned(), perm.id.clone()))
                    .cloned()
                    && prev_fp != fingerprint
                {
                    let old_key = RequestKey {
                        process_id: process_id.to_owned(),
                        request_id: perm.id.clone(),
                        fingerprint: prev_fp,
                    };
                    if let Some(RequestState::Evaluating { abort }) =
                        guard.requests.remove(&old_key)
                    {
                        abort.abort();
                    }
                }
                guard.latest_fingerprint.insert(
                    (process_id.to_owned(), perm.id.clone()),
                    fingerprint.clone(),
                );

                match guard.requests.get(&key) {
                    Some(RequestState::Evaluating { .. }) => Some(Observed::Evaluating),
                    Some(RequestState::ApprovedAuto { .. }) => Some(Observed::ApprovedAuto),
                    Some(RequestState::Escalated { reason, .. }) => {
                        Some(Observed::Escalated(reason.clone()))
                    }
                    Some(RequestState::Shadowed { .. }) => Some(Observed::Shadowed),
                    None => None,
                }
            };

            let observed = match state_tag {
                Some(obs) => obs,
                None => self.start_evaluation(
                    app,
                    key,
                    session_id.to_owned(),
                    turn_boundary.clone(),
                    ctx,
                    settings.clone(),
                ),
            };

            match observed {
                Observed::Evaluating if is_on => {
                    any_evaluating = true;
                    any_withheld = true;
                }
                Observed::ApprovedAuto if is_on => {
                    any_withheld = true;
                }
                Observed::Escalated(reason) if is_on => {
                    perm.auto_reason = Some(reason);
                    if manages && !Approvals::handles(&perm.id) {
                        perm.always = Some(false);
                        perm.always_label = None;
                    }
                    visible.push(perm);
                }
                _ => {
                    // Shadow mode (or unmanaged): card remains visible immediately.
                    if manages && !Approvals::handles(&perm.id) {
                        perm.always = Some(false);
                        perm.always_label = None;
                    }
                    visible.push(perm);
                }
            }
        }

        snapshot.permissions = visible;
        if snapshot.permissions.is_empty()
            && any_withheld
            && snapshot.questions.is_empty()
            && snapshot.forms.is_empty()
            && snapshot.status == DeliveryStatus::Permission
        {
            snapshot.status = DeliveryStatus::Working;
        }
        snapshot.auto_managed =
            (manages && !app.auto_permissions.is_process_unapplied(process_id)).then_some(true);
        snapshot.auto_reviewing = any_evaluating.then_some(true);
        snapshot.auto_approved = self.approved_entries(process_id);
    }

    fn start_evaluation(
        &self,
        app: &App,
        key: RequestKey,
        session_id: String,
        turn_boundary: String,
        ctx: EvalContext,
        settings: AutoPermissionSettings,
    ) -> Observed {
        let is_on = settings.mode == AutoPermissionMode::On;
        let cache_key = session_cache_key(&session_id, &turn_boundary, &key.fingerprint);
        let generation = lock(&self.inner).settings_generation;

        // 1. Check short-lived session allow cache (On mode only, never in
        // untrusted external context; Shadow runs full eval).
        if is_on
            && !ctx.untrusted_external_context
            && let Some(reason) = self.cached_allow(&cache_key)
        {
            let app_clone = app.clone();
            let key_clone = key.clone();
            let summary = SummarySource::from_ctx(&ctx);
            let tool_kind = ctx.permission.tool_kind.clone();
            let harness = ctx.harness.clone();
            let session_role = ctx.session_role.clone();
            let handle = tokio::spawn(async move {
                Self::finish_auto_allow(
                    app_clone,
                    key_clone,
                    generation,
                    session_id,
                    harness,
                    session_role,
                    summary,
                    tool_kind,
                    "session_cache".into(),
                    reason,
                    Some(0),
                    None,
                )
                .await;
            });
            {
                let mut guard = lock(&self.inner);
                guard.requests.insert(
                    key,
                    RequestState::ApprovedAuto {
                        abort: Some(handle.abort_handle()),
                    },
                );
            }
            return Observed::ApprovedAuto;
        }

        // 2. Deterministic prefilter (hard-escalate / hard-allow) — zero network.
        match prefilter(&ctx, &self.redactor) {
            PrefilterDecision::HardEscalate { rule, reason } => {
                let decision_id = format!("auto_{}", uuid::Uuid::new_v4());
                let decision_str = if is_on {
                    "escalated"
                } else {
                    "shadow_would_escalate"
                };
                {
                    let mut guard = lock(&self.inner);
                    guard.requests.insert(
                        key.clone(),
                        if is_on {
                            RequestState::Escalated {
                                reason: reason.clone(),
                                decision_id: decision_id.clone(),
                            }
                        } else {
                            RequestState::Shadowed {
                                decision_id: decision_id.clone(),
                            }
                        },
                    );
                }
                let app_clone = app.clone();
                let summary = SummarySource::from_ctx(&ctx);
                let row = DecisionInsert {
                    id: decision_id,
                    process_id: key.process_id.clone(),
                    session_id: Some(session_id),
                    harness: ctx.harness,
                    request_id: key.request_id.clone(),
                    mode: settings.mode.as_str().to_owned(),
                    decision: decision_str.to_owned(),
                    reason: reason.clone(),
                    source: format!("rule:{rule}"),
                    action_summary: String::new(),
                    tool_kind: ctx.permission.tool_kind,
                    latency_ms: Some(0),
                    probabilities_json: None,
                };
                tokio::spawn(async move {
                    let _ = insert_decision_redacted(&app_clone, row, summary).await;
                });
                return if is_on {
                    Observed::Escalated(reason)
                } else {
                    Observed::Shadowed
                };
            }
            PrefilterDecision::HardAllow { rule, reason } => {
                if is_on {
                    self.store_cached_allow(&session_id, cache_key, reason.clone());
                    let app_clone = app.clone();
                    let key_clone = key.clone();
                    let summary = SummarySource::from_ctx(&ctx);
                    let tool_kind = ctx.permission.tool_kind.clone();
                    let harness = ctx.harness.clone();
                    let session_role = ctx.session_role.clone();
                    let handle = tokio::spawn(async move {
                        Self::finish_auto_allow(
                            app_clone,
                            key_clone,
                            generation,
                            session_id,
                            harness,
                            session_role,
                            summary,
                            tool_kind,
                            format!("rule:{rule}"),
                            reason,
                            Some(0),
                            None,
                        )
                        .await;
                    });
                    {
                        let mut guard = lock(&self.inner);
                        guard.requests.insert(
                            key,
                            RequestState::ApprovedAuto {
                                abort: Some(handle.abort_handle()),
                            },
                        );
                    }
                    return Observed::ApprovedAuto;
                } else {
                    let decision_id = format!("auto_{}", uuid::Uuid::new_v4());
                    {
                        let mut guard = lock(&self.inner);
                        guard.requests.insert(
                            key.clone(),
                            RequestState::Shadowed {
                                decision_id: decision_id.clone(),
                            },
                        );
                    }
                    let app_clone = app.clone();
                    let summary = SummarySource::from_ctx(&ctx);
                    let row = DecisionInsert {
                        id: decision_id,
                        process_id: key.process_id.clone(),
                        session_id: Some(session_id),
                        harness: ctx.harness,
                        request_id: key.request_id.clone(),
                        mode: settings.mode.as_str().to_owned(),
                        decision: "shadow_would_approve".to_owned(),
                        reason,
                        source: format!("rule:{rule}"),
                        action_summary: String::new(),
                        tool_kind: ctx.permission.tool_kind,
                        latency_ms: Some(0),
                        probabilities_json: None,
                    };
                    tokio::spawn(async move {
                        let _ = insert_decision_redacted(&app_clone, row, summary).await;
                    });
                    return Observed::Shadowed;
                }
            }
            PrefilterDecision::NeedsClassifier => {}
        }

        // 3. Async System One classifier evaluation.
        let app_clone = app.clone();
        let key_clone = key.clone();
        let handle = tokio::spawn(async move {
            Self::run_classifier(
                app_clone, key_clone, generation, session_id, cache_key, ctx, settings,
            )
            .await;
        });
        let abort = handle.abort_handle();
        {
            let mut guard = lock(&self.inner);
            guard
                .requests
                .insert(key, RequestState::Evaluating { abort });
        }
        if is_on {
            Observed::Evaluating
        } else {
            Observed::Shadowed
        }
    }

    async fn run_classifier(
        app: App,
        key: RequestKey,
        generation: u64,
        session_id: String,
        cache_key: String,
        mut ctx: EvalContext,
        settings: AutoPermissionSettings,
    ) {
        let is_on = settings.mode == AutoPermissionMode::On;
        let Ok(redactor) = fresh_redactor(&app).await else {
            Self::settle_escalated(
                &app,
                &key,
                generation,
                &session_id,
                &ctx,
                settings.mode,
                "rule:secret_redactor_unavailable".into(),
                "Could not load stored secrets to check request payload".into(),
                Some(0),
                None,
                None,
            )
            .await;
            return;
        };

        // For subagents, attach the nearest human-facing ancestor orchestrator's
        // recent user turns and inherit untrusted external context if any
        // ancestor is currently acting on an external MCP event.
        if !ctx.untrusted_external_context
            && let Some(parent_pid) = ctx.parent_process_id.as_deref()
        {
            let (ancestor_untrusted, orchestrator_turns) =
                resolve_orchestrator_context(&app, parent_pid).await;
            if ancestor_untrusted {
                ctx.untrusted_external_context = true;
                ctx.original_user_request = None;
                ctx.latest_user_prompt = None;
                ctx.recent_dialogue.clear();
                ctx.orchestrator_user_context.clear();
                if let PrefilterDecision::HardEscalate { rule, reason } = prefilter(&ctx, &redactor)
                {
                    Self::settle_escalated(
                        &app,
                        &key,
                        generation,
                        &session_id,
                        &ctx,
                        settings.mode,
                        format!("rule:{rule}"),
                        reason,
                        Some(0),
                        None,
                        Some(&redactor),
                    )
                    .await;
                    return;
                }
            } else {
                ctx.orchestrator_user_context = orchestrator_turns;
            }
        }

        let state_payload = match build_classifier_state(&ctx, &redactor) {
            Ok(payload) => payload,
            Err(rule) => {
                Self::settle_escalated(
                    &app,
                    &key,
                    generation,
                    &session_id,
                    &ctx,
                    settings.mode,
                    format!("rule:{rule}"),
                    "Request contains a credential or secret pattern".into(),
                    Some(0),
                    None,
                    Some(&redactor),
                )
                .await;
                return;
            }
        };

        let endpoint = settings.resolved_endpoint();
        let api_key = app.auto_permissions.resolve_api_key(&app, &settings).await;
        let Some((api_key, _source)) = api_key else {
            Self::settle_escalated(
                &app,
                &key,
                generation,
                &session_id,
                &ctx,
                settings.mode,
                "classifier:no_key".into(),
                "No Auto mode API key configured".into(),
                Some(0),
                None,
                Some(&redactor),
            )
            .await;
            return;
        };

        let eval = app
            .auto_permissions
            .classifier
            .evaluate(
                &app.http,
                &endpoint,
                &api_key,
                &settings.model,
                &state_payload,
            )
            .await;

        match eval {
            Ok((verdict, latency_ms)) => {
                let probs_json = serde_json::to_string(&verdict).ok();
                match score_verdict(&verdict, settings.effective_thresholds()) {
                    ScoreDecision::Allow { reason } => {
                        if is_on {
                            // Never auto-approve if settings changed while the classifier was in flight.
                            let live_allows = app
                                .auto_permissions
                                .settings(&app.db)
                                .await
                                .is_ok_and(|live| {
                                    live.mode == AutoPermissionMode::On
                                        && live.evaluates_harness(&ctx.harness, &ctx.session_role)
                                });
                            if !live_allows {
                                return;
                            }
                            {
                                let mut guard = lock(&app.auto_permissions.broker.inner);
                                if guard.settings_generation != generation {
                                    return;
                                }
                                let Some(RequestState::Evaluating { abort }) =
                                    guard.requests.remove(&key)
                                else {
                                    return;
                                };
                                guard.requests.insert(
                                    key.clone(),
                                    RequestState::ApprovedAuto { abort: Some(abort) },
                                );
                            }
                            if !ctx.untrusted_external_context {
                                app.auto_permissions.broker.store_cached_allow(
                                    &session_id,
                                    cache_key,
                                    reason.clone(),
                                );
                            }
                            let summary = SummarySource::from_ctx(&ctx);
                            Self::finish_auto_allow(
                                app,
                                key,
                                generation,
                                session_id,
                                ctx.harness,
                                ctx.session_role,
                                summary,
                                ctx.permission.tool_kind,
                                format!("classifier:{}", settings.model),
                                reason,
                                Some(latency_ms),
                                probs_json,
                            )
                            .await;
                        } else {
                            let decision_id = format!("auto_{}", uuid::Uuid::new_v4());
                            {
                                let mut guard = lock(&app.auto_permissions.broker.inner);
                                if guard.settings_generation != generation {
                                    return;
                                }
                                guard.requests.insert(
                                    key.clone(),
                                    RequestState::Shadowed {
                                        decision_id: decision_id.clone(),
                                    },
                                );
                            }
                            let shadow_summary = action_summary(&ctx, &redactor);
                            let _ = insert_decision(
                                &app.db,
                                DecisionInsert {
                                    id: decision_id,
                                    process_id: key.process_id,
                                    session_id: Some(session_id),
                                    harness: ctx.harness,
                                    request_id: key.request_id,
                                    mode: settings.mode.as_str().to_owned(),
                                    decision: "shadow_would_approve".to_owned(),
                                    reason: redactor.redact(Some(&reason)).text,
                                    source: format!("classifier:{}", settings.model),
                                    action_summary: shadow_summary,
                                    tool_kind: ctx.permission.tool_kind,
                                    latency_ms: Some(latency_ms),
                                    probabilities_json: probs_json,
                                },
                            )
                            .await;
                        }
                    }
                    ScoreDecision::Escalate { reason } => {
                        Self::settle_escalated(
                            &app,
                            &key,
                            generation,
                            &session_id,
                            &ctx,
                            settings.mode,
                            format!("classifier:{}", settings.model),
                            reason,
                            Some(latency_ms),
                            probs_json,
                            Some(&redactor),
                        )
                        .await;
                    }
                }
            }
            Err(error) => {
                Self::settle_escalated(
                    &app,
                    &key,
                    generation,
                    &session_id,
                    &ctx,
                    settings.mode,
                    "classifier:error".into(),
                    error.to_string(),
                    None,
                    None,
                    Some(&redactor),
                )
                .await;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_auto_allow(
        app: App,
        key: RequestKey,
        generation: u64,
        session_id: String,
        harness: String,
        session_role: String,
        summary: SummarySource,
        tool_kind: Option<String>,
        source: String,
        reason: String,
        latency_ms: Option<u64>,
        probabilities_json: Option<String>,
    ) {
        // Perform all async prep (redaction + live DB settings read) BEFORE the final
        // synchronous generation gate so there is no await gap before sending `Once`.
        let (safe_action, safe_reason) = match fresh_redactor(&app).await {
            Ok(redactor) => (
                summary.format_redacted(&redactor),
                redactor.redact(Some(&reason)).text,
            ),
            Err(()) => ("[REDACTED]".to_owned(), reason),
        };
        let still_on = app
            .auto_permissions
            .settings(&app.db)
            .await
            .is_ok_and(|live| {
                live.mode == AutoPermissionMode::On
                    && live.evaluates_harness(&harness, &session_role)
            });
        if !still_on || lock(&app.auto_permissions.broker.inner).settings_generation != generation {
            return;
        }

        // Always respond `Once` ONLY (never `Always`) when auto-approving.
        let replied = app
            .agents
            .reply_permission_auto(&app, &key.process_id, &key.request_id)
            .await;
        match replied {
            Ok(()) => {
                let entry = AutoApprovedEntry {
                    request_id: key.request_id.clone(),
                    action: safe_action.clone(),
                    reason: safe_reason.clone(),
                    at: now_iso(),
                };
                app.auto_permissions
                    .broker
                    .record_approved_entry(&key.process_id, entry);
                let _ = insert_decision(
                    &app.db,
                    DecisionInsert {
                        id: format!("auto_{}", uuid::Uuid::new_v4()),
                        process_id: key.process_id.clone(),
                        session_id: Some(session_id),
                        harness,
                        request_id: key.request_id,
                        mode: "on".to_owned(),
                        decision: "approved_auto".to_owned(),
                        reason: safe_reason,
                        source,
                        action_summary: safe_action,
                        tool_kind,
                        latency_ms,
                        probabilities_json,
                    },
                )
                .await;
                app.agents.resync(&app, &key.process_id).await;
            }
            Err(error) => {
                tracing::debug!(
                    process = %key.process_id,
                    request = %key.request_id,
                    %error,
                    "auto-approve reply did not land (request may already be settled)"
                );
                {
                    let mut guard = lock(&app.auto_permissions.broker.inner);
                    guard.requests.remove(&key);
                }
                app.agents.resync(&app, &key.process_id).await;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn settle_escalated(
        app: &App,
        key: &RequestKey,
        generation: u64,
        session_id: &str,
        ctx: &EvalContext,
        mode: AutoPermissionMode,
        source: String,
        reason: String,
        latency_ms: Option<u64>,
        probabilities_json: Option<String>,
        redactor: Option<&Redactor>,
    ) {
        let is_on = mode == AutoPermissionMode::On;
        let decision_id = format!("auto_{}", uuid::Uuid::new_v4());
        {
            let mut guard = lock(&app.auto_permissions.broker.inner);
            if guard.settings_generation != generation {
                return;
            }
            if is_on
                && !matches!(
                    guard.requests.get(key),
                    Some(RequestState::Evaluating { .. })
                )
            {
                return;
            }
            guard.requests.insert(
                key.clone(),
                if is_on {
                    RequestState::Escalated {
                        reason: reason.clone(),
                        decision_id: decision_id.clone(),
                    }
                } else {
                    RequestState::Shadowed {
                        decision_id: decision_id.clone(),
                    }
                },
            );
        }
        let (safe_summary, safe_reason) = match redactor {
            Some(r) => (action_summary(ctx, r), r.redact(Some(&reason)).text),
            None => match fresh_redactor(app).await {
                Ok(r) => (action_summary(ctx, &r), r.redact(Some(&reason)).text),
                Err(()) => ("[REDACTED]".to_owned(), reason),
            },
        };
        let _ = insert_decision(
            &app.db,
            DecisionInsert {
                id: decision_id,
                process_id: key.process_id.clone(),
                session_id: Some(session_id.to_owned()),
                harness: ctx.harness.clone(),
                request_id: key.request_id.clone(),
                mode: mode.as_str().to_owned(),
                decision: if is_on {
                    "escalated".to_owned()
                } else {
                    "shadow_would_escalate".to_owned()
                },
                reason: safe_reason,
                source,
                action_summary: safe_summary,
                tool_kind: ctx.permission.tool_kind.clone(),
                latency_ms,
                probabilities_json,
            },
        )
        .await;
        if is_on {
            app.agents
                .refresh_after_auto_escalation(app, &key.process_id, session_id)
                .await;
        }
    }

    /// Records the user's actual click (`once` / `always` / `reject`) on an
    /// escalated or shadowed permission prompt.
    pub async fn record_user_reply(
        &self,
        db: &Database,
        process_id: &str,
        request_id: &str,
        reply: &PermissionReply,
    ) {
        let decision_id = {
            let guard = lock(&self.inner);
            guard
                .latest_fingerprint
                .get(&(process_id.to_owned(), request_id.to_owned()))
                .and_then(|fp| {
                    guard.requests.get(&RequestKey {
                        process_id: process_id.to_owned(),
                        request_id: request_id.to_owned(),
                        fingerprint: fp.clone(),
                    })
                })
                .and_then(|state| match state {
                    RequestState::Escalated { decision_id, .. }
                    | RequestState::Shadowed { decision_id } => Some(decision_id.clone()),
                    _ => None,
                })
        };
        let reply_str = match reply {
            PermissionReply::Once => "once",
            PermissionReply::Always => "always",
            PermissionReply::Reject { .. } => "reject",
        };
        let now = now_iso();
        if let Some(id) = decision_id {
            let _ = sqlx::query(
                "update auto_permission_decisions set user_reply = ?, user_replied_at = ? where id = ?",
            )
            .bind(reply_str)
            .bind(&now)
            .bind(&id)
            .execute(db.write())
            .await;
        } else {
            let _ = sqlx::query(
                "update auto_permission_decisions
                 set user_reply = ?, user_replied_at = ?
                 where id = (
                   select id from auto_permission_decisions
                   where process_id = ? and request_id = ? and user_reply is null
                   order by created_at desc limit 1
                 )",
            )
            .bind(reply_str)
            .bind(&now)
            .bind(process_id)
            .bind(request_id)
            .execute(db.write())
            .await;
        }
    }

    /// Cancels all in-flight evaluations for `process_id` and invalidates its
    /// session allow cache (called on stop, exit, or interrupt).
    pub fn cancel_process(&self, process_id: &str, session_id: Option<&str>) {
        let mut guard = lock(&self.inner);
        let keys: Vec<RequestKey> = guard
            .requests
            .keys()
            .filter(|k| k.process_id == process_id)
            .cloned()
            .collect();
        for key in keys {
            if let Some(RequestState::Evaluating { abort }) = guard.requests.remove(&key) {
                abort.abort();
            }
        }
        guard
            .latest_fingerprint
            .retain(|(pid, _), _| pid != process_id);
        if let Some(sid) = session_id {
            invalidate_session_cache_locked(&mut guard, sid);
        }
    }

    /// Invalidates the session allow cache on a turn boundary.
    pub fn on_turn_boundary(&self, session_id: &str) {
        let mut guard = lock(&self.inner);
        invalidate_session_cache_locked(&mut guard, session_id);
    }

    /// Invalidates all cached session allows, increments the settings
    /// generation, and aborts every in-flight evaluation so an evaluation
    /// started under a previous mode or scope can never auto-approve after a
    /// switch to Off, Shadow, or harness/routine exclusion.
    pub fn on_settings_changed(&self, _mode: AutoPermissionMode) {
        let mut guard = lock(&self.inner);
        guard.settings_generation = guard.settings_generation.wrapping_add(1);
        guard.allow_cache.clear();
        guard.session_cache_keys.clear();
        for (_, state) in guard.requests.drain() {
            match state {
                RequestState::Evaluating { abort }
                | RequestState::ApprovedAuto { abort: Some(abort) } => abort.abort(),
                _ => {}
            }
        }
        guard.latest_fingerprint.clear();
    }

    pub fn approved_entries(&self, process_id: &str) -> Vec<AutoApprovedEntry> {
        lock(&self.inner)
            .approved_history
            .get(process_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn record_approved_entry(&self, process_id: &str, entry: AutoApprovedEntry) {
        let mut guard = lock(&self.inner);
        let q = guard
            .approved_history
            .entry(process_id.to_owned())
            .or_default();
        if q.len() >= MAX_APPROVED_SUMMARY_PER_PROCESS {
            q.pop_front();
        }
        q.push_back(entry);
    }

    fn prune_withdrawn(&self, process_id: &str, active_ids: &HashSet<String>) {
        let mut guard = lock(&self.inner);
        let stale: Vec<RequestKey> = guard
            .requests
            .keys()
            .filter(|k| k.process_id == process_id && !active_ids.contains(&k.request_id))
            .cloned()
            .collect();
        for key in stale {
            if let Some(RequestState::Evaluating { abort }) = guard.requests.remove(&key) {
                abort.abort();
            }
        }
        guard
            .latest_fingerprint
            .retain(|(pid, rid), _| pid != process_id || active_ids.contains(rid));
    }

    fn cached_allow(&self, cache_key: &str) -> Option<String> {
        let mut guard = lock(&self.inner);
        if let Some(entry) = guard.allow_cache.get(cache_key) {
            if Instant::now() < entry.expires_at {
                return Some(entry.reason.clone());
            }
            guard.allow_cache.remove(cache_key);
        }
        None
    }

    fn store_cached_allow(&self, session_id: &str, cache_key: String, reason: String) {
        let mut guard = lock(&self.inner);
        guard.allow_cache.insert(
            cache_key.clone(),
            CachedAllow {
                reason,
                expires_at: Instant::now() + SESSION_CACHE_TTL,
            },
        );
        guard
            .session_cache_keys
            .entry(session_id.to_owned())
            .or_default()
            .insert(cache_key);
    }
}

enum Observed {
    Evaluating,
    ApprovedAuto,
    Escalated(String),
    Shadowed,
}

fn invalidate_session_cache_locked(guard: &mut BrokerInner, session_id: &str) {
    if let Some(keys) = guard.session_cache_keys.remove(session_id) {
        for key in keys {
            guard.allow_cache.remove(&key);
        }
    }
}

fn session_cache_key(session_id: &str, turn_boundary: &str, fingerprint: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(session_id.as_bytes());
    hasher.update(b"|");
    hasher.update(turn_boundary.as_bytes());
    hasher.update(b"|");
    hasher.update(fingerprint.as_bytes());
    hex::encode(hasher.finalize())
}

/// Walks up `parent_process_id` (bounded, cycle-safe) to inherit any ancestor
/// untrusted external context and extract the nearest human-facing ancestor's
/// recent user turns for subagent Auto mode evaluations.
async fn resolve_orchestrator_context(
    app: &App,
    start_parent_pid: &str,
) -> (bool, Vec<DialogueEntry>) {
    let mut current = Some(start_parent_pid.to_owned());
    let mut visited = HashSet::new();
    let mut orchestrator_turns = Vec::new();
    for _ in 0..6 {
        let Some(pid) = current.take() else {
            break;
        };
        if !visited.insert(pid.clone()) {
            break;
        }
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            "select s.bot_id, p.parent_process_id
             from processes p
             left join sessions s on s.process_id = p.id
             where p.id = ?
             order by s.started_at desc
             limit 1",
        )
        .bind(&pid)
        .fetch_optional(app.db.read())
        .await
        .ok()
        .flatten();
        let (bot_id, next_parent) = row.unwrap_or((None, None));
        if app
            .bots
            .has_external_context(&app.db, bot_id.as_deref(), &pid)
            .await
        {
            return (true, Vec::new());
        }
        if orchestrator_turns.is_empty()
            && let Some(messages) = app.agents.peek_messages(app, &pid).await
        {
            let turns = extract_orchestrator_user_context(&messages, next_parent.as_deref());
            if !turns.is_empty() {
                orchestrator_turns = turns;
            }
        }
        current = next_parent;
    }
    (false, orchestrator_turns)
}

fn action_summary(ctx: &EvalContext, redactor: &Redactor) -> String {
    SummarySource::from_ctx(ctx).format_redacted(redactor)
}

/// Loads current vault secret values (plus any stored Auto mode classifier API
/// key) into a fresh [`Redactor`] and refreshes the broker's cached redactor.
/// Returns `Err(())` if vault secrets cannot be loaded so callers fail closed.
pub(crate) async fn fresh_redactor(app: &App) -> Result<Redactor, ()> {
    let mut known = app.secrets.known_values(&app.db).await.map_err(|_| ())?;
    if let Ok(Some(api_key)) = app.auto_permissions.read_stored_key(&app.db).await {
        known.push(api_key);
    }
    app.auto_permissions
        .broker
        .redactor
        .use_known_values(&known);
    let redactor = Redactor::default();
    redactor.use_known_values(&known);
    Ok(redactor)
}

async fn insert_decision_redacted(
    app: &App,
    mut row: DecisionInsert,
    summary: SummarySource,
) -> AppResult<()> {
    match fresh_redactor(app).await {
        Ok(redactor) => {
            row.action_summary = summary.format_redacted(&redactor);
            row.reason = redactor.redact(Some(&row.reason)).text;
        }
        Err(()) => {
            row.action_summary = "[REDACTED]".to_owned();
        }
    }
    insert_decision(&app.db, row).await
}

struct DecisionInsert {
    id: String,
    process_id: String,
    session_id: Option<String>,
    harness: String,
    request_id: String,
    mode: String,
    decision: String,
    reason: String,
    source: String,
    action_summary: String,
    tool_kind: Option<String>,
    latency_ms: Option<u64>,
    probabilities_json: Option<String>,
}

async fn insert_decision(db: &Database, row: DecisionInsert) -> AppResult<()> {
    let now = now_iso();
    sqlx::query(
        "insert into auto_permission_decisions (
            id, created_at, process_id, session_id, harness, request_id,
            mode, decision, reason, source, action_summary, tool_kind,
            latency_ms, probabilities_json
         ) values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.id)
    .bind(&now)
    .bind(&row.process_id)
    .bind(row.session_id.as_deref())
    .bind(&row.harness)
    .bind(&row.request_id)
    .bind(&row.mode)
    .bind(&row.decision)
    .bind(&row.reason)
    .bind(&row.source)
    .bind(&row.action_summary)
    .bind(row.tool_kind.as_deref())
    .bind(row.latency_ms.map(|v| i64::try_from(v).unwrap_or(i64::MAX)))
    .bind(row.probabilities_json.as_deref())
    .execute(db.write())
    .await?;

    // Prune to MAX_LOG_ROWS and MAX_LOG_AGE_DAYS.
    if let Ok(cutoff) = Timestamp::now().checked_sub(jiff::Span::new().hours(MAX_LOG_AGE_DAYS * 24))
    {
        let _ = sqlx::query("delete from auto_permission_decisions where created_at < ?")
            .bind(iso(cutoff))
            .execute(db.write())
            .await;
    }
    let _ = sqlx::query(
        "delete from auto_permission_decisions
         where id not in (
           select id from auto_permission_decisions
           order by created_at desc, rowid desc
           limit ?
         )",
    )
    .bind(MAX_LOG_ROWS)
    .execute(db.write())
    .await;
    Ok(())
}

/// Lists recent decision log entries for Settings > Auto mode.
pub async fn list_decisions(
    db: &Database,
    query: &AutoPermissionDecisionsQuery,
) -> AppResult<AutoPermissionDecisionsPage> {
    let limit = i64::from(query.limit.unwrap_or(50).clamp(1, 200));
    let offset = i64::from(query.offset.unwrap_or(0));

    #[derive(sqlx::FromRow)]
    struct Row {
        id: String,
        created_at: String,
        process_id: String,
        session_id: Option<String>,
        harness: String,
        request_id: String,
        mode: String,
        decision: String,
        reason: String,
        source: String,
        action_summary: String,
        tool_kind: Option<String>,
        latency_ms: Option<i64>,
        probabilities_json: Option<String>,
        user_reply: Option<String>,
        user_replied_at: Option<String>,
    }

    let (rows, total): (Vec<Row>, i64) = if let Some(process_id) = query.process_id.as_deref() {
        let rows = sqlx::query_as::<_, Row>(
            "select id, created_at, process_id, session_id, harness, request_id,
                    mode, decision, reason, source, action_summary, tool_kind,
                    latency_ms, probabilities_json, user_reply, user_replied_at
             from auto_permission_decisions
             where process_id = ?
             order by created_at desc, rowid desc
             limit ? offset ?",
        )
        .bind(process_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(db.read())
        .await?;
        let total: i64 = sqlx::query_scalar(
            "select count(*) from auto_permission_decisions where process_id = ?",
        )
        .bind(process_id)
        .fetch_one(db.read())
        .await?;
        (rows, total)
    } else {
        let rows = sqlx::query_as::<_, Row>(
            "select id, created_at, process_id, session_id, harness, request_id,
                    mode, decision, reason, source, action_summary, tool_kind,
                    latency_ms, probabilities_json, user_reply, user_replied_at
             from auto_permission_decisions
             order by created_at desc, rowid desc
             limit ? offset ?",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(db.read())
        .await?;
        let total: i64 = sqlx::query_scalar("select count(*) from auto_permission_decisions")
            .fetch_one(db.read())
            .await?;
        (rows, total)
    };

    Ok(AutoPermissionDecisionsPage {
        items: rows
            .into_iter()
            .map(|r| AutoPermissionDecisionRow {
                id: r.id,
                created_at: r.created_at,
                process_id: r.process_id,
                session_id: r.session_id,
                harness: r.harness,
                request_id: r.request_id,
                mode: r.mode,
                decision: r.decision,
                reason: r.reason,
                source: r.source,
                action_summary: r.action_summary,
                tool_kind: r.tool_kind,
                latency_ms: r.latency_ms.and_then(|v| u64::try_from(v).ok()),
                probabilities_json: r.probabilities_json,
                user_reply: r.user_reply,
                user_replied_at: r.user_replied_at,
            })
            .collect(),
        total: u64::try_from(total).unwrap_or(0),
    })
}

/// Computes summary counts over `auto_permission_decisions`.
pub async fn decision_stats(db: &Database) -> AppResult<AutoPermissionStats> {
    #[derive(sqlx::FromRow)]
    struct Bucket {
        decision: String,
        count: i64,
    }
    let rows = sqlx::query_as::<_, Bucket>(
        "select decision, count(*) as count from auto_permission_decisions group by decision",
    )
    .fetch_all(db.read())
    .await?;
    let mut stats = AutoPermissionStats::default();
    for row in rows {
        let count = u64::try_from(row.count).unwrap_or(0);
        stats.total = stats.total.saturating_add(count);
        match row.decision.as_str() {
            "approved_auto" => stats.approved_auto = count,
            "escalated" => stats.escalated = count,
            "shadow_would_approve" => stats.shadow_would_approve = count,
            "shadow_would_escalate" => stats.shadow_would_escalate = count,
            _ => {}
        }
    }
    Ok(stats)
}

/// Exports all stored `auto_permission_decisions` rows as newline-delimited JSON.
pub async fn export_decisions_jsonl(db: &Database) -> AppResult<String> {
    let page = list_decisions(
        db,
        &AutoPermissionDecisionsQuery {
            limit: Some(200),
            offset: Some(0),
            process_id: None,
        },
    )
    .await?;
    let mut out = String::new();
    for item in &page.items {
        if let Ok(line) = serde_json::to_string(item) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    let mut offset = page.items.len() as u32;
    while u64::from(offset) < page.total && offset < 2_000 {
        let next = list_decisions(
            db,
            &AutoPermissionDecisionsQuery {
                limit: Some(200),
                offset: Some(offset),
                process_id: None,
            },
        )
        .await?;
        if next.items.is_empty() {
            break;
        }
        offset = offset.saturating_add(next.items.len() as u32);
        for item in &next.items {
            if let Ok(line) = serde_json::to_string(item) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    Ok(out)
}

/// Exposes the classifier client reference for tests.
pub fn _assert_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<PermissionBroker>();
    check::<Arc<DecisionClassifierClient>>();
}
