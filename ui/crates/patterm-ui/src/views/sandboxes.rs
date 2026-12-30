//! Sandboxed agent workspace UI (Sprites): immutable placement badges,
//! provisioning progress & immediate-prompt guidance, failure/cancel/resume/
//! retrieve/destroy actions, retrieval patch viewer modal, and confirmed
//! destroy modal.

use patterm_protocol::sandboxes::{
    PROVIDER_LABEL, SandboxSourceKind, SandboxState, SessionPlacement,
};
use rune::{El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Kit, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::routines::now_secs;
use crate::state::sandboxes::{
    ActiveSandboxInfo, PROVISIONING_STEPS, provisioning_step_index, sandbox_phase_label,
    sandbox_state_label, source_kind_label,
};
use crate::state::usage::ago_label;
use crate::state::{AppState, SessionEntry};

/// Compact immutable placement badge shown on sandboxed session rows in the
/// desktop sidebar and mobile thread list.
pub fn sidebar_badge(sess: &SessionEntry) -> Option<El> {
    if sess.placement != SessionPlacement::Sandbox && sess.sandbox.is_none() {
        return None;
    }
    let c = ds::c();
    let label = sess
        .sandbox
        .as_ref()
        .map(|sb| match sb.state {
            SandboxState::Provisioning => format!("{} · Starting", sb.provider_label),
            SandboxState::Failed => format!("{} · Failed", sb.provider_label),
            SandboxState::Destroyed => format!("{} · Destroyed", sb.provider_label),
            SandboxState::Ready if sb.error.as_deref().is_some_and(|e| !e.trim().is_empty()) => {
                format!("{} · Error", sb.provider_label)
            }
            _ => sb.provider_label.clone(),
        })
        .unwrap_or_else(|| PROVIDER_LABEL.to_owned());
    let (bg, fg) = match sess.sandbox.as_ref() {
        Some(sb)
            if matches!(
                sb.state,
                SandboxState::Provisioning | SandboxState::Cancelling | SandboxState::Destroying
            ) || (sb.state == SandboxState::Ready
                && sb.error.as_deref().is_some_and(|e| !e.trim().is_empty())) =>
        {
            (c.warning.alpha(0.16), c.warning)
        }
        Some(sb) if sb.state == SandboxState::Failed => (c.danger.alpha(0.16), c.danger),
        _ => (c.muted, c.text_muted),
    };
    Some(
        row()
            .key(format!("sb-badge-{}", sess.id))
            .h(18.0)
            .px(6.0)
            .gap(4.0)
            .radius(r::FULL)
            .center_y()
            .fill(bg)
            .child(icon(&icons::CUBE, 10.0).color(fg))
            .child(text(label).font(ty::host_badge()).color(fg).single_line()),
    )
}

/// Immutable placement pill in the conversation header. Clearly identifies the
/// Sprites sandbox (and never allows mutating placement on an existing session).
pub fn header_pill(info: &ActiveSandboxInfo, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let has_ready_error = info.state == SandboxState::Ready
        && info.error.as_deref().is_some_and(|e| !e.trim().is_empty());
    let (bg, fg) = match info.state {
        SandboxState::Provisioning | SandboxState::Cancelling | SandboxState::Destroying => {
            (c.warning.alpha(0.16), c.warning)
        }
        SandboxState::Ready if has_ready_error => (c.warning.alpha(0.16), c.warning),
        SandboxState::Failed => (c.danger.alpha(0.16), c.danger),
        SandboxState::Destroyed | SandboxState::Cancelled => (c.muted, c.text_muted),
        SandboxState::Ready => (c.muted, c.primary),
    };
    let full_label = format!("{} sandbox", info.provider_label);
    let shown_label = if mobile {
        info.provider_label.clone()
    } else {
        full_label.clone()
    };
    row()
        .key("conv-sandbox-placement")
        .role("button")
        .focusable(true)
        .label(format!(
            "Immutable placement: {} ({}, {})",
            full_label,
            info.sprite_name,
            sandbox_state_label(info.state)
        ))
        .help(format!(
            "{} · {} (placement is fixed for this session)",
            info.sprite_name,
            sandbox_phase_label(info.phase)
        ))
        .h(22.0)
        .px(if mobile { 7.0 } else { 8.0 })
        .gap(5.0)
        .radius(r::FULL)
        .center_y()
        .fill(bg)
        .hover_brightness(1.08)
        .on_press(|st: &mut AppState| {
            st.sandboxes.conv_details_open = !st.sandboxes.conv_details_open;
        })
        .child(icon(&icons::CUBE, 12.0).color(fg))
        .child(text(shown_label).font(ty::host_badge()).color(fg).single_line())
        .children((!mobile).then(|| {
            if has_ready_error {
                Badge::new("Ready · error").variant(BadgeVariant::Warning).build(k)
            } else {
                Badge::new(sandbox_state_label(info.state))
                    .variant(match info.state {
                        SandboxState::Ready => BadgeVariant::Success,
                        SandboxState::Provisioning
                        | SandboxState::Cancelling
                        | SandboxState::Destroying => BadgeVariant::Warning,
                        SandboxState::Failed => BadgeVariant::Danger,
                        SandboxState::Cancelled | SandboxState::Destroyed => BadgeVariant::Subtle,
                    })
                    .build(k)
            }
        }))
}

/// Conversation-level sandbox workspace card shown above the composer for any
/// sandboxed session (remains accessible even after Experimental › Sandboxes is
/// disabled in Settings).
pub fn conversation_card(s: &AppState, k: &Kit, mobile: bool) -> Option<El> {
    let info = s.active_conversation_sandbox()?;
    let c = ds::c();
    let sandbox_id = info.sandbox_id.clone();
    let is_git = info.source_kind == SandboxSourceKind::GitBundle;
    let git_status = s.sandbox_git_status(&sandbox_id);
    let pending = s.sandboxes.pending_actions.get(&sandbox_id).copied();
    let action_err = s.sandboxes.action_errors.get(&sandbox_id).cloned();

    let is_provisioning = info.state == SandboxState::Provisioning;
    let is_transitioning =
        matches!(info.state, SandboxState::Cancelling | SandboxState::Destroying);
    let is_terminal_or_failed = matches!(
        info.state,
        SandboxState::Failed | SandboxState::Cancelled | SandboxState::Destroyed
    );
    let has_publish_request = info.has_publish_request
        || git_status
            .and_then(|g| g.publish_request.as_ref())
            .is_some_and(|r| !r.dismissed);
    let has_ready_error = info.state == SandboxState::Ready
        && info.error.as_deref().is_some_and(|e| !e.trim().is_empty());
    let unverified_cleanup = !info.cleanup_verified && (is_terminal_or_failed || has_ready_error);
    let expanded = is_provisioning
        || is_transitioning
        || is_terminal_or_failed
        || has_ready_error
        || has_publish_request
        || !info.unsent_prompts.is_empty()
        || !info.unconfirmed_prompts.is_empty()
        || s.sandboxes.conv_details_open;

    let mut top = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(icon(&icons::CUBE, 14.0).color(match info.state {
            SandboxState::Provisioning | SandboxState::Cancelling | SandboxState::Destroying => {
                c.warning
            }
            SandboxState::Ready if has_ready_error => c.warning,
            SandboxState::Failed => c.danger,
            _ => c.text_muted,
        }))
        .child(
            text(format!("{} · {}", info.provider_label, info.sprite_name))
                .key("conv-sandbox-name")
                .font(ty::tool_row_medium())
                .color(c.primary)
                .min_w(0.0)
                .truncate(),
        )
        .child(if has_ready_error {
            Badge::new("Ready · error").variant(BadgeVariant::Warning).build(k)
        } else {
            Badge::new(sandbox_state_label(info.state))
                .variant(match info.state {
                    SandboxState::Ready => BadgeVariant::Success,
                    SandboxState::Provisioning
                    | SandboxState::Cancelling
                    | SandboxState::Destroying => BadgeVariant::Warning,
                    SandboxState::Failed => BadgeVariant::Danger,
                    SandboxState::Cancelled | SandboxState::Destroyed => BadgeVariant::Subtle,
                })
                .build(k)
        });

    if info.cleanup_verified {
        top = top.child(Badge::new("Cleanup verified").variant(BadgeVariant::Subtle).build(k));
    } else if unverified_cleanup {
        top = top.child(Badge::new("Cleanup unverified").variant(BadgeVariant::Warning).build(k));
    }
    if let Some(branch) = info.assigned_branch.as_deref() {
        top = top.child(
            row()
                .key("conv-sandbox-branch")
                .h(20.0)
                .px(6.0)
                .gap(4.0)
                .radius(r::FULL)
                .center_y()
                .fill(c.muted)
                .child(icon(&icons::GIT_BRANCH, 11.0).color(c.text_muted))
                .child(
                    text(branch.to_owned()).font(ty::mono_xs()).color(c.text_soft).single_line(),
                ),
        );
    }
    if has_publish_request {
        top = top.child(Badge::new("Publish request").variant(BadgeVariant::Warning).build(k));
    } else if info.pr_url.is_some() {
        top = top.child(Badge::new("PR opened").variant(BadgeVariant::Success).build(k));
    }
    top = top.child(spacer());

    // Action buttons row (compact in header on desktop when Ready, or below on mobile/expanded).
    let mut actions = Vec::new();
    if let Some(act) = pending {
        actions.push(
            text(act.label())
                .key("conv-sandbox-pending")
                .role("status")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    } else {
        if info.can_cancel && is_provisioning {
            let id = sandbox_id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Cancel provisioning",
                    false,
                    move |st: &mut AppState| st.sandbox_cancel(&id),
                    k,
                )
                .key("conv-sandbox-cancel"),
            );
        }
        if info.can_retrieve && info.state == SandboxState::Ready {
            let id = sandbox_id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Retrieve changes",
                    false,
                    move |st: &mut AppState| st.sandbox_retrieve(&id),
                    k,
                )
                .key("conv-sandbox-retrieve"),
            );
        }
        if is_git
            && !matches!(info.state, SandboxState::Provisioning | SandboxState::Cancelled)
            && (info.state == SandboxState::Ready || info.last_retrieval.is_some())
        {
            let id = sandbox_id.clone();
            actions.push(
                forms::xs_secondary_button(
                    "Git & Publish",
                    false,
                    move |st: &mut AppState| st.sandbox_open_git_modal(&id),
                    k,
                )
                .key("conv-sandbox-git"),
            );
        }
        if info.last_retrieval.is_some() {
            let id = sandbox_id.clone();
            actions.push(
                forms::xs_ghost_button(
                    "View patch",
                    move |st: &mut AppState| st.sandbox_open_last_retrieval(&id),
                    k,
                )
                .key("conv-sandbox-view-patch"),
            );
        }
        if info.can_resume && s.conversation_ended() {
            let id = sandbox_id.clone();
            actions.push(
                forms::xs_primary_button(
                    "Resume sandbox",
                    false,
                    move |st: &mut AppState| st.sandbox_resume(&id),
                    k,
                )
                .key("conv-sandbox-resume"),
            );
        }
        if info.can_destroy
            && !matches!(info.state, SandboxState::Destroyed | SandboxState::Destroying)
        {
            let id = sandbox_id.clone();
            actions.push(
                forms::xs_ghost_button(
                    "Destroy",
                    move |st: &mut AppState| st.sandbox_open_destroy(&id),
                    k,
                )
                .key("conv-sandbox-destroy"),
            );
        }
        if info.state == SandboxState::Ready {
            actions.push(
                forms::xs_ghost_button(
                    if s.sandboxes.conv_details_open {
                        "Hide details"
                    } else {
                        "Details"
                    },
                    |st: &mut AppState| {
                        st.sandboxes.conv_details_open = !st.sandboxes.conv_details_open;
                    },
                    k,
                )
                .key("conv-sandbox-details-toggle"),
            );
        }
    }

    let mut card = col()
        .key("conv-sandbox-card")
        .role("region")
        .label("Sprites sandbox workspace")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(if expanded { 12.0 } else { 8.0 })
        .gap(8.0)
        .radius(r::XL)
        .fill(c.muted.alpha(if is_provisioning { 0.30 } else { 0.18 }))
        .border(
            1.0,
            if info.state == SandboxState::Failed {
                c.danger.alpha(0.45)
            } else {
                c.border
            },
        )
        .child(if !mobile && !expanded {
            top.child(row().gap(6.0).center_y().flex_wrap().children(actions.clone()))
        } else {
            top
        });

    if is_provisioning {
        let current_step = provisioning_step_index(info.phase).unwrap_or(0);
        let steps = row()
            .key("conv-sandbox-steps")
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .flex_wrap()
            .children(PROVISIONING_STEPS.iter().enumerate().map(|(i, (_, label))| {
                let done = i < current_step;
                let active = i == current_step;
                let (dot_color, text_color) = if done {
                    (c.success, c.text_muted)
                } else if active {
                    (c.warning, c.primary)
                } else {
                    (c.border, c.text_muted.alpha(0.65))
                };
                row()
                    .key(format!("conv-sandbox-step-{i}"))
                    .gap(4.0)
                    .center_y()
                    .child(el().w(6.0).h(6.0).radius(r::FULL).fill(dot_color))
                    .child(text(*label).font(ty::caption()).color(text_color).single_line())
            }));
        card = card.child(steps);
        let status_line = info
            .status_message
            .clone()
            .unwrap_or_else(|| format!("{}…", sandbox_phase_label(info.phase)));
        card = card.child(
            text(status_line)
                .key("conv-sandbox-status")
                .role("status")
                .font(ty::caption())
                .color(c.primary)
                .wrap(),
        );
        card = card.child(
            text("Prompts sent below are accepted immediately and queued in order until the sandbox is ready.")
                .key("conv-sandbox-queue-note")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    } else if is_transitioning {
        let msg = info
            .status_message
            .clone()
            .unwrap_or_else(|| format!("{}…", sandbox_phase_label(info.phase)));
        card = card.child(
            text(msg)
                .key("conv-sandbox-status")
                .role("status")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }

    if let Some(err) = info.error.as_deref().or(action_err.as_deref()) {
        card = card.child(
            text(err.to_owned())
                .key("conv-sandbox-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }

    if !info.unsent_prompts.is_empty() {
        let copied_key = match s.shell.feedback.as_ref() {
            Some((crate::state::shell::Feedback::Copied(key), _)) => Some(key.as_str()),
            _ => None,
        };
        let header_title = if info.unsent_prompts.len() == 1 {
            "Unsent prompt (not delivered)"
        } else {
            "Unsent prompts (not delivered)"
        };
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(text(header_title).font(ty::tool_row_medium()).color(c.primary).single_line())
            .child(Badge::new("Copy only · not replayed").variant(BadgeVariant::Subtle).build(k));
        if info.unsent_prompts.len() > 1 {
            let all_key = format!("sandbox-unsent-copy-all-{sandbox_id}");
            let all_copied = copied_key == Some(all_key.as_str());
            let all_text = info.unsent_prompts.join("\n\n");
            header = header.child(spacer()).child(copy_prompt_button(
                all_key,
                all_text,
                if all_copied { "Copied all" } else { "Copy all" },
                all_copied,
            ));
        }

        let mut unsent_box = col()
            .key("conv-sandbox-unsent-prompts")
            .w_full()
            .min_w(0.0)
            .padding(10.0)
            .gap(8.0)
            .radius(r::LG)
            .fill(c.muted.alpha(0.32))
            .border(1.0, c.border)
            .child(header)
            .child(
                text("These queued prompts were never sent to the agent and will not be replayed automatically. Copy any prompt below to reuse it.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            );

        let mut prompt_list = col().key("conv-sandbox-unsent-list").w_full().min_w(0.0).gap(6.0);
        for (i, prompt) in info.unsent_prompts.iter().enumerate() {
            let copy_key = format!("sandbox-unsent-copy-{sandbox_id}-{i}");
            let is_copied = copied_key == Some(copy_key.as_str());
            let item = row()
                .key(format!("conv-sandbox-unsent-item-{i}"))
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .gap(8.0)
                .items_start()
                .radius(r::MD)
                .fill(c.surface.alpha(0.65))
                .border(1.0, c.border_subtle)
                .child(
                    text(prompt.clone())
                        .font(ty::caption())
                        .color(c.text_soft)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .selectable(true),
                )
                .child(copy_prompt_button(
                    copy_key,
                    prompt.clone(),
                    if is_copied { "Copied" } else { "Copy" },
                    is_copied,
                ));
            prompt_list = prompt_list.child(item);
        }
        unsent_box = unsent_box.child(
            col()
                .w_full()
                .min_w(0.0)
                .max_h(if mobile { 120.0 } else { 200.0 })
                .scroll(ScrollSpec::default())
                .child(prompt_list),
        );
        card = card.child(unsent_box);
    }

    if !info.unconfirmed_prompts.is_empty() {
        let copied_key = match s.shell.feedback.as_ref() {
            Some((crate::state::shell::Feedback::Copied(key), _)) => Some(key.as_str()),
            _ => None,
        };
        let header_title = if info.unconfirmed_prompts.len() == 1 {
            "Unconfirmed delivery"
        } else {
            "Unconfirmed deliveries"
        };
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(text(header_title).font(ty::tool_row_medium()).color(c.primary).single_line())
            .child(
                Badge::new("May have reached agent · not replayed")
                    .variant(BadgeVariant::Warning)
                    .build(k),
            );
        if info.unconfirmed_prompts.len() > 1 {
            let all_key = format!("sandbox-unconfirmed-copy-all-{sandbox_id}");
            let all_copied = copied_key == Some(all_key.as_str());
            let all_text = info.unconfirmed_prompts.join("\n\n");
            header = header.child(spacer()).child(copy_prompt_button(
                all_key,
                all_text,
                if all_copied { "Copied all" } else { "Copy all" },
                all_copied,
            ));
        }

        let mut unconfirmed_box = col()
            .key("conv-sandbox-unconfirmed-prompts")
            .w_full()
            .min_w(0.0)
            .padding(10.0)
            .gap(8.0)
            .radius(r::LG)
            .fill(c.warning.alpha(0.10))
            .border(1.0, c.warning.alpha(0.35))
            .child(header)
            .child(
                text("Delivery started before this sandbox was destroyed, so Patterm cannot confirm whether the agent received these prompts. Check before reusing; they will not be replayed automatically.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            );

        let mut prompt_list =
            col().key("conv-sandbox-unconfirmed-list").w_full().min_w(0.0).gap(6.0);
        for (i, prompt) in info.unconfirmed_prompts.iter().enumerate() {
            let copy_key = format!("sandbox-unconfirmed-copy-{sandbox_id}-{i}");
            let is_copied = copied_key == Some(copy_key.as_str());
            let item = row()
                .key(format!("conv-sandbox-unconfirmed-item-{i}"))
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .gap(8.0)
                .items_start()
                .radius(r::MD)
                .fill(c.surface.alpha(0.65))
                .border(1.0, c.border_subtle)
                .child(
                    text(prompt.clone())
                        .font(ty::caption())
                        .color(c.text_soft)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .selectable(true),
                )
                .child(copy_prompt_button(
                    copy_key,
                    prompt.clone(),
                    if is_copied { "Copied" } else { "Copy" },
                    is_copied,
                ));
            prompt_list = prompt_list.child(item);
        }
        unconfirmed_box = unconfirmed_box.child(
            col()
                .w_full()
                .min_w(0.0)
                .max_h(if mobile { 120.0 } else { 200.0 })
                .scroll(ScrollSpec::default())
                .child(prompt_list),
        );
        card = card.child(unconfirmed_box);
    }

    if has_publish_request {
        let req = git_status.and_then(|g| g.publish_request.as_ref()).filter(|r| !r.dismissed);
        let headline = req.and_then(|r| r.title.as_deref().or(r.summary.as_deref())).unwrap_or(
            "Agent suggested publishing changes from this sandbox (review before confirming).",
        );
        let review_id = sandbox_id.clone();
        let dismiss_id = sandbox_id.clone();
        let mut banner = col()
            .key("conv-sandbox-publish-banner")
            .w_full()
            .min_w(0.0)
            .padding(10.0)
            .gap(6.0)
            .radius(r::LG)
            .fill(c.warning.alpha(0.10))
            .border(1.0, c.warning.alpha(0.35))
            .child(
                text(format!("Agent publish request (review only): {headline}"))
                    .font(ty::caption())
                    .color(c.primary)
                    .wrap(),
            );
        if req.is_some_and(|r| !r.matches_retrieval_head) {
            banner = banner.child(
                text("Requested commit does not match the latest retrieved HEAD.")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        }
        banner = banner.child(
            row()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(
                    forms::xs_primary_button(
                        "Review in Git…",
                        false,
                        move |st: &mut AppState| st.sandbox_open_git_modal(&review_id),
                        k,
                    )
                    .key("conv-sandbox-publish-review"),
                )
                .child(
                    forms::xs_ghost_button(
                        "Dismiss",
                        move |st: &mut AppState| {
                            st.sandbox_git_dismiss_publish_request(&dismiss_id)
                        },
                        k,
                    )
                    .key("conv-sandbox-publish-dismiss"),
                ),
        );
        card = card.child(banner);
    }

    if expanded {
        let mut details = vec![
            format!("Placement: {} sandbox (immutable)", info.provider_label),
            format!(
                "Source: {}",
                source_kind_label(info.source_kind, info.base_commit.as_deref())
            ),
        ];
        if let Some(branch) = &info.assigned_branch {
            details.push(format!("Branch: {branch}"));
        }
        if let Some(g) = git_status {
            let commits_txt = if g.commit_count == 1 {
                "1 commit".to_owned()
            } else {
                format!("{} commits", g.commit_count)
            };
            let dirty_txt = if g.has_dirty_patch {
                format!("{} uncommitted file(s)", g.dirty_files.len().max(1))
            } else {
                "working tree clean".into()
            };
            details.push(format!("{commits_txt} · {dirty_txt}"));
        } else if let Some(ret) = &info.last_retrieval {
            if let Some(n) = ret.commit_count {
                details.push(if n == 1 {
                    "1 commit".into()
                } else {
                    format!("{n} commits")
                });
            }
            if ret.has_dirty_patch == Some(true) {
                details.push("Uncommitted patch present".into());
            }
        }
        if let Some(sha) = info.imported_commit.as_deref() {
            details.push(format!("Imported {}", crate::state::sandboxes_git::short_sha(sha)));
        }
        if let Some(sha) = info.pushed_commit.as_deref() {
            details.push(format!("Pushed {}", crate::state::sandboxes_git::short_sha(sha)));
        }
        if let Some(url) = &info.pr_url {
            details.push(format!("PR: {url}"));
        }
        if let Some(remote_dir) = &info.remote_dir {
            details.push(format!("Remote directory: {remote_dir}"));
        }
        if let Some(at) = &info.last_retrieved_at {
            details.push(format!("Last retrieved {}", ago_label(at, now_secs())));
        }
        if let Some(host) = &info.host {
            details.push(format!("Host: {host}"));
        }
        card = card.child(
            text(details.join(" · "))
                .key("conv-sandbox-meta")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap()
                .selectable(true),
        );
    }

    if (mobile || expanded) && !actions.is_empty() {
        card = card.child(
            row()
                .key("conv-sandbox-actions")
                .w_full()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .children(actions),
        );
    }

    Some(card)
}

/// Mount sandbox modals (confirmed destroy + change retrieval patch viewer) into
/// the root overlay layer so they escape `clip_soft` and stay viewport-clamped.
pub fn mount_modals(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    mount_destroy_modal(s, k, mobile, layer);
    mount_retrieval_modal(s, k, mobile, layer);
    super::sandboxes_git::mount_git_modal(s, k, mobile, layer);
}

fn mount_destroy_modal(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(modal) = s.sandboxes.destroy_modal.as_ref() else {
        return;
    };
    let c = ds::c();
    let confirmed = modal.confirmed();
    let sprite_name = modal.sprite_name.clone();

    let mut body = col()
        .key("sandbox-destroy-body")
        .w_full()
        .gap(12.0)
        .child(
            text(if modal.running {
                format!(
                    "This will stop the running session and permanently delete the Sprites sandbox “{sprite_name}”. Retrieve any changes you want to keep before destroying it."
                )
            } else {
                format!(
                    "This will permanently delete the Sprites sandbox “{sprite_name}” and verify remote removal. Retrieve any changes you want to keep first."
                )
            })
            .font(ty::ui_row())
            .color(c.text_soft)
            .wrap(),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(forms::field_label(format!("Type {sprite_name} to confirm")))
                .child(
                    TextInput::new(&modal.confirm_input)
                        .placeholder(sprite_name.clone())
                        .label(format!("Confirm sandbox name {sprite_name}"))
                        .width(None)
                        .height(32.0)
                        .autofocus()
                        .disabled(modal.busy)
                        .on_edit(|st: &mut AppState| {
                            &mut st
                                .sandboxes
                                .destroy_modal
                                .as_mut()
                                .expect("destroy modal")
                                .confirm_input
                        })
                        .on_submit(|st: &mut AppState, _| st.sandbox_confirm_destroy())
                        .build(k)
                        .key("sandbox-destroy-confirm-input"),
                ),
        );

    if let Some(err) = &modal.error {
        body = body.child(
            text(err.clone())
                .key("sandbox-destroy-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }

    let footer = row()
        .gap(8.0)
        .center_y()
        .child(forms::secondary_button(
            "Cancel",
            modal.busy,
            |st: &mut AppState| st.sandbox_close_destroy(),
            k,
        ))
        .child(
            forms::danger_button(
                if modal.busy {
                    "Destroying…"
                } else {
                    "Destroy sandbox"
                },
                modal.busy || !confirmed,
                |st: &mut AppState| st.sandbox_confirm_destroy(),
                k,
            )
            .key("sandbox-destroy-submit"),
        );

    components::modal_dialog(
        "sandbox-destroy-dialog",
        format!("Destroy {}?", modal.sprite_name),
        Some("Permanent remote deletion on Sprites.".into()),
        if mobile { 356.0 } else { 460.0 },
        body,
        Some(footer),
        |st: &mut AppState| st.sandbox_close_destroy(),
        k,
        layer,
    );
}

fn mount_retrieval_modal(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(modal) = s.sandboxes.retrieval_modal.as_ref() else {
        return;
    };
    let c = ds::c();
    let ret = &modal.retrieval;

    let mut badges = row().w_full().gap(6.0).center_y().flex_wrap().child(
        Badge::new(source_kind_label(ret.source_kind, ret.base_commit.as_deref()))
            .variant(BadgeVariant::Subtle)
            .build(k),
    );
    if let Some(verified) = ret.clean_apply_verified {
        badges = badges.child(
            Badge::new(if verified {
                "Clean apply verified"
            } else {
                "Apply check failed"
            })
            .variant(if verified {
                BadgeVariant::Success
            } else {
                BadgeVariant::Warning
            })
            .build(k),
        );
    }

    if let Some(n) = ret.commit_count {
        badges = badges.child(
            Badge::new(if n == 1 {
                "1 commit".to_owned()
            } else {
                format!("{n} commits")
            })
            .variant(if n > 0 {
                BadgeVariant::Success
            } else {
                BadgeVariant::Subtle
            })
            .build(k),
        );
    }
    if ret.has_dirty_patch == Some(true) {
        badges = badges.child(
            Badge::new("Separate uncommitted patch").variant(BadgeVariant::Warning).build(k),
        );
    }

    let mut artifacts = Vec::new();
    if let Some(path) = &ret.patch_path {
        artifacts.push(format!("Patch ({} B): {path}", ret.patch_bytes));
    }
    if let Some(path) = &ret.bundle_path {
        artifacts.push(format!("Git bundle ({} B): {path}", ret.bundle_bytes));
    }
    if let Some(path) = &ret.archive_path {
        artifacts.push(format!("Archive ({} B): {path}", ret.archive_bytes));
    }

    let mut body = col().key("sandbox-retrieval-body").w_full().gap(10.0).child(badges).child(
        text(
            "Saved to Patterm-managed storage. Your local checkout was not modified automatically.",
        )
        .font(ty::caption())
        .color(c.text_muted)
        .wrap(),
    );

    if !ret.changed_files.is_empty() {
        let files_preview = if ret.changed_files.len() <= 8 {
            ret.changed_files.join(", ")
        } else {
            format!(
                "{} (+{} more)",
                ret.changed_files[..8].join(", "),
                ret.changed_files.len() - 8
            )
        };
        body = body.child(
            text(format!(
                "Changed files ({}): {}",
                ret.changed_files.len(),
                files_preview
            ))
            .font(ty::caption())
            .color(c.primary)
            .wrap(),
        );
    } else {
        body = body.child(
            text("No file changes were detected in this retrieval.")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }

    if !artifacts.is_empty() {
        body = body.child(
            col()
                .w_full()
                .gap(2.0)
                .padding(8.0)
                .radius(r::MD)
                .fill(c.muted.alpha(0.35))
                .children(artifacts.into_iter().map(|line| {
                    text(line)
                        .font(ty::mono_xs())
                        .color(c.text_soft)
                        .wrap_anywhere()
                        .selectable(true)
                })),
        );
    }

    if modal.loading_patch {
        body = body.child(
            text("Loading patch preview…")
                .role("status")
                .font(ty::caption())
                .color(c.text_muted),
        );
    } else if let Some(err) = &modal.error {
        body =
            body.child(text(err.clone()).role("alert").font(ty::caption()).color(c.danger).wrap());
    } else if let Some(patch) = modal.patch.as_deref().filter(|p| !p.is_empty()) {
        body =
            body.child(
                col()
                    .key("sandbox-retrieval-patch")
                    .w_full()
                    .max_h(if mobile { 220.0 } else { 300.0 })
                    .radius(r::LG)
                    .fill(c.muted.alpha(0.40))
                    .scroll(ScrollSpec::default())
                    .child(col().w_full().min_w(0.0).px(12.0).py(8.0).children(
                        patch.split('\n').map(|line| {
                            let color = if line.starts_with("+++") || line.starts_with("---") {
                                c.text_muted
                            } else if line.starts_with("@@") {
                                c.primary
                            } else if line.starts_with('+') {
                                c.success
                            } else if line.starts_with('-') {
                                c.diff_remove
                            } else {
                                c.text_soft
                            };
                            text(if line.is_empty() {
                                " ".to_owned()
                            } else {
                                line.to_owned()
                            })
                            .font(TextStyle::new(11.5, 400.0).mono().lh(17.0))
                            .color(color)
                            .wrap_anywhere()
                            .selectable(true)
                        }),
                    )),
            );
        if modal.truncated {
            body = body.child(
                text("Patch preview truncated. Inspect the saved patch or bundle file above for the complete diff.")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        }
    }

    let mut footer_items = Vec::new();
    if ret.source_kind == SandboxSourceKind::GitBundle {
        let sid = modal.sandbox_id.clone();
        footer_items.push(forms::secondary_button(
            "Git & Publish…",
            false,
            move |st: &mut AppState| st.sandbox_open_git_modal(&sid),
            k,
        ));
    }
    if ret.patch_path.is_some() && modal.patch.is_none() && !modal.loading_patch {
        let sid = modal.sandbox_id.clone();
        let rid = ret.id.clone();
        let host = modal.host.clone();
        footer_items.push(forms::secondary_button(
            "Load patch",
            false,
            move |st: &mut AppState| st.sandbox_fetch_patch(&sid, &rid, host.as_deref()),
            k,
        ));
    }
    footer_items.push(forms::primary_button(
        "Done",
        false,
        |st: &mut AppState| st.sandbox_close_retrieval_modal(),
        k,
    ));

    components::modal_dialog(
        "sandbox-retrieval-dialog",
        format!("Retrieved changes · {}", modal.sprite_name),
        Some(format!("Retrieved {}", ago_label(&ret.retrieved_at, now_secs()))),
        if mobile { 366.0 } else { 620.0 },
        body,
        Some(row().gap(8.0).center_y().children(footer_items)),
        |st: &mut AppState| st.sandbox_close_retrieval_modal(),
        k,
        layer,
    );
}

fn copy_prompt_button(key: String, content: String, label: &str, copied: bool) -> El {
    let c = ds::c();
    let feedback_key = key.clone();
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .h(26.0)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .fill(c.muted)
        .hover_brightness(1.08)
        .press_scale(0.97)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            st.shell.feedback =
                Some((crate::state::shell::Feedback::Copied(feedback_key.clone()), None));
            tx.copy(content.clone());
        })
        .child(
            icon(if copied { &icons::CHECK } else { &icons::COPY }, 12.0).color(if copied {
                c.success
            } else {
                c.text_soft
            }),
        )
        .child(text(label.to_owned()).font(ty::caption()).color(c.primary).single_line())
}
