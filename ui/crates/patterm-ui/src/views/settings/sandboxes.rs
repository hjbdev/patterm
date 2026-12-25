//! Settings › Experimental › Sandboxes (Sprites): per-host opt-in, write-only
//! Sprites token entry, default placement, concurrency limit (`1..=50`, default `5`),
//! and existing sandbox workspaces (accessible even after disabling).

use patterm_protocol::sandboxes::{
    SandboxSourceKind, SandboxState, SandboxWorkspace, SessionPlacement,
};
use rune::{Autofill, El, col, row, text};
use rune_kit::{Badge, BadgeVariant, Kit, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, ty};
use crate::state::AppState;
use crate::state::routines::now_secs;
use crate::state::sandboxes::{
    sandbox_phase_label, sandbox_state_label, source_kind_label,
};
use crate::state::settings::bounded_value;
use crate::state::settings::sandboxes::TokenForceConfirm;
use crate::state::usage::ago_label;

use super::{
    Fit, harness_label, settings_list, settings_row, settings_section, subtle_badge,
};

pub(super) const DESCRIPTION: &str = "Run Claude or Codex agents in isolated Sprites sandboxes from an empty folder or a committed Git repository. Settings apply per host; turning this off only stops new sandbox launches and keeps existing sandboxes accessible.";

pub(super) fn sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let sb = &s.settings.sandboxes;
    let view = sb.view.as_ref();
    let supported = view.is_none_or(|v| v.supported);

    // 1. Experimental opt-in
    let enabled = view.is_some_and(|v| v.settings.enabled);
    let mut toggle = forms::switch_only(
        enabled,
        "Enable Sprites sandboxes",
        |st: &mut AppState| st.settings_sandboxes_toggle_enabled(),
        k,
    )
    .key("settings-sandboxes-enabled");
    if view.is_none() || !supported || sb.saving {
        toggle = toggle.disabled(true).opacity(0.5);
    }

    let mut opt_in_body = col().w_full().gap(12.0);
    if let Some(v) = view
        && !v.supported
    {
        opt_in_body = opt_in_body.child(
            text("This host does not support Sprites sandboxes. Upgrade Patterm on this host to enable them.")
                .key("settings-sandboxes-unsupported")
                .role("status")
                .font(ty::caption())
                .color(c.warning)
                .wrap(),
        );
    }
    opt_in_body = opt_in_body.child(settings_row(
        "Enable Sprites sandboxes",
        Some(
            "Opt in on this host to show the Run on (Local / New sandbox) selector when launching Claude or Codex agents. Disabling keeps existing sandboxes accessible."
                .into(),
        ),
        toggle,
        true,
        fit,
    ));
    let opt_in = settings_section(
        "sandboxes-opt-in",
        "Experimental",
        Some("Per-host opt-in for isolated Sprites workspaces."),
        None,
        opt_in_body,
        fit,
    );

    // 2. Write-only Sprites token
    let token_status = match view {
        None => subtle_badge("Loading…", k),
        Some(v) if v.token_configured && v.token_readable => Badge::new("Configured")
            .variant(BadgeVariant::Success)
            .build(k),
        Some(v) if v.token_configured && !v.token_readable => Badge::new("Re-enter required")
            .variant(BadgeVariant::Warning)
            .build(k),
        Some(_) => subtle_badge("Not configured", k),
    };
    let token_meta = match view {
        Some(v) if v.token_configured && !v.token_readable => {
            "The saved Sprites token cannot be decrypted on this host. Enter a new token to restore access to existing sandboxes and launch new ones."
                .to_owned()
        }
        Some(v) if v.token_configured => match v.token_updated_at.as_deref() {
            Some(at) => format!(
                "Write-only: saved tokens are never shown again. Updated {}.",
                ago_label(at, now_secs())
            ),
            None => "Write-only: saved tokens are never shown again.".to_owned(),
        },
        _ => "Write-only: your Sprites API token is stored encrypted on this host and is never displayed back."
            .to_owned(),
    };
    let token_input = TextInput::new(&sb.token_input)
        .secure()
        .placeholder(if view.is_some_and(|v| v.token_configured) {
            "Enter a new token to replace…"
        } else {
            "Paste Sprites API token…"
        })
        .label("Sprites token")
        .width(None)
        .height(32.0)
        .autofill(Autofill::Off)
        .spellcheck(false)
        .disabled(view.is_none() || !supported || sb.token_saving)
        .on_edit(|st: &mut AppState| &mut st.settings.sandboxes.token_input)
        .on_submit(|st: &mut AppState, _| st.settings_sandboxes_save_token())
        .build(k)
        .key("settings-sandboxes-token-input")
        .grow(1.0)
        .min_w(0.0);

    let token_row = if fit.roomy {
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(token_input)
            .child(save_token_btn_inline(s, k, supported))
    } else {
        let mut token_actions = row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(save_token_btn_inline(s, k, supported));
        if view.is_some_and(|v| v.token_configured) {
            token_actions = token_actions.child(
                forms::compact_outline_button(
                    "Remove token",
                    sb.token_saving,
                    |st: &mut AppState| st.settings_sandboxes_clear_token(),
                    k,
                )
                .key("settings-sandboxes-token-clear"),
            );
        }
        col()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(token_input)
            .child(token_actions)
    };

    let mut token_body = col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text("Sprites API token")
                        .font(ty::tool_row())
                        .color(c.primary)
                        .single_line(),
                )
                .child(token_status),
        )
        .child(
            text(token_meta)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        )
        .child(token_row);
    if fit.roomy && view.is_some_and(|v| v.token_configured) {
        token_body = token_body.child(
            row().w_full().child(
                forms::xs_ghost_button(
                    "Remove stored token",
                    |st: &mut AppState| st.settings_sandboxes_clear_token(),
                    k,
                )
                .key("settings-sandboxes-token-clear"),
            ),
        );
    }
    if let Some(err) = &sb.token_error {
        token_body = token_body.child(
            text(err.clone())
                .key("settings-sandboxes-token-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    let token_section = settings_section(
        "sandboxes-token",
        "Sprites token",
        Some("Write-only credentials for this host's Sprites account."),
        None,
        token_body,
        fit,
    );

    // 3. Launch defaults & concurrency
    let default_idx = view.map_or(0, |v| match v.settings.default_placement {
        SessionPlacement::Sandbox => 0,
        SessionPlacement::Local => 1,
    });
    let placement_ctrl = if view.is_some() && supported && !sb.saving {
        forms::segmented(
            &["New sandbox", "Local"],
            None,
            Some(default_idx),
            "Default placement",
            |st: &mut AppState, i, _| {
                st.settings_sandboxes_set_default_placement(if i == 0 {
                    SessionPlacement::Sandbox
                } else {
                    SessionPlacement::Local
                });
            },
            k,
        )
    } else {
        forms::segmented_disabled(
            &["New sandbox", "Local"],
            Some(default_idx),
            "Default placement",
            k,
        )
    }
    .key("settings-sandboxes-default-placement");

    let placement_desc = match view {
        Some(v) if v.can_launch_new => format!(
            "Defaults to New sandbox when configured. Current effective default: {}.",
            match v.effective_default_placement {
                SessionPlacement::Sandbox => "New sandbox (Sprites)",
                SessionPlacement::Local => "Local",
            }
        ),
        Some(_) => "Defaults to New sandbox once enabled with a readable Sprites token. Currently launching Local."
            .into(),
        None => "Defaults to New sandbox when enabled and configured.".into(),
    };

    let (min_c, max_c, active_c, cur_c) = view.map_or((1, 50, 0, 5), |v| {
        (
            v.max_concurrent_min,
            v.max_concurrent_max,
            v.active_count,
            u32::from(bounded_value(&v.settings.max_concurrent)),
        )
    });
    let concurrency_ctrl = row()
        .key("settings-sandboxes-concurrency")
        .gap(6.0)
        .center_y()
        .child(
            forms::compact_outline_button(
                "−",
                view.is_none() || !supported || sb.saving || cur_c <= min_c,
                |st: &mut AppState| st.settings_sandboxes_step_concurrency(-1),
                k,
            )
            .key("settings-sandboxes-concurrency-dec"),
        )
        .child(
            TextInput::new(&sb.max_concurrent_input)
                .label("Concurrent sandbox limit")
                .placeholder("5")
                .width(Some(64.0))
                .height(32.0)
                .disabled(view.is_none() || !supported || sb.saving)
                .on_edit(|st: &mut AppState| &mut st.settings.sandboxes.max_concurrent_input)
                .on_submit(|st: &mut AppState, _| st.settings_sandboxes_apply_concurrency_input())
                .on_blur(|st: &mut AppState, _| st.settings_sandboxes_apply_concurrency_input())
                .build(k)
                .key("settings-sandboxes-concurrency-input"),
        )
        .child(
            forms::compact_outline_button(
                "+",
                view.is_none() || !supported || sb.saving || cur_c >= max_c,
                |st: &mut AppState| st.settings_sandboxes_step_concurrency(1),
                k,
            )
            .key("settings-sandboxes-concurrency-inc"),
        );

    let harnesses_text = view
        .map(|v| {
            v.supported_harnesses
                .iter()
                .map(|h| harness_label(*h))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "Codex, Claude".into());

    let mut defaults_body = col()
        .w_full()
        .gap(20.0)
        .child(settings_row(
            "Default placement",
            Some(placement_desc),
            placement_ctrl,
            false,
            fit,
        ))
        .child(settings_row(
            "Concurrency limit",
            Some(format!(
                "Maximum simultaneous active sandboxes on this host ({min_c}–{max_c}, default 5). Currently {active_c}/{cur_c} active."
            )),
            concurrency_ctrl,
            false,
            fit,
        ));
    if let Some(err) = &sb.max_concurrent_error {
        defaults_body = defaults_body.child(
            text(err.clone())
                .key("settings-sandboxes-concurrency-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    defaults_body = defaults_body.child(settings_row(
        "Supported harnesses",
        Some("Other harnesses continue launching locally.".into()),
        text(harnesses_text)
            .font(ty::compact())
            .color(c.primary)
            .single_line(),
        true,
        fit,
    ));

    let defaults_section = settings_section(
        "sandboxes-defaults",
        "Launch defaults",
        None,
        None,
        defaults_body,
        fit,
    );

    // 4. Existing sandboxes (ALWAYS accessible even when disabled!)
    let (items, empty): (Vec<El>, &str) = match &sb.sandboxes {
        None => (Vec::new(), "Loading sandboxes…"),
        Some(list) if list.is_empty() => (
            Vec::new(),
            if sb.include_destroyed {
                "No sandboxes on this host."
            } else {
                "No active or existing sandboxes on this host."
            },
        ),
        Some(list) => (
            list.iter()
                .map(|ws| workspace_item(s, ws, k, fit))
                .collect(),
            "No sandboxes on this host.",
        ),
    };
    let show_destroyed = forms::xs_ghost_button(
        if sb.include_destroyed {
            "Hide destroyed"
        } else {
            "Show destroyed"
        },
        |st: &mut AppState| st.settings_sandboxes_toggle_include_destroyed(),
        k,
    )
    .key("settings-sandboxes-toggle-destroyed");
    let existing_section = settings_section(
        "sandboxes-existing",
        "Existing sandboxes",
        Some(
            "Existing sandbox workspaces stay accessible here and in their conversations even when Sandboxes is turned off.",
        ),
        Some(show_destroyed),
        settings_list("sandboxes", items, empty),
        fit,
    );

    vec![opt_in, token_section, defaults_section, existing_section]
}

fn save_token_btn_inline(s: &AppState, k: &Kit, supported: bool) -> El {
    let sb = &s.settings.sandboxes;
    let configured = sb.view.as_ref().is_some_and(|v| v.token_configured);
    forms::compact_primary_button(
        if sb.token_saving {
            "Saving…"
        } else if configured {
            "Replace token"
        } else {
            "Save token"
        },
        sb.view.is_none() || !supported || sb.token_saving || sb.token_input.text.trim().is_empty(),
        |st: &mut AppState| st.settings_sandboxes_save_token(),
        k,
    )
    .key("settings-sandboxes-token-save")
}

fn state_badge(state: SandboxState, k: &Kit) -> El {
    let variant = match state {
        SandboxState::Ready => BadgeVariant::Success,
        SandboxState::Provisioning | SandboxState::Cancelling | SandboxState::Destroying => {
            BadgeVariant::Warning
        }
        SandboxState::Failed => BadgeVariant::Danger,
        SandboxState::Cancelled | SandboxState::Destroyed => BadgeVariant::Subtle,
    };
    Badge::new(sandbox_state_label(state))
        .variant(variant)
        .build(k)
}

fn workspace_item(s: &AppState, ws: &SandboxWorkspace, k: &Kit, fit: Fit) -> El {
    let c = ds::c();
    let id = ws.id.clone();
    let pending = s.sandboxes.pending_actions.get(&ws.id).copied();
    let err = s
        .sandboxes
        .action_errors
        .get(&ws.id)
        .cloned()
        .or_else(|| ws.error.clone());

    let mut title = row()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .child(
            text(ws.sprite_name.clone())
                .font(ty::tool_row_medium())
                .color(c.primary)
                .min_w(0.0)
                .truncate(),
        )
        .child(subtle_badge(&ws.provider_label, k))
        .child(state_badge(ws.state, k))
        .child(subtle_badge(harness_label(ws.harness), k));
    if ws.cleanup_verified {
        title = title.child(
            Badge::new("Cleanup verified")
                .variant(BadgeVariant::Subtle)
                .build(k),
        );
    }
    if let Some(branch) = &ws.assigned_branch {
        title = title.child(subtle_badge(branch, k));
    }
    if ws.has_publish_request == Some(true) {
        title = title.child(
            Badge::new("Publish request")
                .variant(BadgeVariant::Warning)
                .build(k),
        );
    } else if ws.pr_url.is_some() {
        title = title.child(
            Badge::new("PR opened")
                .variant(BadgeVariant::Success)
                .build(k),
        );
    }

    let mut meta_parts = vec![
        sandbox_phase_label(ws.phase).to_owned(),
        source_kind_label(ws.source_kind, ws.base_commit.as_deref()),
    ];
    if let Some(sha) = ws.imported_commit.as_deref() {
        meta_parts.push(format!(
            "Imported {}",
            crate::state::sandboxes_git::short_sha(sha)
        ));
    }
    if let Some(sha) = ws.pushed_commit.as_deref() {
        meta_parts.push(format!(
            "Pushed {}",
            crate::state::sandboxes_git::short_sha(sha)
        ));
    }
    if let Some(msg) = ws.status_message.as_deref().filter(|m| !m.is_empty()) {
        meta_parts.push(msg.to_owned());
    }
    if let Some(ret) = &ws.last_retrieval {
        meta_parts.push(format!(
            "Retrieved {}",
            ago_label(&ret.retrieved_at, now_secs())
        ));
    }
    let meta = meta_parts.join(" · ");

    let mut actions = Vec::new();
    if let Some(act) = pending {
        actions.push(
            text(act.label())
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    } else {
        let open_id = id.clone();
        actions.push(
            forms::xs_secondary_button(
                "Open",
                false,
                move |st: &mut AppState| st.sandbox_open_session(&open_id),
                k,
            )
            .key(format!("settings-sb-open-{}", ws.id)),
        );
        if ws.can_cancel {
            let cancel_id = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Cancel",
                    false,
                    move |st: &mut AppState| st.sandbox_cancel(&cancel_id),
                    k,
                )
                .key(format!("settings-sb-cancel-{}", ws.id)),
            );
        }
        if ws.can_resume {
            let resume_id = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Resume",
                    false,
                    move |st: &mut AppState| st.sandbox_resume(&resume_id),
                    k,
                )
                .key(format!("settings-sb-resume-{}", ws.id)),
            );
        }
        if ws.can_retrieve {
            let retrieve_id = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Retrieve changes",
                    false,
                    move |st: &mut AppState| st.sandbox_retrieve(&retrieve_id),
                    k,
                )
                .key(format!("settings-sb-retrieve-{}", ws.id)),
            );
        }
        if ws.source_kind == SandboxSourceKind::GitBundle
            && !matches!(ws.state, SandboxState::Provisioning | SandboxState::Cancelled)
        {
            let git_id = id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Git & Publish",
                    false,
                    move |st: &mut AppState| st.sandbox_open_git_modal(&git_id),
                    k,
                )
                .key(format!("settings-sb-git-{}", ws.id)),
            );
        }
        if ws.last_retrieval.is_some() {
            let patch_id = id.clone();
            actions.push(
                forms::xs_ghost_button(
                    "View patch",
                    move |st: &mut AppState| st.sandbox_open_last_retrieval(&patch_id),
                    k,
                )
                .key(format!("settings-sb-patch-{}", ws.id)),
            );
        }
        if ws.can_destroy && ws.state != SandboxState::Destroyed {
            let destroy_id = id.clone();
            actions.push(
                forms::xs_ghost_button(
                    "Destroy",
                    move |st: &mut AppState| st.sandbox_open_destroy(&destroy_id),
                    k,
                )
                .key(format!("settings-sb-destroy-{}", ws.id)),
            );
        }
    }

    let mut card = col()
        .key(format!("settings-sb-row-{}", ws.id))
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .gap(6.0)
        .child(title)
        .child(
            text(meta)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    if !actions.is_empty() {
        card = card.child(
            row()
                .w_full()
                .min_w(0.0)
                .pt(2.0)
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .children(actions),
        );
    }
    if let Some(err) = err {
        card = card.child(
            text(err)
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    let _ = fit;
    card
}

/// Mount the token force-replace / force-clear confirmation dialog when active.
pub(super) fn mount_modals(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(confirm) = s.settings.sandboxes.token_force_confirm.as_ref() else {
        return;
    };
    let (heading, body, label) = match confirm {
        TokenForceConfirm::Replace { count, .. } => (
            "Replace Sprites token?".to_owned(),
            format!(
                "This host still has {count} existing or unverified sandbox(es). Replacing a working token with credentials for a different account can strand remote Sprites. Continue anyway?"
            ),
            "Replace token",
        ),
        TokenForceConfirm::Clear { count, .. } => (
            "Remove Sprites token?".to_owned(),
            format!(
                "This host still has {count} existing or unverified sandbox(es). Removing the token prevents Patterm from retrieving changes or destroying those remote Sprites until a token is added again."
            ),
            "Remove token",
        ),
    };
    components::confirm_dialog(
        "settings-sandboxes-token-confirm",
        heading,
        body,
        None,
        label,
        true,
        true,
        mobile,
        |st: &mut AppState| st.settings_sandboxes_cancel_token_confirm(),
        |st: &mut AppState| st.settings_sandboxes_confirm_token_force(),
        k,
        layer,
    );
}
