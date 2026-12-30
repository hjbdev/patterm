//! Interactive agent prompt cards above the composer (`IntegratedConversation.vue:14-237`):
//! the stopped-agent recovery block, approvals, questions, forms, snooze, close requests, the
//! held-prompt list, the reconnecting strip and the uncertain-delivery box, plus the docked
//! background-task shelf (`IntegratedTaskShelf.vue`) and its task drawer.
//!
//! Each card reads the conversation snapshot the harness projected and writes back through
//! the same socket tools the Vue app uses (`patterm:agent:permission`, `:question`, `:form`,
//! `:close-answer`, `:queue`, `:task-stop`). Offline, the actions update local state only.

use patterm_protocol::agents::{FormChoice, PermissionChoice, QueueAction};
use patterm_protocol::conversation::{
    FormField, FormFieldType, FormRequest, Permission, Question, QuestionRequest, QueueDelivery,
    QueuedMessage, Task, TaskStatus,
};
use patterm_protocol::notifications::CloseRequestDecision;
use rune::{Color, El, LoopSpec, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Kit, SelectOption, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::motion;
use crate::state::AppState;
use crate::state::conversation::{
    NotifyRequest, answer_key, field_key, queue_label, session_ended, task_active,
    task_count_parts, task_inline_detail, task_kind_label, task_latest,
};
use crate::state::types::ConnState;
use crate::views::message_text;

/// Every card above the composer, in Vue's order (`IntegratedConversation.vue:14-228`):
/// recovery → permission → questions → forms → snooze → close → held queue → reconnecting →
/// delivery uncertain. The task shelf docks onto the composer itself ([`task_shelf`]).
pub fn cards(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> Vec<El> {
    let ended = s.conversation_ended();
    let mut out = Vec::new();
    if let Some(card) = super::sandboxes::conversation_card(s, k, mobile) {
        out.push(card);
    }
    if let Some(block) = recovery_block(s, k) {
        out.push(block);
    }
    let perms = s.conversation.permissions();
    if let Some(first_perm) = perms.first() {
        out.push(crate::motion::reveal(
            permission_card(s, k, first_perm, perms.len(), mobile),
            5.0,
        ));
    } else if s.conversation.snapshot().is_some_and(|snap| snap.auto_reviewing == Some(true)) {
        out.push(
            row()
                .key("conv-auto-reviewing")
                .role("status")
                .w_full()
                .px(4.0)
                .py(2.0)
                .gap(6.0)
                .center_y()
                .child(icon(&icons::SHIELD_CHECK, 12.0).color(ds::c().text_muted))
                .child(
                    text("Reviewing permission…")
                        .font(ty::caption())
                        .color(ds::c().text_muted)
                        .single_line(),
                ),
        );
    }
    if let Some(approved_strip) = auto_approved_strip(s) {
        out.push(approved_strip);
    }
    for request in s.conversation.questions() {
        out.push(crate::motion::reveal(question_card(s, k, request, mobile), 5.0));
    }
    for form in s.conversation.forms() {
        out.push(crate::motion::reveal(form_card(s, k, form, mobile, layer), 5.0));
    }
    if !ended {
        if let Some(card) = snooze_card(s) {
            out.push(card);
        }
        if let Some(card) = close_card(s, k) {
            out.push(card);
        }
        if let Some(list) = queue_list(s, mobile) {
            out.push(list);
        }
    }
    if !s.startup.ready && s.conn == ConnState::Connecting && s.conversation.snapshot.is_some() {
        out.push(
            text("Reconnecting to the native agent…")
                .key("conv-reconnecting")
                .transition(rune::Transition::opacity())
                .enter_in_instant()
                .role("status")
                .w_full()
                .font(ty::caption())
                .color(ds::c().text_muted)
                .single_line(),
        );
    }
    if let Some(box_) = uncertain_box(s) {
        out.push(box_);
    }
    out
}

// ---------------------------------------------------------------------------
// Shared card chrome (Vue `rounded-xl border-border bg-background p-4 shadow-sm`)
// ---------------------------------------------------------------------------

/// shadcn `Button` variants as the cards use them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Primary,
    Secondary,
    Outline,
    Ghost,
}

fn shell(key: impl Into<String>) -> El {
    let c = ds::c();
    col()
        .key(key.into())
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .radius(r::XL)
        .fill(c.surface)
        .border(1.0, c.border)
        .shadow(0.0, 2.0, Color::BLACK.alpha(0.28))
}

/// A `Button size="sm"` with Vue's height override (`h-6`, `h-7` or `h-8`), 12px/500 text.
/// Ghost and outline stay transparent at rest so their translucent hover never stacks.
pub(crate) fn button(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: Tone,
    h: f32,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let label = label.into();
    let (fill, fg) = match tone {
        Tone::Primary => (c.primary, c.primary_fg),
        Tone::Secondary => (c.muted, c.primary),
        Tone::Outline | Tone::Ghost => (Color::TRANSPARENT, c.primary),
    };
    let mut b = row()
        .key(key.into())
        .role("button")
        .focusable(!disabled)
        .label(label.clone())
        .h(h)
        .px(if h <= 24.0 { 8.0 } else { 10.0 })
        .radius(r::MD)
        .center()
        .fill(fill)
        .child(text(label).font(TextStyle::new(12.0, 500.0).lh(16.0)).color(fg).single_line());
    if tone == Tone::Outline {
        b = b.border(1.0, c.border);
    }
    if disabled {
        return b.disabled(true).opacity(0.5);
    }
    b = match tone {
        Tone::Primary => b.hover_brightness(0.92),
        Tone::Secondary => b.hover_fill(c.muted_hover),
        Tone::Outline | Tone::Ghost => b.hover_fill(c.muted.alpha(0.60)),
    };
    b.press_scale(0.97).on_press(on_press)
}

fn caption(key: impl Into<String>, body: impl Into<String>) -> El {
    let c = ds::c();
    text(body.into())
        .key(key.into())
        .w_full()
        .min_w(0.0)
        .font(ty::caption())
        .color(c.text_muted)
        .wrap()
        .selectable(true)
}

/// Vue `IntegratedConversation.vue:66`: `pre rounded-lg bg-muted/40 px-3 py-2 font-mono
/// text-xs leading-5`, scrolling inside `max_h`.
fn mono_block(key: impl Into<String>, body: impl Into<String>, color: Color, max_h: f32) -> El {
    let c = ds::c();
    let key = key.into();
    col()
        .key(key.clone())
        .w_full()
        .min_w(0.0)
        .max_h(max_h)
        .radius(r::LG)
        .fill(c.muted.alpha(0.40))
        .scroll(ScrollSpec::default())
        .child(
            text(body.into())
                .key(format!("{key}-text"))
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .font(ty::mono_xs())
                .color(color)
                .wrap()
                .selectable(true),
        )
}

/// `INLINE_INPUT_CLASS`: a borderless input that tints `bg-muted/40` on hover and focus,
/// pulled `-mx-2` so its text lines up with the card's.
fn inline_input(
    draft: &rune::TextEdit,
    placeholder: &str,
    label: &str,
    k: &Kit,
    on_edit: impl for<'a> Fn(&'a mut AppState) -> &'a mut rune::TextEdit + 'static,
    on_submit: Option<fn(&mut AppState)>,
) -> El {
    let c = ds::c();
    let mut input = TextInput::new(draft)
        .plain()
        .placeholder(placeholder.to_owned())
        .label(label.to_owned())
        .width(None)
        .height(20.0)
        .text_style(ty::caption())
        .on_edit(on_edit);
    if let Some(submit) = on_submit {
        input = input.on_submit(move |st: &mut AppState, _| submit(st));
    }
    row()
        .w_full()
        .min_w(0.0)
        .mx(-8.0)
        .px(8.0)
        .py(6.0)
        .radius(r::LG)
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .child(input.build(k).grow(1.0))
}

// ---------------------------------------------------------------------------
// Stopped agent (`IntegratedConversation.vue:14-31`)
// ---------------------------------------------------------------------------

fn recovery_block(s: &AppState, _k: &Kit) -> Option<El> {
    let c = ds::c();
    let ended = s.conversation_ended();
    let error = s.conversation.recovery_error.clone();
    let needs_server = s.conversation.restart_needs_server;
    if !ended && error.is_none() && !needs_server {
        return None;
    }
    let restartable = s.can_restart_agent();
    let restarting = s.conversation.restarting;
    // `conversationFailure`: the copy depends on what failed.
    let failure = (error.is_some() || needs_server).then(|| {
        crate::state::conversation::conversation_failure(if needs_server {
            "OpenCode server version mismatch"
        } else {
            error.as_deref().unwrap_or_default()
        })
    });
    let title = failure.map_or("This agent has stopped", |(title, _)| title);
    let sandbox_info = s.active_conversation_sandbox();
    let detail = if let Some((_, detail)) = failure {
        detail
    } else if let Some(info) = sandbox_info.as_ref() {
        if restartable {
            "Resume this conversation inside the same Sprites sandbox. It will not fall back to local."
        } else if info.state == patterm_protocol::sandboxes::SandboxState::Destroyed {
            "This Sprites sandbox has been destroyed. The transcript is read-only."
        } else {
            "This Sprites sandbox cannot be resumed. The transcript is read-only."
        }
    } else if restartable {
        "Resume this conversation here. Your saved history will be kept."
    } else {
        "The transcript is read-only."
    };
    let mut block = col()
        .key("conv-recovery")
        .role("region")
        .label("Agent recovery")
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .radius(r::XL)
        .fill(c.muted.alpha(0.20))
        .border(1.0, c.border)
        .child(
            text(title)
                .key("conv-recovery-title")
                .role(if error.is_some() { "alert" } else { "status" })
                .w_full()
                .font(TextStyle::new(14.0, 500.0).lh(20.0))
                .color(c.primary)
                .wrap(),
        )
        .child(caption("conv-recovery-detail", detail).mt(4.0));
    if needs_server && restartable {
        let local = s.agent_is_local();
        block = block.child(
            caption(
                "conv-recovery-server",
                if local {
                    "Restarting the shared server interrupts all running OpenCode turns, including sessions outside Patterm. No prompt will be resent automatically."
                } else {
                    "This agent runs on a paired host. Restart the OpenCode server on that host, then try again here. This page will not restart your local server."
                },
            )
            .mt(12.0),
        );
        let mut actions = row().mt(12.0).gap(8.0).flex_wrap();
        if local {
            actions = actions.child(button(
                "conv-recovery-server-restart",
                if restarting {
                    "Recovering…"
                } else {
                    "Restart server and resume"
                },
                Tone::Primary,
                32.0,
                restarting,
                |st: &mut AppState| st.recover_opencode(),
            ));
        }
        block = block.child(actions.child(button(
            "conv-recovery-resume",
            "Try again without restarting server",
            Tone::Outline,
            32.0,
            restarting,
            |st: &mut AppState| st.restart_agent(false),
        )));
    } else if restartable {
        let label = if restarting {
            "Resuming…"
        } else if error.is_some() {
            "Try again"
        } else if ended {
            "Resume conversation"
        } else {
            "Restart agent"
        };
        block = block.child(row().mt(12.0).gap(8.0).flex_wrap().child(button(
            "conv-recovery-resume",
            label,
            Tone::Outline,
            32.0,
            restarting,
            |st: &mut AppState| st.restart_agent(false),
        )));
    }
    if let Some(error) = error {
        let open = s.conversation.recovery_details_open;
        block = block.child(
            row()
                .key("conv-recovery-details")
                .role("button")
                .focusable(true)
                .label("Details")
                .mt(12.0)
                .gap(4.0)
                .center_y()
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.conversation.recovery_details_open = !st.conversation.recovery_details_open;
                })
                .child(
                    icon(
                        if open {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        12.0,
                    )
                    .color(c.text_muted),
                )
                .child(text("Details").font(ty::caption()).color(c.text_muted).single_line()),
        );
        if open {
            block = block.child(
                col()
                    .key("conv-recovery-error")
                    .w_full()
                    .mt(8.0)
                    .max_h(144.0)
                    .scroll(ScrollSpec::default())
                    .child(caption("conv-recovery-error-text", error)),
            );
        }
    }
    Some(block)
}

// ---------------------------------------------------------------------------
// Approval (Vue `IntegratedConversation.vue:37-90` & Penpot Page 03)
// ---------------------------------------------------------------------------

/// `patchLineClass`: headers muted, hunks primary, additions green, removals red.
fn patch_line_color(line: &str) -> Color {
    let c = ds::c();
    if line.starts_with("+++") || line.starts_with("---") {
        c.text_muted
    } else if line.starts_with("@@") {
        c.primary
    } else if line.starts_with('+') {
        c.success
    } else if line.starts_with('-') {
        c.diff_remove
    } else {
        c.text_soft
    }
}

/// The full patch, one coloured line per row, in a `max-h-56` scroller.
fn patch_block(id: &str, patch: &str) -> El {
    let c = ds::c();
    col()
        .key(format!("perm-patch-{id}"))
        .label("Proposed change")
        .w_full()
        .min_w(0.0)
        .mt(12.0)
        .max_h(224.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.40))
        .scroll(ScrollSpec::default())
        .child(col().w_full().min_w(0.0).px(12.0).py(8.0).children(
            patch.split('\n').enumerate().map(|(index, line)| {
                text(if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.to_owned()
                })
                .key(format!("perm-patch-line-{index}"))
                .w_full()
                .min_w(0.0)
                .font(ty::mono_xs())
                .color(patch_line_color(line))
                .wrap()
                .selectable(true)
            }),
        ))
}

/// A tool called without input has nothing worth showing.
fn shown_resources(resources: &[String]) -> Vec<&str> {
    resources
        .iter()
        .map(String::as_str)
        .filter(|resource| *resource != "{}")
        .collect()
}

/// Subtle collapsible summary of permissions Patterm Auto mode approved
/// automatically in this session (no chat spam, no notifications).
fn auto_approved_strip(s: &AppState) -> Option<El> {
    let entries = s
        .conversation
        .snapshot()
        .map(|snap| snap.auto_approved.as_slice())
        .filter(|items| !items.is_empty())?;
    let c = ds::c();
    let open = s.conversation.auto_approved_open;
    let count = entries.len();
    let label = format!("{count} auto-approved");
    let mut strip = col().key("conv-auto-approved").w_full().min_w(0.0).px(4.0).child(
        row()
            .key("conv-auto-approved-toggle")
            .role("button")
            .focusable(true)
            .label(label.clone())
            .gap(4.0)
            .py(2.0)
            .center_y()
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.conversation.auto_approved_open = !st.conversation.auto_approved_open;
            })
            .child(
                icon(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    12.0,
                )
                .color(c.text_muted),
            )
            .child(icon(&icons::SHIELD_CHECK, 12.0).color(c.text_muted))
            .child(text(label).font(ty::caption()).color(c.text_muted).single_line()),
    );
    if open {
        strip = strip.child(
            col()
                .key("conv-auto-approved-list")
                .w_full()
                .min_w(0.0)
                .mt(4.0)
                .px(10.0)
                .py(6.0)
                .gap(4.0)
                .max_h(140.0)
                .radius(r::LG)
                .fill(c.muted.alpha(0.30))
                .border(1.0, c.border.alpha(0.60))
                .scroll(ScrollSpec::default())
                .children(entries.iter().rev().take(20).map(|entry| {
                    row()
                        .key(format!("conv-auto-approved-{}", entry.request_id))
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(entry.action.clone())
                                .font(ty::caption())
                                .color(c.text_soft)
                                .shrink()
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            text(entry.reason.clone())
                                .font(ty::caption())
                                .color(c.text_muted)
                                .shrink()
                                .min_w(0.0)
                                .truncate(),
                        )
                })),
        );
    }
    Some(strip)
}

fn permission_card(
    s: &AppState,
    k: &Kit,
    permission: &Permission,
    total_count: usize,
    mobile: bool,
) -> El {
    let c = ds::c();
    let request_id = permission.id.clone();
    let busy = s.conversation.is_responding(&permission.id) || s.conversation.observing;

    let mut body: Vec<El> = Vec::new();
    // Vue `:47-49`: a phone heads the card with a muted `Permission` eyebrow and asks the
    // question (`permissionAsk`) in 15px; a desktop shows muted "1 of N requests".
    let eyebrow = if mobile {
        Some(if total_count > 1 {
            format!("Permission · 1 of {total_count}")
        } else {
            "Permission".to_owned()
        })
    } else {
        (total_count > 1).then(|| format!("1 of {total_count} requests"))
    };
    if let Some(eyebrow) = eyebrow {
        body.push(
            text(eyebrow)
                .key("perm-eyebrow")
                .font(ty::caption())
                .color(c.text_muted)
                .mb(2.0)
                .single_line(),
        );
    }
    body.push(
        text(if mobile {
            permission_ask(permission)
        } else {
            permission.action.clone()
        })
        .key("note-perm-action")
        .w_full()
        .min_w(0.0)
        .font(if mobile {
            ty::question_mobile()
        } else {
            TextStyle::new(14.0, 500.0).lh(20.0)
        })
        .color(c.primary)
        .wrap()
        .selectable(true),
    );
    // The detail sits right under the action (`mt-0.5`).
    if let Some(auto_reason) = permission.auto_reason.as_ref().filter(|r| !r.trim().is_empty()) {
        body.push(
            caption("perm-auto-reason", format!("Auto mode asked you · {auto_reason}")).mt(2.0),
        );
    }
    if let Some(detail) = permission.detail.as_ref().filter(|d| !d.is_empty()) {
        body.push(caption("perm-detail", detail.clone()).mt(2.0));
    }
    let resources = shown_resources(&permission.resources);
    if permission.tool_kind.as_deref() == Some("automation_create") {
        // Vue `:50-63`: capability chips, then the script.
        if !resources.is_empty() {
            body.push(
                row()
                    .key("perm-caps")
                    .w_full()
                    .min_w(0.0)
                    .mt(10.0)
                    .gap(6.0)
                    .flex_wrap()
                    .children(resources.iter().map(|cap| {
                        text((*cap).to_owned())
                            .key(format!("perm-cap-{cap}"))
                            .px(8.0)
                            .py(2.0)
                            .radius(r::MD)
                            .fill(c.muted.alpha(0.40))
                            .border(1.0, c.border.alpha(0.70))
                            .font(TextStyle::new(11.0, 400.0).lh(16.0).mono())
                            .color(c.text_soft)
                            .single_line()
                    })),
            );
        }
        if let Some(command) = &permission.command {
            body.push(mono_block("perm-command", command.clone(), c.text_soft, 192.0).mt(10.0));
        }
    } else {
        if let Some(command) = &permission.command {
            // Vue `:66`: `min-h-12 max-h-40`, foreground ink.
            body.push(
                mono_block("perm-command", command.clone(), c.primary, 160.0)
                    .min_h(PERM_COMMAND_MIN_H)
                    .mt(12.0),
            );
        }
        if let Some(cwd) = &permission.cwd {
            // Vue `:67`: the full path in muted mono, wrapped (`break-all`).
            body.push(
                text(format!("in {cwd}"))
                    .key("perm-cwd")
                    .w_full()
                    .min_w(0.0)
                    .mt(4.0)
                    .font(ty::mono_xs())
                    .color(c.text_muted)
                    .wrap(),
            );
        }
        if let Some(plan) = &permission.plan {
            // Vue `:70`: the plan as rendered headings at the card's text size.
            let md_style = ds::patterm_markdown_style(k);
            body.push(
                col()
                    .key("perm-plan")
                    .label("Proposed plan")
                    .w_full()
                    .min_w(0.0)
                    .mt(12.0)
                    // Vue `:70`: `min-h-24`.
                    .min_h(PERM_PLAN_MIN_H)
                    .max_h(280.0)
                    .radius(r::LG)
                    .fill(c.muted.alpha(0.40))
                    .scroll(ScrollSpec::default())
                    .child(
                        col().w_full().min_w(0.0).px(12.0).py(8.0).child(
                            message_text::markdown(plan, mobile)
                                .selectable(true)
                                .wrap_anywhere(true)
                                .render(&md_style),
                        ),
                    ),
            );
        }
        if let Some(patch) = &permission.patch {
            body.push(patch_block(&permission.id, patch));
        }
        if !resources.is_empty()
            && permission.command.is_none()
            && permission.patch.is_none()
            && permission.plan.is_none()
        {
            body.push(
                text(resources.join(", "))
                    .key("perm-resources")
                    .w_full()
                    .min_w(0.0)
                    .mt(12.0)
                    .px(12.0)
                    .py(8.0)
                    .radius(r::LG)
                    .fill(c.muted.alpha(0.40))
                    .font(ty::mono_xs())
                    .color(c.text_muted)
                    .wrap()
                    .selectable(true),
            );
        }
    }

    if permission.feedback == Some(true) {
        let placeholder = if permission.plan.is_some() {
            "What should change in the plan? (optional)"
        } else {
            "Tell the agent what to do instead (optional)"
        };
        let id = permission.id.clone();
        let empty = rune::TextEdit::new("");
        body.push(
            inline_input(
                s.conversation.reject_notes.get(&id).unwrap_or(&empty),
                placeholder,
                &format!("Feedback if you deny {}", permission.action),
                k,
                move |st: &mut AppState| {
                    st.conversation.reject_notes.entry(id.clone()).or_default()
                },
                None,
            )
            .key(format!("perm-feedback-{}", permission.id))
            .mt(8.0),
        );
    }

    let always_allowed = permission.always != Some(false);
    let once_label = permission.once_label.clone().unwrap_or_else(|| "Allow once".into());
    let always_label = permission.always_label.clone().unwrap_or_else(|| "Always allow".into());
    let reject_label = permission.reject_label.clone().unwrap_or_else(|| "Deny".into());

    // Vue `:83-87`: `justify-end gap-2`, so a desktop groups ghost `Deny` · secondary
    // `Always allow` · primary `Allow once` on the right (`h-7`). A phone stacks them full
    // width (`h-12 rounded-xl text-[15px]`), Allow once on top and Deny at the bottom.
    let reply = |choice: PermissionChoice| {
        let id = request_id.clone();
        move |st: &mut AppState| st.reply_permission(&id, choice)
    };
    let mut buttons = if mobile {
        col().key("perm-actions").w_full().min_w(0.0).mt(12.0).gap(8.0)
    } else {
        row().key("perm-actions").w_full().min_w(0.0).mt(12.0).gap(8.0).center_y()
    };
    if mobile {
        buttons = buttons.child(phone_button(
            format!("perm-once-{}", permission.id),
            once_label,
            Tone::Primary,
            busy,
            reply(PermissionChoice::Once),
        ));
        if always_allowed {
            buttons = buttons.child(phone_button(
                format!("perm-always-{}", permission.id),
                always_label,
                Tone::Secondary,
                busy,
                reply(PermissionChoice::Always),
            ));
        }
        buttons = buttons.child(phone_button(
            format!("perm-reject-{}", permission.id),
            reject_label,
            Tone::Ghost,
            busy,
            reply(PermissionChoice::Reject),
        ));
    } else {
        if permission.always == Some(false) && permission.plan.is_none() {
            buttons = buttons.child(
                text("Only this request can be allowed.")
                    .key("perm-once-only")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            );
        }
        buttons = buttons.child(spacer()).child(button(
            format!("perm-reject-{}", permission.id),
            reject_label,
            Tone::Ghost,
            28.0,
            busy,
            reply(PermissionChoice::Reject),
        ));
        if always_allowed {
            buttons = buttons.child(button(
                format!("perm-always-{}", permission.id),
                always_label,
                Tone::Secondary,
                28.0,
                busy,
                reply(PermissionChoice::Always),
            ));
        }
        buttons = buttons.child(button(
            format!("perm-once-{}", permission.id),
            once_label,
            Tone::Primary,
            28.0,
            busy,
            reply(PermissionChoice::Once),
        ));
    }
    body.push(buttons);

    let mut card = shell(format!("perm-card-{}", permission.id))
        .role("region")
        .label(format!("Permission: {}", permission.action))
        .children(body);
    if mobile {
        // `max-sm:rounded-[18px]`.
        card = card.radius(r::BOT_BUBBLE);
    }
    // Vue `:37-39`: full `rounded-xl` cards peek out behind when more requests wait,
    // `inset-x-1.5` for the second and `inset-x-3` for the third.
    let peek = |key: &str, inset: f32, top: f32, bottom: f32| {
        el().key(key.to_owned())
            .pin(Some(inset), Some(top), Some(inset), Some(bottom))
            .radius(r::XL)
            .fill(c.surface)
            .border(1.0, c.border)
            .a11y_hidden()
    };
    col()
        .key(format!("perm-stack-{}", permission.id))
        .w_full()
        .min_w(0.0)
        .pb(8.0)
        .children((total_count > 2).then(|| peek("perm-peek-2", 12.0, 12.0, 0.0)))
        .children((total_count > 1).then(|| peek("perm-peek-1", 6.0, 6.0, 4.0)))
        .child(card)
}

/// `min-h-12` on the permission command block.
const PERM_COMMAND_MIN_H: f32 = 48.0;
/// `min-h-24` on the permission plan box.
const PERM_PLAN_MIN_H: f32 = 96.0;
/// `max-sm:h-12` on phone permission and question answers.
const PHONE_BUTTON_H: f32 = 48.0;

/// A phone permission answer (`max-sm:h-12 max-sm:rounded-xl max-sm:text-[15px]`), full width.
fn phone_button(
    key: String,
    label: String,
    tone: Tone,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    phone_button_sized(key, label, tone, disabled, on_press).w_full()
}

/// A phone answer that sizes with its row (`max-sm:flex-1` in `IntegratedQuestionCard.vue`).
fn phone_button_sized(
    key: String,
    label: String,
    tone: Tone,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let (fill, hover, fg) = match tone {
        Tone::Primary => (c.primary, None, c.primary_fg),
        Tone::Secondary => (c.muted, Some(c.muted_hover), c.primary),
        // Ghost: transparent at rest, so the translucent hover never mixes with a fill.
        Tone::Outline | Tone::Ghost => (Color::TRANSPARENT, Some(c.row_hover), c.primary),
    };
    let button = row()
        .key(key)
        .role("button")
        .focusable(!disabled)
        .label(label.clone())
        .h(PHONE_BUTTON_H)
        .px(12.0)
        .radius(r::XL)
        .center()
        .fill(fill)
        .child(
            text(label)
                .font(TextStyle::new(15.0, 500.0).lh(20.0))
                .color(fg)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    if disabled {
        return button.disabled(true).opacity(0.5);
    }
    let button = match hover {
        Some(hover) => button.hover_fill(hover),
        None => button.hover_brightness(0.92),
    };
    button.press_scale(0.98).on_press(on_press)
}

/// `IntegratedAsking.ts` `permissionAsk`: the permission as the question it asks. A command
/// reads as itself (`Run cargo build?`); an action already ending in `?` stays; otherwise
/// `Allow <action> <target>?`.
fn permission_ask(permission: &Permission) -> String {
    let first_line = |text: &str| text.trim().lines().next().unwrap_or("").trim().to_owned();
    let (subagent, action) = match permission.action.strip_prefix("Subagent: ") {
        Some(rest) => (true, rest),
        None => (false, permission.action.as_str()),
    };
    let target = permission
        .detail
        .as_deref()
        .map(first_line)
        .filter(|line| !line.is_empty())
        .or_else(|| permission.resources.first().cloned());
    let ask = match permission.command.as_deref().map(first_line) {
        Some(command) if !command.is_empty() => format!("Run {command}?"),
        _ if action.ends_with('?') => action.to_owned(),
        _ => {
            let parts: Vec<&str> = [Some(action), target.as_deref()]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect();
            format!("Allow {}?", parts.join(" "))
        }
    };
    if subagent {
        format!("Subagent: {ask}")
    } else {
        ask
    }
}

// ---------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------

/// `IntegratedQuestionCard.vue` (Penpot Page 05). Several questions show one at a time:
/// desktop steps with header chips (`✓` when answered), a phone counts `Question 1 of N`;
/// Back / Next / Send answers move through them, and Send stops at the first unanswered one.
fn question_card(s: &AppState, k: &Kit, request: &QuestionRequest, mobile: bool) -> El {
    let c = ds::c();
    let total = request.questions.len();
    let step = s.conversation.question_step(request);
    let mut body: Vec<El> = Vec::new();

    if total > 1 && mobile {
        body.push(
            text(format!("Question {} of {total}", step + 1))
                .key(format!("question-count-{}", request.id))
                .font(ty::caption())
                .color(c.text_muted)
                .mb(2.0)
                .single_line(),
        );
    } else if total > 1 {
        body.push(
            row()
                .key(format!("question-nav-{}", request.id))
                .role("navigation")
                .label("Questions")
                .w_full()
                .min_w(0.0)
                .ml(-8.0)
                .mb(8.0)
                .gap(4.0)
                .flex_wrap()
                .children(request.questions.iter().enumerate().map(|(index, question)| {
                    let current = index == step;
                    let answered = s.conversation.answered(request, question);
                    let id = request.id.clone();
                    let label = question
                        .header
                        .clone()
                        .unwrap_or_else(|| format!("Question {}", index + 1));
                    row()
                        .key(format!("question-step-{}-{index}", request.id))
                        .role("button")
                        .focusable(true)
                        .label(label.clone())
                        .px(8.0)
                        .py(2.0)
                        .gap(6.0)
                        .radius(r::MD)
                        .center_y()
                        .fill(if current {
                            c.muted.alpha(0.60)
                        } else {
                            rune::Color::TRANSPARENT
                        })
                        .hover_fill(c.muted.alpha(0.40))
                        .on_press(move |st: &mut AppState| st.question_go(&id, index))
                        .children(answered.then(|| {
                            icon(&icons::CHECK, 12.0)
                                .color(if current { c.primary } else { c.text_muted })
                                .label("Answered")
                        }))
                        .child(
                            text(label)
                                .font(ty::caption())
                                .color(if current { c.primary } else { c.text_muted })
                                .single_line(),
                        )
                })),
        );
    }

    if let Some(question) = request.questions.get(step) {
        let key = answer_key(&request.id, &question.key);
        body.extend(question_block(s, k, request, question, &key, mobile));
    }

    // Footer: the validation note, then Back, Next or Send.
    let last = step + 1 >= total;
    let attempted = s.conversation.question_attempted.contains(&request.id);
    let unanswered = request.questions.get(step).is_some_and(|q| !s.conversation.ready(request, q));
    // `flex-1` is `flex: 1 1 0%`: the buttons share the row whatever their labels' widths.
    let grow = |el: El| {
        if mobile {
            el.grow(1.0).flex_basis(0.0)
        } else {
            el
        }
    };
    let mut footer = row()
        .key(format!("question-footer-{}", request.id))
        .w_full()
        .min_w(0.0)
        .mt(12.0)
        .gap(8.0)
        .center_y();
    if attempted && unanswered {
        footer = footer.child(
            text("Answer this question to send.")
                .key(format!("question-missing-{}", request.id))
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .single_line(),
        );
    }
    // Vue's footer is `justify-end`; on a phone its `flex-1` buttons take the whole row.
    if !mobile {
        footer = footer.child(spacer());
    }
    if step > 0 {
        let id = request.id.clone();
        let back = move |st: &mut AppState| st.question_go(&id, step - 1);
        let key = format!("question-back-{}", request.id);
        footer = footer.child(if mobile {
            grow(phone_button_sized(key, "Back".into(), Tone::Secondary, false, back))
        } else {
            forms::xs_ghost_button("Back", back, k).key(key)
        });
    }
    if !last {
        let id = request.id.clone();
        let next = move |st: &mut AppState| st.question_go(&id, step + 1);
        let key = format!("question-next-{}", request.id);
        footer = footer.child(if mobile {
            grow(phone_button_sized(key, "Next".into(), Tone::Primary, false, next))
        } else {
            forms::xs_primary_button("Next", false, next, k).key(key)
        });
    } else {
        let copy = request.clone();
        let label = if total > 1 {
            "Send answers"
        } else {
            "Send answer"
        };
        let send = move |st: &mut AppState| st.question_send(&copy);
        let key = format!("question-send-{}", request.id);
        footer = footer.child(if mobile {
            grow(phone_button_sized(key, label.into(), Tone::Primary, false, send))
        } else {
            forms::xs_primary_button(label, false, send, k).key(key)
        });
    }
    body.push(footer);

    let card = shell(format!("question-card-{}", request.id))
        .gap(0.0)
        .radius(if mobile { r::BOT_BUBBLE } else { r::XL })
        .children(body);
    if s.conversation.is_responding(&request.id) || s.conversation.observing {
        card.inert().opacity(0.5)
    } else {
        card
    }
}

/// One question: header (single questions only), the question, `Choose any that apply.`,
/// option rows (`bg-muted/40` when chosen) and the `Something else…` row.
fn question_block(
    s: &AppState,
    k: &Kit,
    request: &QuestionRequest,
    question: &Question,
    key: &str,
    mobile: bool,
) -> Vec<El> {
    let c = ds::c();
    let mut out = Vec::new();
    if let Some(header) = question.header.as_ref().filter(|_| request.questions.len() == 1) {
        out.push(
            text(header.clone())
                .w_full()
                .mb(2.0)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }
    out.push(
        text(question.question.clone())
            .key(format!("question-text-{}-{}", request.id, question.key))
            .w_full()
            .min_w(0.0)
            .font(if mobile {
                ty::question_mobile()
            } else {
                ty::ui_control()
            })
            .color(c.primary)
            .wrap(),
    );
    if question.multiple {
        out.push(
            text("Choose any that apply.")
                .w_full()
                .mt(2.0)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }

    let mut options = col()
        .key(format!("question-options-{}-{}", request.id, question.key))
        .w_full()
        .min_w(0.0)
        .ml(-8.0)
        .mt(8.0)
        .gap(2.0);
    for option in &question.options {
        let chosen = s.conversation.chosen(key, &option.label);
        let label = option.label.clone();
        let toggle_key = key.to_owned();
        let multiple = question.multiple;
        options = options.child(
            option_row(
                format!("qopt-{}-{}-{}", request.id, question.key, option.label),
                multiple,
                chosen,
                mobile,
                &option.label,
                move |st: &mut AppState| {
                    st.conversation.choose_question_option(&toggle_key, &label, multiple);
                },
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(option.label.clone())
                            .font(option_font(mobile))
                            .color(c.primary)
                            .wrap(),
                    )
                    .children(
                        option
                            .description
                            .clone()
                            .map(|d| text(d).font(ty::caption()).color(c.text_muted).wrap()),
                    ),
            ),
        );
    }

    if question.custom {
        let draft = s.conversation.drafts.get(key).cloned().unwrap_or_default();
        let edit_key = key.to_owned();
        let change_key = key.to_owned();
        let multiple = question.multiple;
        let advance = request.clone();
        let no_options = question.options.is_empty();
        let input = TextInput::new(&draft)
            .plain()
            .placeholder(if no_options {
                "Type your answer"
            } else {
                "Type your own answer"
            })
            .label(format!("Your own answer to {}", question.question))
            .width(None)
            .height(if no_options { 32.0 } else { 18.0 })
            .text_style(if no_options {
                ty::ui_row()
            } else {
                ty::caption()
            })
            .on_edit(move |st: &mut AppState| {
                st.conversation.drafts.entry(edit_key.clone()).or_default()
            })
            .on_change(move |st: &mut AppState, _| {
                st.conversation.question_other.insert(change_key.clone());
                if !multiple {
                    st.conversation.answers.remove(&change_key);
                }
            })
            .on_submit(move |st: &mut AppState, _| st.question_advance(&advance))
            .build(k)
            .grow(1.0);
        if no_options {
            options = options.child(
                row()
                    .key(format!("qcustom-{}-{}", request.id, question.key))
                    .w_full()
                    .px(8.0)
                    .radius(r::LG)
                    .hover_fill(c.muted.alpha(0.40))
                    .child(input),
            );
        } else {
            let checked = s.conversation.other_checked(key, multiple);
            let toggle_key = key.to_owned();
            options = options.child(
                option_row(
                    format!("qother-{}-{}", request.id, question.key),
                    multiple,
                    checked,
                    mobile,
                    "Something else",
                    move |st: &mut AppState| {
                        st.conversation.toggle_question_other(&toggle_key, multiple);
                    },
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text("Something else…")
                                .font(option_font(mobile))
                                .color(c.primary)
                                .single_line(),
                        )
                        .child(input),
                ),
            );
        }
    }
    out.push(options);
    out
}

fn option_font(mobile: bool) -> TextStyle {
    if mobile {
        ty::option_mobile()
    } else {
        ty::ui_row()
    }
}

/// An answer row: `rounded-lg px-2 py-1.5 hover:bg-muted/40` (phones `min-h-12 rounded-xl
/// py-3`), `bg-muted/40` when chosen, with a checkbox or radio mark.
fn option_row(
    key: String,
    multiple: bool,
    chosen: bool,
    mobile: bool,
    label: &str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role(if multiple { "checkbox" } else { "radio" })
        .focusable(true)
        .label(label.to_owned())
        .checked(chosen)
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 48.0 } else { 0.0 })
        .px(8.0)
        .py(if mobile { 12.0 } else { 6.0 })
        .gap(12.0)
        .radius(if mobile { r::XL } else { r::LG })
        .items_start()
        .fill(if chosen {
            c.muted.alpha(0.40)
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(c.muted.alpha(0.40))
        .on_press(on_press)
        .child(choice_mark(multiple, chosen))
}

/// `Checkbox.vue` (`#FAFAFA` square + `#18181B` check) or `RADIO_CLASS` (filled ring with a
/// dark centre), unchecked `white/25` hairline.
fn choice_mark(multiple: bool, chosen: bool) -> El {
    let c = ds::c();
    let mark = col()
        .w(16.0)
        .h(16.0)
        .mt(2.0)
        .radius(if multiple { r::BASE } else { r::FULL })
        .center()
        .a11y_hidden();
    match (multiple, chosen) {
        (true, true) => mark.fill(c.primary).child(icon(&icons::CHECK, 12.0).color(c.primary_fg)),
        (false, true) => mark
            .fill(c.primary)
            .child(el().w(6.0).h(6.0).radius(r::FULL).fill(c.primary_fg)),
        _ => mark.border(1.0, c.checkbox_border),
    }
}

// ---------------------------------------------------------------------------
// NotifyUser (`NotifyUserCard.vue`, Penpot Page 05): shown in the transcript (Slice B)
// ---------------------------------------------------------------------------

/// An agent's `notify_user` request, laid out like a figure: the title row (with an
/// `Urgent` pill and time), then a `rounded-lg border bg-card p-4` box with the message and,
/// when a child's request went to its parent, `GitFork` "Sent to the parent agent".
pub fn notify_card(request: &NotifyRequest, k: &Kit) -> El {
    let c = ds::c();
    let md_style = ds::patterm_markdown_style(k);
    let id = request.id.clone();
    let mut header = row().w_full().min_w(0.0).mb(6.0).gap(8.0).center_y().child(
        text(request.title.clone())
            .font(ty::ui_control())
            .color(c.primary)
            .grow(1.0)
            .min_w(0.0)
            .wrap(),
    );
    if request.urgent {
        header = header.child(
            row()
                .key(format!("notify-urgent-{}", request.id))
                .h(20.0)
                .px(8.0)
                .radius(r::FULL)
                .center()
                .fill(c.warning.alpha(0.12))
                .child(text("Urgent").font(ty::caption()).color(c.warning).single_line()),
        );
    }
    if let Some(time) = request.time_label() {
        header = header.child(text(time).font(ty::caption()).color(c.text_muted).single_line());
    }
    header = header.child(
        crate::components::icon_button(
            format!("notify-dismiss-{}", request.id),
            &icons::CLOSE,
            format!("Dismiss {}", request.title),
            24.0,
            move |st: &mut AppState| st.conversation.dismiss_notify(&id),
        )
        .help("Dismiss"),
    );

    let mut panel = col()
        .key(format!("notify-body-{}", request.id))
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .gap(12.0)
        .radius(r::LG)
        .fill(c.surface)
        .border(
            1.0,
            if request.urgent {
                c.warning.alpha(0.40)
            } else {
                c.border
            },
        );
    if !request.message.is_empty() {
        panel = panel.child(
            message_text::markdown(&request.message, cfg!(target_os = "android"))
                .selectable(true)
                .wrap_anywhere(true)
                .render(&md_style),
        );
    }
    if request.routed_to_parent {
        panel = panel.child(
            row()
                .key(format!("notify-routed-{}", request.id))
                .gap(6.0)
                .center_y()
                .child(icon(&icons::GIT_FORK, 14.0).color(c.text_muted))
                .child(
                    text("Sent to the parent agent")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                ),
        );
    }

    col()
        .key(format!("notify-card-{}", request.id))
        .role("region")
        .label(request.title.clone())
        .w_full()
        .min_w(0.0)
        .py(4.0)
        .child(header)
        .child(panel)
}

// ---------------------------------------------------------------------------
// Forms (`IntegratedConversation.vue:103-202`)
// ---------------------------------------------------------------------------

fn form_card(s: &AppState, k: &Kit, form: &FormRequest, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let busy = s.conversation.is_responding(&form.id) || s.conversation.observing;
    let mut body: Vec<El> = vec![
        text(form.title.clone())
            .key(format!("form-title-{}", form.id))
            .w_full()
            .min_w(0.0)
            .font(TextStyle::new(14.0, 500.0).lh(20.0))
            .color(c.primary)
            .wrap(),
    ];
    if let Some(detail) = form.detail.as_ref().filter(|d| !d.is_empty()) {
        body.push(caption(format!("form-detail-{}", form.id), detail.clone()).mt(2.0));
    }

    for field in &form.fields {
        if !s.conversation.field_visible(form, field) {
            continue;
        }
        body.push(form_field(s, k, form, field, mobile, layer));
    }

    if let Some(error) = s.conversation.form_errors.get(&form.id) {
        body.push(
            components::error_line(error.clone())
                .key(format!("form-error-{}", form.id))
                .w_full()
                .mt(8.0),
        );
    }

    let decline = form.clone();
    let accept = form.clone();
    body.push(
        row()
            .key(format!("form-actions-{}", form.id))
            .w_full()
            .min_w(0.0)
            .mt(12.0)
            .gap(8.0)
            .center_y()
            .child(spacer())
            .children((form.declinable == Some(true)).then(|| {
                button(
                    format!("form-decline-{}", form.id),
                    "Decline",
                    Tone::Ghost,
                    28.0,
                    busy,
                    move |st: &mut AppState| st.reply_form(&decline, FormChoice::Decline),
                )
            }))
            .child(button(
                format!("form-send-{}", form.id),
                "Submit",
                Tone::Primary,
                28.0,
                busy,
                move |st: &mut AppState| st.submit_form(&accept),
            )),
    );

    shell(format!("form-card-{}", form.id))
        .role("region")
        .label(form.title.clone())
        .children(body)
}

/// One field: `text-xs font-medium` label with a red `*` when required, a muted description,
/// then its control (`h-8 rounded-md border border-input px-2.5 text-sm`).
fn form_field(
    s: &AppState,
    k: &Kit,
    form: &FormRequest,
    field: &FormField,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let key = field_key(&form.id, &field.key);
    let title = field.title.clone().unwrap_or_else(|| field.key.clone());
    let mut out = col().key(format!("form-field-{key}")).w_full().min_w(0.0).mt(12.0).child(
        row()
            .w_full()
            .min_w(0.0)
            .child(
                text(title.clone())
                    .font(TextStyle::new(12.0, 500.0).lh(16.0))
                    .color(c.primary)
                    .min_w(0.0)
                    .shrink()
                    .wrap(),
            )
            .children(field.required.then(|| {
                text(" *")
                    .key(format!("form-required-{key}"))
                    .font(TextStyle::new(12.0, 500.0).lh(16.0))
                    .color(c.danger)
                    .a11y_hidden()
                    .single_line()
            })),
    );
    if let Some(description) = field.description.as_ref().filter(|d| !d.is_empty()) {
        out = out.child(caption(format!("form-desc-{key}"), description.clone()).mt(2.0));
    }
    let control = match field.kind {
        FormFieldType::Boolean => {
            let chosen = s.conversation.chosen(&key, "true");
            let toggle_key = key.clone();
            row()
                .key(format!("fopt-{key}"))
                .role("checkbox")
                .focusable(true)
                .checked(chosen)
                .label(field.title.clone().unwrap_or_else(|| "Yes".into()))
                .mt(4.0)
                .gap(8.0)
                .center_y()
                .on_press(move |st: &mut AppState| {
                    st.conversation.toggle_choice(&toggle_key, "true", false);
                })
                .child(small_check(chosen))
                .child(
                    text(field.title.clone().unwrap_or_else(|| "Yes".into()))
                        .font(ty::caption())
                        .color(c.primary)
                        .single_line(),
                )
        }
        FormFieldType::Multiselect => {
            let mut chips = row()
                .key(format!("fchips-{key}"))
                .w_full()
                .min_w(0.0)
                .mt(4.0)
                .gap(8.0)
                .flex_wrap();
            for option in &field.options {
                let chosen = s.conversation.chosen(&key, &option.value);
                let value = option.value.clone();
                let toggle_key = key.clone();
                chips = chips.child(
                    row()
                        .key(format!("fopt-{key}-{}", option.value))
                        .role("checkbox")
                        .focusable(true)
                        .checked(chosen)
                        .label(option.label.clone())
                        .px(8.0)
                        .py(4.0)
                        .gap(6.0)
                        .radius(r::MD)
                        .center_y()
                        .border(1.0, c.border)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(c.muted.alpha(0.40))
                        .on_press(move |st: &mut AppState| {
                            st.conversation.toggle_choice(&toggle_key, &value, true);
                        })
                        .child(small_check(chosen))
                        .child(
                            text(option.label.clone())
                                .font(ty::caption())
                                .color(c.primary)
                                .single_line(),
                        ),
                );
            }
            chips
        }
        FormFieldType::External => text(field.url.clone().unwrap_or_default())
            .key(format!("flink-{key}"))
            .w_full()
            .mt(4.0)
            .font(ty::caption())
            .color(c.primary)
            .wrap()
            .selectable(true),
        _ if !field.options.is_empty() && !field.custom => {
            form_select(s, field, &key, mobile, layer)
        }
        _ => {
            let draft = s.conversation.drafts.get(&key).cloned().unwrap_or_default();
            let edit_key = key.clone();
            row()
                .key(format!("finput-{key}"))
                .w_full()
                .min_w(0.0)
                .h(32.0)
                .mt(4.0)
                .px(10.0)
                .radius(r::MD)
                .border(1.0, c.border)
                .center_y()
                .child(
                    TextInput::new(&draft)
                        .plain()
                        .placeholder(field.placeholder.clone().unwrap_or_default())
                        .label(title)
                        .width(None)
                        .text_style(TextStyle::new(14.0, 400.0).lh(20.0))
                        .on_edit(move |st: &mut AppState| {
                            st.conversation.drafts.entry(edit_key.clone()).or_default()
                        })
                        .build(k)
                        .grow(1.0),
                )
        }
    };
    out.child(control)
}

/// A 14px checkbox square (`Checkbox.vue` at the form's `text-xs` size).
fn small_check(chosen: bool) -> El {
    let c = ds::c();
    let mark = col().w(14.0).h(14.0).radius(r::BASE).center().a11y_hidden();
    if chosen {
        mark.fill(c.primary).child(icon(&icons::CHECK, 10.0).color(c.primary_fg))
    } else {
        mark.border(1.0, c.checkbox_border)
    }
}

/// The native `<select>`: an `h-8` field reading `Select an answer` until chosen; its options
/// open beneath it.
fn form_select(
    s: &AppState,
    field: &FormField,
    key: &str,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let chosen = s
        .conversation
        .answers
        .get(key)
        .and_then(|values| values.first())
        .and_then(|value| field.options.iter().find(|o| &o.value == value));
    let open = s.conversation.form_select_open.as_deref() == Some(key);
    let toggle = key.to_owned();
    let mut out = col().key(format!("fselect-{key}")).w_full().min_w(0.0).mt(4.0).child(
        row()
            .key(format!("fselect-trigger-{key}"))
            .role("button")
            .focusable(true)
            .label(field.title.clone().unwrap_or_else(|| field.key.clone()))
            .w_full()
            .min_w(0.0)
            .h(32.0)
            .px(10.0)
            .gap(6.0)
            .radius(r::MD)
            .border(1.0, c.border)
            .center_y()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.40))
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                let open = st.conversation.form_select_open.as_deref() == Some(toggle.as_str());
                st.conversation.form_select_open = (!open).then(|| toggle.clone());
            })
            .child(
                text(chosen.map(|o| o.label.clone()).unwrap_or_else(|| "Select an answer".into()))
                    .font(TextStyle::new(14.0, 400.0).lh(20.0))
                    .color(if chosen.is_some() {
                        c.primary
                    } else {
                        c.text_muted
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(icon(&icons::CHEVRONS_UP_DOWN, 12.0).color(c.text_muted.alpha(0.60))),
    );
    if open && mobile {
        let options: Vec<SelectOption> = field
            .options
            .iter()
            .map(|option| SelectOption::new(option.value.clone(), option.label.clone()))
            .collect();
        let current = chosen.map(|option| option.value.as_str());
        let title = field.title.clone().unwrap_or_else(|| field.key.clone());
        let choose_key = key.to_owned();
        let close_key = key.to_owned();
        layer.push(crate::components::choice_sheet(
            &format!("fselect-{key}"),
            &title,
            s.sheet_bottom_inset(),
            &options,
            current,
            move |st: &mut AppState| {
                if st.conversation.form_select_open.as_deref() == Some(close_key.as_str()) {
                    st.conversation.form_select_open = None;
                }
            },
            move |st: &mut AppState, value: &str, _tx: &mut rune::Tx| {
                let key = choose_key.clone();
                st.conversation.choose_only(&key, value);
                st.conversation.form_select_open = None;
            },
        ));
    } else if open {
        out = out.child(
            col()
                .key(format!("fselect-list-{key}"))
                .role("listbox")
                .w_full()
                .min_w(0.0)
                .mt(4.0)
                .padding(4.0)
                .radius(r::MD)
                .fill(c.popover)
                .border(1.0, c.border)
                .children(field.options.iter().map(|option| {
                    let selected = chosen.is_some_and(|o| o.value == option.value);
                    let choose_key = key.to_owned();
                    let value = option.value.clone();
                    row()
                        .key(format!("fselect-opt-{key}-{}", option.value))
                        .role("option")
                        .focusable(true)
                        .label(option.label.clone())
                        .w_full()
                        .min_w(0.0)
                        .h(28.0)
                        .px(8.0)
                        .gap(8.0)
                        .radius(r::SM)
                        .center_y()
                        .fill(Color::TRANSPARENT)
                        .hover_fill(c.muted.alpha(0.60))
                        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                            tx.instant();
                            st.conversation.choose_only(&choose_key, &value);
                            st.conversation.form_select_open = None;
                        })
                        .child(
                            text(option.label.clone())
                                .font(ty::ui_row())
                                .color(c.primary)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(selected.then(|| icon(&icons::CHECK, 14.0).color(c.primary)))
                })),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// Close request (`CloseRequestCard.vue`) & snooze (`SnoozeCard.vue`)
// ---------------------------------------------------------------------------

fn close_card(s: &AppState, k: &Kit) -> Option<El> {
    let c = ds::c();
    let session = s.active_session()?;
    let request = session.close_request.clone()?;
    let busy = s.conversation.is_responding("close");
    // Running subagents close with it.
    let subagents = s
        .sessions
        .iter()
        .filter(|child| {
            child.parent_id.as_deref() == Some(session.id.as_str()) && !session_ended(&child.status)
        })
        .count();
    let mut card = shell("close-request-card").role("region").label("Close request").child(
        text("Ready to close")
            .key("close-title")
            .w_full()
            .font(TextStyle::new(14.0, 500.0).lh(20.0))
            .color(c.primary)
            .single_line(),
    );
    if !request.summary.trim().is_empty() {
        card = card.child(
            col()
                .key("close-summary")
                .w_full()
                .min_w(0.0)
                .mt(2.0)
                .max_h(160.0)
                .scroll(ScrollSpec::default())
                .child(caption("close-summary-text", request.summary.clone())),
        );
    }
    card = card.child(
        inline_input(
            &s.conversation.close_feedback,
            "Tell the agent why it should stay open (optional)",
            "Reason to keep the agent open",
            k,
            |st: &mut AppState| &mut st.conversation.close_feedback,
            Some(|st: &mut AppState| st.answer_close_request(CloseRequestDecision::KeepOpen)),
        )
        .key("close-feedback")
        .mt(8.0),
    );
    let mut actions = row()
        .key("close-actions")
        .w_full()
        .min_w(0.0)
        .mt(12.0)
        .gap(8.0)
        .center_y()
        .flex_wrap();
    if subagents > 0 {
        actions = actions.child(
            text(if subagents == 1 {
                "Also closes 1 running subagent.".to_owned()
            } else {
                format!("Also closes {subagents} running subagents.")
            })
            .key("close-subagents")
            .font(ty::caption())
            .color(c.text_muted)
            .min_w(0.0)
            .shrink()
            .truncate(),
        );
    }
    actions = actions
        .child(spacer())
        .child(button(
            "close-keep-open",
            "Keep open",
            Tone::Ghost,
            28.0,
            busy,
            |st: &mut AppState| st.answer_close_request(CloseRequestDecision::KeepOpen),
        ))
        .child(button(
            "close-accept",
            "Close",
            Tone::Primary,
            28.0,
            busy,
            |st: &mut AppState| st.answer_close_request(CloseRequestDecision::Close),
        ));
    Some(card.child(actions))
}

/// `SnoozeCard.vue`: `Moon` 16px, the caption and reminder, then ghost `Wake` (snoozed) or
/// `Dismiss` (woken with a reminder still showing).
fn snooze_card(s: &AppState) -> Option<El> {
    let c = ds::c();
    let snooze = s.active_session()?.snooze.clone()?;
    let snoozed = snooze.snoozed_at.is_some();
    let reminder = snooze.reminder.filter(|r| !r.trim().is_empty());
    if !snoozed && reminder.is_none() {
        return None;
    }
    Some(
        row()
            .key("snooze-card")
            .role("region")
            .label(if snoozed {
                "Snoozed"
            } else {
                "Snooze reminder"
            })
            .w_full()
            .min_w(0.0)
            .px(16.0)
            .py(12.0)
            .gap(12.0)
            .items_start()
            .radius(r::XL)
            .fill(c.surface)
            .border(1.0, c.border)
            .shadow(0.0, 2.0, Color::BLACK.alpha(0.28))
            .child(col().pt(2.0).child(icon(&icons::MOON, 16.0).color(c.text_muted)))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(if snoozed {
                            "Snoozed until its next message"
                        } else {
                            "Reminder from when you snoozed it"
                        })
                        .key("snooze-caption")
                        .w_full()
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                    )
                    .children(reminder.map(|reminder| {
                        col()
                            .key("snooze-reminder")
                            .w_full()
                            .min_w(0.0)
                            .mt(2.0)
                            .max_h(160.0)
                            .scroll(ScrollSpec::default())
                            .child(
                                text(reminder)
                                    .w_full()
                                    .min_w(0.0)
                                    .font(TextStyle::new(14.0, 400.0).lh(20.0))
                                    .color(c.primary)
                                    .wrap()
                                    .selectable(true),
                            )
                    })),
            )
            .child(if snoozed {
                button(
                    "snooze-wake",
                    "Wake",
                    Tone::Ghost,
                    28.0,
                    false,
                    |st: &mut AppState| st.wake_agent(),
                )
            } else {
                button(
                    "snooze-dismiss",
                    "Dismiss",
                    Tone::Ghost,
                    28.0,
                    false,
                    |st: &mut AppState| st.dismiss_snooze_reminder(),
                )
            }),
    )
}

// ---------------------------------------------------------------------------
// Held prompts (`IntegratedConversation.vue:208-218`)
// ---------------------------------------------------------------------------

fn queue_list(s: &AppState, mobile: bool) -> Option<El> {
    let c = ds::c();
    let held = s.conversation.held_queue();
    if held.is_empty() {
        return None;
    }
    Some(
        col()
            .key("conv-queue")
            .role("list")
            .label("Queued messages")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(6.0)
            .gap(4.0)
            .radius(r::LG)
            .border(1.0, c.border_60)
            .children(held.into_iter().map(|entry| queue_row(s, entry, mobile))),
    )
}

/// One compact, aligned single line for a queued prompt. Explicit line breaks and control
/// whitespace in timer notifications would otherwise render as multiple lines above the row;
/// the original `QueuedMessage::text` is never changed and is what delivery uses.
pub(crate) fn queue_summary(value: &str) -> String {
    let mut summary = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !summary.is_empty() && !summary.ends_with(' ') {
                summary.push(' ');
            }
        } else {
            summary.push(ch);
        }
    }
    while summary.ends_with(' ') {
        summary.pop();
    }
    summary
}

fn queue_row(s: &AppState, entry: &QueuedMessage, mobile: bool) -> El {
    let c = ds::c();
    let busy = entry.reason.as_deref() == Some("sending")
        || s.conversation.is_responding(&format!("queue:{}", entry.id));
    let cannot_reply = s.conversation.observing || s.conversation_ended();
    let unconfirmed = entry.delivery == QueueDelivery::Unconfirmed;
    let action_h = if mobile { 44.0 } else { 24.0 };
    let status = || {
        text(queue_label(entry))
            .key(format!("queue-label-{}", entry.id))
            .font(ty::caption())
            .color(if entry.error.is_some() {
                c.danger
            } else {
                c.text_muted
            })
    };
    let summary = || {
        text(queue_summary(&entry.text))
            .key(format!("queue-text-{}", entry.id))
            .font(ty::caption())
            .color(c.primary)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
    };
    let mut buttons = Vec::new();
    if unconfirmed {
        let id = entry.id.clone();
        buttons.push(button(
            format!("queue-check-{}", entry.id),
            "Check delivery",
            Tone::Ghost,
            action_h,
            busy,
            move |st: &mut AppState| st.check_queue_delivery(&id),
        ));
    } else if entry.error.is_some() {
        let id = entry.id.clone();
        buttons.push(button(
            format!("queue-steer-{}", entry.id),
            "Send now",
            Tone::Ghost,
            action_h,
            busy || cannot_reply,
            move |st: &mut AppState| st.update_queue(&id, QueueAction::Steer),
        ));
    }
    let id = entry.id.clone();
    buttons.push(button(
        format!("queue-remove-{}", entry.id),
        if unconfirmed { "Dismiss" } else { "Cancel" },
        Tone::Ghost,
        action_h,
        busy || cannot_reply,
        move |st: &mut AppState| st.update_queue(&id, QueueAction::Cancel),
    ));
    let mut line = if mobile {
        col()
            .key(format!("queue-row-{}", entry.id))
            .role("listitem")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(
                row()
                    .key(format!("queue-summary-{}", entry.id))
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(status())
                    .child(summary()),
            )
            .child(
                row()
                    .key(format!("queue-actions-{}", entry.id))
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .children(buttons.into_iter().map(|action| action.grow(1.0))),
            )
    } else {
        row()
            .key(format!("queue-row-{}", entry.id))
            .role("listitem")
            .w_full()
            .min_w(0.0)
            .min_h(24.0)
            .gap(8.0)
            .center_y()
            .child(status())
            .child(summary())
            .children(buttons)
    };
    if let Some(error) = &entry.error {
        line = line.help(if unconfirmed {
            format!("{error} It may already have reached the agent; check before sending it again.")
        } else {
            error.clone()
        });
    }
    line
}

/// `Delivery uncertain` (`IntegratedConversation.vue:220-228`).
fn uncertain_box(s: &AppState) -> Option<El> {
    let c = ds::c();
    let uncertain = s.conversation.uncertain.as_ref()?;
    Some(
        col()
            .key("conv-uncertain")
            .role("status")
            .w_full()
            .min_w(0.0)
            .padding(12.0)
            .radius(r::LG)
            .fill(c.muted.alpha(0.20))
            .border(1.0, c.border)
            .child(
                text("Delivery uncertain")
                    .w_full()
                    .font(TextStyle::new(14.0, 500.0).lh(20.0))
                    .color(c.primary)
                    .single_line(),
            )
            .child(
                caption(
                    "conv-uncertain-detail",
                    format!(
                        "{} The prompt may already be running; check the transcript before sending again.",
                        uncertain.message
                    ),
                )
                .mt(4.0),
            )
            .child(
                row()
                    .mt(8.0)
                    .gap(8.0)
                    .child(button(
                        "conv-uncertain-check",
                        "Check delivery",
                        Tone::Outline,
                        32.0,
                        false,
                        |st: &mut AppState| st.reconcile_delivery(),
                    ))
                    .child(button(
                        "conv-uncertain-resend",
                        "Send again",
                        Tone::Secondary,
                        32.0,
                        false,
                        |st: &mut AppState| st.send_uncertain_again(),
                    ))
                    // A command has no echo to settle it: after checking the transcript the
                    // owner can let it go without running it again. The draft stays.
                    .children(uncertain.command.is_some().then(|| {
                        button(
                            "conv-uncertain-dismiss",
                            "Dismiss",
                            Tone::Ghost,
                            32.0,
                            false,
                            |st: &mut AppState| st.dismiss_uncertain_command(),
                        )
                    })),
            )
            .child(
                text("Sending again submits a new message and can run the prompt twice.")
                    .w_full()
                    .mt(4.0)
                    .font(TextStyle::new(10.0, 400.0).lh(14.0))
                    .color(c.text_muted)
                    .wrap(),
            ),
    )
}

// ---------------------------------------------------------------------------
// Background tasks (`IntegratedTaskShelf.vue`, `IntegratedTaskStatusIcon.vue`)
// ---------------------------------------------------------------------------

/// `IntegratedTaskStatusIcon`: a spinning loader while it runs, `X` when it failed, a check
/// when done, `Pause`, or a square once stopped.
pub(crate) fn task_status_icon(status: TaskStatus) -> El {
    let c = ds::c();
    match status {
        TaskStatus::Running | TaskStatus::Pending => icon(&icons::LOADER_CIRCLE, 14.0)
            .color(c.primary)
            .looping(LoopSpec::rotation(1.1)),
        TaskStatus::Failed => icon(&icons::CLOSE, 14.0).color(c.danger),
        TaskStatus::Completed => icon(&icons::CHECK, 14.0).color(c.text_muted),
        TaskStatus::Paused => icon(&icons::PAUSE, 14.0).color(c.text_muted),
        TaskStatus::Stopped => icon(&icons::SQUARE, 14.0).color(c.text_muted),
    }
    .a11y_hidden()
}

fn task_kind_icon(task: &Task) -> &'static rune::Icon {
    match task_kind_label(task).as_str() {
        "Agent" | "Remote agent" | "Teammate" => &icons::BOT,
        "Shell" => &icons::SQUARE_TERMINAL,
        "Workflow" => &icons::WORKFLOW,
        "Swarm" | "Team" => &icons::USERS,
        "Monitor" => &icons::ACTIVITY,
        _ => &icons::CIRCLE_DASHED,
    }
}

/// The shelf docked flush on the composer's top edge (`mx-3 rounded-t-lg border border-b-0
/// bg-muted/25`). Its list opens upwards, above the `h-8` trigger.
pub fn task_shelf(s: &AppState) -> Option<El> {
    let c = ds::c();
    // Native children live in the agent family sidebar, not the shell/job shelf.
    let tasks: Vec<&Task> = s
        .conversation
        .tasks()
        .iter()
        .filter(|task| task.native_agent.is_none())
        .collect();
    if tasks.is_empty() || s.conversation_ended() {
        return None;
    }
    let open = s.conversation.task_shelf_open;
    let summary = if tasks.iter().any(|t| task_active(t.status)) {
        TaskStatus::Running
    } else if tasks.iter().any(|t| t.status == TaskStatus::Failed) {
        TaskStatus::Failed
    } else {
        TaskStatus::Completed
    };
    let latest = task_latest(tasks.iter().copied());

    let mut trigger = row()
        .key("conv-tasks-hdr")
        .role("button")
        .focusable(true)
        .label("Background tasks")
        .expanded(open)
        .w_full()
        .min_w(0.0)
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            // Pinned rows ride the moving bottom edge in both directions.
            tx.follow_edge();
            st.conversation.task_shelf_open = !st.conversation.task_shelf_open;
        })
        .child(task_status_icon(summary))
        .child(
            text("Background tasks")
                .font(TextStyle::new(12.0, 440.0).lh(16.0))
                .color(c.primary)
                .single_line(),
        );
    trigger = match latest {
        Some(latest) => trigger.child(
            text(task_preview(&latest))
                .key("conv-tasks-latest")
                .font(ty::caption())
                .color(c.text_muted)
                .opacity(if open { 0.0 } else { 1.0 })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        ),
        None => trigger.child(spacer().key("conv-tasks-spacer")),
    };
    trigger = trigger
        .child(
            text(task_count_parts(tasks.iter().copied()).join(" · "))
                .key("conv-tasks-count")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
        .child(
            icon(&icons::CHEVRON_UP, 14.0)
                .key("conv-tasks-chev")
                .color(c.text_muted)
                .rotate(if open { std::f32::consts::PI } else { 0.0 })
                .rotate_motion(motion::SHELF_GLIDE)
                .a11y_hidden(),
        );

    let mut list_clip = col()
        .key("conv-tasks-clip")
        .w_full()
        .min_w(0.0)
        .clip_soft(0.0)
        .motion(motion::SHELF_GLIDE);
    if open {
        list_clip = list_clip.child(
            col()
                .key("conv-tasks-list")
                .role("list")
                .w_full()
                .min_w(0.0)
                .max_h(192.0)
                .py(4.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60)
                .scroll(ScrollSpec::default())
                .transition(rune::Transition::opacity())
                .transition_motion(motion::SHELF_GLIDE, motion::popover_exit())
                .children(tasks.iter().map(|task| task_row(s, task))),
        );
    } else {
        list_clip = list_clip.h(0.0);
    }

    let inner = col()
        .key("conv-task-shelf-box")
        .w_full()
        .min_w(0.0)
        .corners([r::LG, r::LG, 0.0, 0.0])
        .clip_soft(0.0)
        .border_sides([1.0, 1.0, 0.0, 1.0], c.border)
        .fill(c.muted.alpha(0.25))
        .motion(motion::SHELF_GLIDE)
        .child(list_clip)
        .child(trigger);
    Some(
        col()
            .key("conv-task-shelf")
            .role("region")
            .label("Background tasks")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .motion(motion::SHELF_GLIDE)
            .child(inner),
    )
}

/// The task shelf's uniform row pitch (`IntegratedTaskShelf.vue` `<li>`).
const TASK_ROW_H: f32 = 28.0;

// Rune truncates to the available width but still honours explicit line breaks.
pub(crate) fn task_preview(value: &str) -> String {
    value.replace(
        [
            '\r', '\n', '\u{000b}', '\u{000c}', '\u{0085}', '\u{2028}', '\u{2029}',
        ],
        " ",
    )
}

fn task_row(s: &AppState, task: &Task) -> El {
    let c = ds::c();
    let finished = matches!(task.status, TaskStatus::Completed | TaskStatus::Stopped);
    let can_open = s.task_output_supported();
    // Vue's `<li>` holds the open button and, beside it, Stop or the chevron. A pressable
    // nested in another loses its own button in the accessibility tree, so the two stay
    // siblings here as well.
    let mut open = row()
        .key(format!("task-{}", task.id))
        .grow(1.0)
        .min_w(0.0)
        // `py-1.5` label beside an `h-6` Stop: every row, running or finished, is 28px.
        .h(TASK_ROW_H)
        .gap(8.0)
        .center_y()
        .child(task_status_icon(task.status))
        .child(icon(task_kind_icon(task), 14.0).color(c.text_muted).a11y_hidden())
        .child(
            text(task_preview(&task.label))
                .key(format!("task-label-{}", task.id))
                .font(TextStyle::new(12.0, 440.0).lh(16.0))
                .color(if finished { c.text_muted } else { c.primary })
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    open = match task_inline_detail(task) {
        Some(detail) => open.child(
            text(task_preview(detail))
                .key(format!("task-detail-{}", task.id))
                .font(ty::caption())
                .color(if task.status == TaskStatus::Failed {
                    c.danger.alpha(0.90)
                } else {
                    c.text_muted
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        ),
        None => open.child(spacer()),
    };
    // Vue `canOpen`: a button that opens the drawer, else a plain row. Without a Stop, the
    // chevron belongs to the button, so a tap on it opens the task too.
    if can_open {
        if !task.stoppable {
            open = open.child(
                icon(&icons::CHEVRON_RIGHT, 14.0)
                    .key(format!("task-chev-{}", task.id))
                    .color(c.text_muted)
                    .group_opacity(0.0, 1.0)
                    .a11y_hidden(),
            );
        }
        let open_id = task.id.clone();
        open = open
            .role("button")
            .focusable(true)
            .label(format!("Open {}", task.label))
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.open_task(&open_id);
            });
    }
    let line = row()
        .key(format!("task-line-{}", task.id))
        .w_full()
        .min_w(0.0)
        .h(TASK_ROW_H)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .hover_group()
        .child(open);
    if task.stoppable {
        let id = task.id.clone();
        let busy =
            s.conversation.is_responding(&format!("task:{}", task.id)) || s.conversation.observing;
        line.child(
            button(
                format!("task-stop-{}", task.id),
                if task.stops_all { "Stop all" } else { "Stop" },
                Tone::Ghost,
                24.0,
                busy,
                move |st: &mut AppState| st.stop_task(&id),
            )
            // Vue's `aria-label` names the task it stops.
            .label(if task.stops_all {
                format!("Stop all background commands, including {}", task.label)
            } else {
                format!("Stop {}", task.label)
            })
            .group_opacity(0.0, 1.0),
        )
    } else {
        line
    }
}

// ---------------------------------------------------------------------------
// Usage & helpers
// ---------------------------------------------------------------------------

/// The usage tooltip's rows, as label/value pairs.
pub fn usage_rows(usage: &patterm_protocol::conversation::Usage) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(context) = usage.context_tokens {
        let value = match context_percent(usage) {
            Some(percent) => format!(
                "{} / {} ({percent}%)",
                compact_tokens(context),
                usage.context_window.map(compact_tokens).unwrap_or_default()
            ),
            None => compact_tokens(context),
        };
        rows.push(("Context".into(), value));
    }
    if usage.input_tokens.is_some() || usage.output_tokens.is_some() {
        rows.push((
            "Tokens".into(),
            format!(
                "{} in · {} out",
                compact_tokens(usage.input_tokens.unwrap_or(0)),
                compact_tokens(usage.output_tokens.unwrap_or(0))
            ),
        ));
    }
    if let Some(cost) = usage.cost_usd {
        rows.push(("Cost".into(), format_cost(cost)));
    }
    for limit in &usage.limits {
        rows.push((limit.label.clone(), format!("{}% used", limit.used_percent.round())));
    }
    rows
}

/// `formatCost`: dollars to the cent under $10, whole dollars above.
pub fn format_cost(cost: f64) -> String {
    if cost < 10.0 {
        format!("${cost:.2}")
    } else {
        format!("${cost:.0}")
    }
}

pub fn context_percent(usage: &patterm_protocol::conversation::Usage) -> Option<u32> {
    let context = usage.context_tokens?;
    let window = usage.context_window.filter(|window| *window > 0)?;
    Some((((context as f64 / window as f64) * 100.0).round() as u32).min(100))
}

pub fn compact_tokens(value: u64) -> String {
    if value >= 1_000_000_000 {
        format!("{:.1}B", value as f64 / 1_000_000_000.0)
    } else if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{}k", (value as f64 / 1_000.0).round() as u64)
    } else {
        value.to_string()
    }
}

/// Vue `docked`: on a phone a pending permission, question or form takes the composer's place,
/// within a thumb's reach; the composer returns once it is answered.
pub fn docked(s: &AppState, mobile: bool) -> bool {
    mobile
        && !s.conversation_ended()
        && s.conversation_controlling()
        && (!s.conversation.permissions().is_empty()
            || !s.conversation.questions().is_empty()
            || !s.conversation.forms().is_empty())
}

/// The usage ring's fill colour: calm until the context runs low.
pub fn usage_tone(percent: Option<u32>) -> rune::Color {
    let c = ds::c();
    match percent {
        Some(percent) if percent >= 90 => c.danger,
        Some(percent) if percent >= 75 => c.warning,
        _ => c.text_soft,
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::state::conversation::{ConversationUiState, answer_key};
    use crate::state::{AppState, MobileScreen, Tab};

    const Q: &str = "q_demo_1";

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn step(rt: &Runtime<AppState>) -> usize {
        rt.state.conversation.question_step.get(Q).copied().unwrap_or(0)
    }

    /// A tall window so the transcript, both cards and the composer all fit unscrolled.
    fn open(conversation: ConversationUiState, size: (f32, f32)) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.drawer_open = false;
        state.conversation = conversation;
        let mut rt = Runtime::new(state, crate::views::view, size, Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn fresh_questions() -> ConversationUiState {
        let mut conversation = ConversationUiState::demo_prompts();
        conversation.question_step.clear();
        conversation.answers.remove(&answer_key(Q, "target"));
        conversation.answers.remove(&answer_key(Q, "scope"));
        if let Some(snapshot) = &mut conversation.snapshot {
            snapshot.permissions.clear();
        }
        conversation
    }

    #[test]
    fn multi_step_question_walks_next_back_and_send_stops_at_the_unanswered_one() {
        let mut rt = open(fresh_questions(), (1280.0, 1800.0));
        let next = format!("question-next-{Q}");
        let back = format!("question-back-{Q}");
        let send = format!("question-send-{Q}");
        let missing = format!("question-missing-{Q}");

        // Step 1 of 2: Next only, and the desktop step chips.
        assert_eq!(step(&rt), 0);
        assert!(live(&rt, &next) && !live(&rt, &back) && !live(&rt, &send));
        assert!(live(&rt, &format!("question-step-{Q}-0")));
        assert!(live(&rt, &format!("qopt-{Q}-target-Desktop")));

        rt.click(&next);
        settle(&mut rt);
        assert_eq!(step(&rt), 1);
        assert!(live(&rt, &back) && live(&rt, &send) && !live(&rt, &next));
        assert!(live(&rt, &format!("qopt-{Q}-scope-Transcript")));

        // Send with nothing chosen returns to the first unanswered question and says why.
        rt.click(&send);
        settle(&mut rt);
        assert_eq!(step(&rt), 0);
        assert!(live(&rt, &missing));
        assert!(rt.state.conversation.snapshot.as_ref().is_some_and(|s| !s.questions.is_empty()));

        // Answering clears the note; the header chip jumps straight to step 2.
        rt.click(&format!("qopt-{Q}-target-Desktop"));
        settle(&mut rt);
        assert!(!live(&rt, &missing));
        rt.click(&format!("question-step-{Q}-1"));
        settle(&mut rt);
        assert_eq!(step(&rt), 1);
        assert!(live(&rt, &missing), "step 2 is still unanswered after a failed send");
        rt.click(&back);
        settle(&mut rt);
        assert_eq!(step(&rt), 0);
        rt.click(&next);
        settle(&mut rt);

        // Choose two surfaces (multiple), then send: the card leaves and its state is cleared.
        rt.click(&format!("qopt-{Q}-scope-Transcript"));
        rt.click(&format!("qopt-{Q}-scope-Composer & cards"));
        settle(&mut rt);
        assert_eq!(
            rt.state.conversation.answers.get(&answer_key(Q, "scope")).map(Vec::len),
            Some(2)
        );
        rt.click(&send);
        settle(&mut rt);
        assert!(!live(&rt, &format!("question-card-{Q}")));
        assert!(!rt.state.conversation.question_step.contains_key(Q));
        assert!(!rt.state.conversation.question_attempted.contains(Q));
    }

    #[test]
    fn phone_counts_questions_instead_of_chips() {
        let rt = open(fresh_questions(), (390.0, 1800.0));
        assert!(live(&rt, &format!("question-count-{Q}")));
        assert!(!live(&rt, &format!("question-step-{Q}-0")));
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("{key} mounted"))
            .target
    }

    const P: &str = "perm_demo_1";

    #[test]
    fn desktop_permission_groups_its_answers_on_the_right() {
        let rt = open(ConversationUiState::demo_interactive(), (1280.0, 1800.0));
        let [card_x, _, card_w, _] = rect(&rt, &format!("perm-card-{P}"));
        let deny = rect(&rt, &format!("perm-reject-{P}"));
        let always = rect(&rt, &format!("perm-always-{P}"));
        let once = rect(&rt, &format!("perm-once-{P}"));
        assert!(
            deny[0] > card_x + card_w * 0.35,
            "Deny sits with the others: {deny:?}"
        );
        assert!(
            deny[0] < always[0] && always[0] < once[0],
            "Deny · Always allow · Allow once"
        );
        assert!((deny[1] - once[1]).abs() < 1.0, "one row");
        assert!(
            live(&rt, "conv-composer-card"),
            "desktop keeps the composer below the card"
        );
        assert!(
            !live(&rt, "perm-eyebrow"),
            "a single request has no eyebrow on desktop"
        );
    }

    #[test]
    fn phone_permission_stacks_full_width_and_replaces_the_composer() {
        let rt = open(ConversationUiState::demo_interactive(), (390.0, 844.0));
        let card = rect(&rt, &format!("perm-card-{P}"));
        let once = rect(&rt, &format!("perm-once-{P}"));
        let always = rect(&rt, &format!("perm-always-{P}"));
        let deny = rect(&rt, &format!("perm-reject-{P}"));
        for (name, b) in [("once", once), ("always", always), ("deny", deny)] {
            assert!(b[3] >= 44.0, "{name} is a 48px touch target: {b:?}");
            assert!(
                b[2] >= card[2] - 2.0 * 16.0 - 1.0,
                "{name} spans the card: {b:?} in {card:?}"
            );
            assert!(b[0] + b[2] <= 390.0, "{name} stays on screen");
        }
        assert!(
            once[1] < always[1] && always[1] < deny[1],
            "Allow once on top, Deny at the bottom"
        );
        assert!(live(&rt, "perm-eyebrow"), "the muted Permission eyebrow");
        assert!(
            !live(&rt, "conv-composer-card"),
            "the docked card takes the composer's place"
        );

        // The full working directory, not a shortened tail.
        let cwd = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("perm-cwd") && !e.exiting)
            .and_then(|e| e.text)
            .expect("cwd line");
        assert!(cwd.contains("~/Dev/patterm-desktop/.worktrees/"), "full path: {cwd}");
    }

    #[test]
    fn phone_composer_returns_once_the_prompt_is_answered() {
        let mut rt = open(ConversationUiState::demo_interactive(), (390.0, 844.0));
        rt.update(|s, _| {
            if let Some(snapshot) = &mut s.conversation.snapshot {
                snapshot.permissions.clear();
                snapshot.questions.clear();
                snapshot.forms.clear();
            }
        });
        settle(&mut rt);
        assert!(live(&rt, "conv-composer-card"));
    }

    fn active_session_mut(state: &mut AppState) -> &mut crate::state::types::SessionEntry {
        let id = state.selected_session_id.clone().expect("a selected session");
        state.sessions.iter_mut().find(|s| s.id == id).expect("the session")
    }

    #[test]
    fn multiline_shell_commands_stay_inside_task_rows() {
        let long = "x".repeat(400);
        let commands = [
            format!(
                "bash -c 'echo first\r\n{}echo last'",
                "echo another line\n".repeat(43)
            ),
            // One unbreakable token, and the rarer line and paragraph separators.
            format!("{long}/{long}"),
            format!("printf 'a\tb'\u{2028}sleep 1\u{0085}done\u{000b}{long}"),
        ];
        for (width, command) in [320.0, 390.0, 1280.0]
            .into_iter()
            .flat_map(|w| commands.iter().map(move |c| (w, c.clone())))
        {
            let mut conversation = ConversationUiState::demo_shell();
            for task in &mut conversation.snapshot.as_mut().unwrap().tasks {
                task.label = command.clone();
                task.detail = Some(format!("first\nsecond {long}"));
            }
            let mut rt = open(conversation, (width, 844.0));
            // Measure with the shipped fonts, not fallback metrics.
            for &font in rune_theme_opencode::FONTS {
                rt.add_font(font);
            }
            let (sans, mono) = rune_theme_opencode::FAMILIES;
            rt.set_font_families(sans, mono);
            settle(&mut rt);
            let check = |rt: &Runtime<AppState>, key: &str| {
                let value = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                    .and_then(|e| e.text)
                    .expect(key);
                assert_eq!(value.lines().count(), 1, "{key} at {width}");
                // One 16px or 20px line, inside the window.
                let [x, _, w, h] = rect(rt, key);
                assert!(h <= 20.5 && x + w <= width + 0.5, "{key} at {width}: {w}×{h}");
            };
            check(&rt, "conv-tasks-latest");
            rt.click("conv-tasks-hdr");
            settle(&mut rt);
            check(&rt, "task-label-task_demo_1");
            check(&rt, "task-detail-task_demo_1");
            rt.update(|s, _| s.open_task("task_demo_1"));
            settle(&mut rt);
            check(&rt, "task-drawer-title");
            assert_eq!(rt.state.conversation.tasks()[0].label, command);
        }
    }

    #[test]
    fn task_shelf_docks_flush_on_the_composer_and_opens_upwards() {
        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 1800.0));
        let shelf = rect(&rt, "conv-task-shelf");
        let card = rect(&rt, "conv-composer-card");
        assert!(
            (shelf[1] + shelf[3] - card[1]).abs() < 0.5,
            "no gap: {shelf:?} over {card:?}"
        );
        let inner = rect(&rt, "conv-task-shelf-box");
        assert!(
            (inner[0] - card[0] - 12.0).abs() < 0.5,
            "mx-3 inset: {inner:?} in {card:?}"
        );
        assert!(!live(&rt, "conv-tasks-list"));
        assert!(
            live(&rt, "conv-tasks-latest"),
            "the collapsed shelf previews live work"
        );
        let count = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("conv-tasks-count") && !e.exiting)
            .and_then(|e| e.text)
            .expect("count");
        assert_eq!(count, "2 running · 1 done");

        rt.click("conv-tasks-hdr");
        settle(&mut rt);
        assert!(rt.state.conversation.task_shelf_open);
        let list = rect(&rt, "conv-tasks-list");
        let trigger = rect(&rt, "conv-tasks-hdr");
        assert!(
            list[1] + list[3] <= trigger[1] + 0.5,
            "the list sits above the trigger"
        );
        assert!((trigger[3] - 32.0).abs() < 0.5, "h-8 trigger");
        let latest_open = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("conv-tasks-latest") && !e.exiting)
            .map(|e| e.opacity)
            .unwrap_or(0.0);
        assert!(
            latest_open <= 0.01,
            "the preview fades to transparent while open, got opacity {latest_open}"
        );

        // A row opens the task drawer; Escape-equivalent close drops it.
        rt.click("task-task_demo_3");
        settle(&mut rt);
        assert_eq!(rt.state.conversation.task_open.as_deref(), Some("task_demo_3"));
        assert!(live(&rt, "task-drawer-body"));
        rt.update(|s, _| s.close_task());
        settle(&mut rt);
        assert!(!live(&rt, "task-drawer-body"));

        rt.update(|s, _| s.stop_task("task_demo_1"));
        settle(&mut rt);
        assert!(!live(&rt, "task-stop-task_demo_1"), "a stopped task loses its Stop");
    }

    #[test]
    fn cards_follow_prod_order_without_goal_notify_or_usage_cards() {
        let mut conversation = ConversationUiState::demo_interactive();
        conversation.notifies = ConversationUiState::demo_notifies();
        let rt = open(conversation, (1280.0, 2600.0));
        for gone in [
            "conv-goal-card",
            "conv-usage-details",
            "notify-card-notify_demo_1",
        ] {
            assert!(!live(&rt, gone), "{gone} no longer sits above the composer");
        }
        let y = |key: &str| rect(&rt, key)[1];
        let perm = y(&format!("perm-stack-{P}"));
        let question = y(&format!("question-card-{Q}"));
        let form = y("form-card-form_demo_1");
        let queue = y("conv-queue");
        assert!(
            perm < question && question < form && form < queue,
            "permission → question → form → queue"
        );
        assert!(queue < y("conv-composer-card"));
    }

    #[test]
    fn queue_lists_only_held_and_unconfirmed_prompts() {
        let rt = open(ConversationUiState::demo_shell(), (1280.0, 1800.0));
        assert!(
            !live(&rt, "queue-row-queued_demo_1"),
            "a plain queued prompt stays out"
        );
        assert!(live(&rt, "queue-row-queued_demo_2") && live(&rt, "queue-row-queued_demo_3"));
        let label = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                .and_then(|e| e.text)
                .unwrap_or_default()
        };
        assert_eq!(label("queue-label-queued_demo_2"), "After compaction");
        assert_eq!(label("queue-label-queued_demo_3"), "Not confirmed");
        assert!(live(&rt, "queue-check-queued_demo_3") && live(&rt, "queue-remove-queued_demo_3"));
        assert!(live(&rt, "queue-remove-queued_demo_2"));
    }

    #[test]
    fn queued_timer_prompt_is_one_aligned_line_with_accessible_actions() {
        let original = "[Patterm timer timer_0123456789ab (Wait for Smartypants Round 1 review): condition met]\nSecond line\nThird line";
        let summary = super::queue_summary(original);
        assert_eq!(
            summary,
            "[Patterm timer timer_0123456789ab (Wait for Smartypants Round 1 review): condition met] Second line Third line"
        );
        assert!(!summary.contains(['\n', '\r']));
        for (width, mobile) in [(648.0, false), (390.0, true)] {
            let mut conversation = ConversationUiState::demo_shell();
            conversation
                .snapshot
                .as_mut()
                .unwrap()
                .queue
                .iter_mut()
                .find(|entry| entry.id == "queued_demo_3")
                .unwrap()
                .text = original.into();
            let fonts: &'static [&'static [u8]] = rune_theme_opencode::FONTS;
            let families = rune_theme_opencode::FAMILIES;
            let text = {
                let _scope = rune::text::with_fonts(fonts, families);
                rune::text::TextSystem::new(fonts, families)
            };
            let mut state = AppState::demo();
            state.tab = Tab::Conversation;
            state.mobile_screen = MobileScreen::Detail;
            state.drawer_open = false;
            state.conversation = conversation;
            let mut rt = Runtime::with_text(
                state,
                crate::views::view,
                (width, 1800.0),
                Env::new(true, 1.0),
                text,
            );
            settle(&mut rt);
            let element = |key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                    .unwrap_or_else(|| panic!("{key} mounted at {width}"))
            };
            let status = element("queue-label-queued_demo_3");
            let text = element("queue-text-queued_demo_3");
            let check = element("queue-check-queued_demo_3");
            let dismiss = element("queue-remove-queued_demo_3");
            assert_eq!(status.text.as_deref(), Some("Not confirmed"));
            assert_eq!(text.text.as_deref(), Some(summary.as_str()));
            assert_eq!(text.text.as_deref().unwrap().lines().count(), 1);
            assert!(text.target[3] <= 20.5, "one line tall at {width}: {:?}", text.target);
            assert!(
                text.text_cut,
                "ellipsis trims the long summary at {width}: target={:?} text_size={:?} truncate={}",
                text.target, text.text_size, text.truncate
            );
            assert!(text.target[0] + text.target[2] <= width + 0.5);
            let center = |r: [f32; 4]| r[1] + r[3] / 2.0;
            assert!(
                (center(status.target) - center(text.target)).abs() <= 0.6,
                "status and summary are aligned at {width}"
            );
            if mobile {
                assert!(
                    check.target[3] >= 44.0,
                    "Check delivery is a touch target: {:?}",
                    check.target
                );
                assert!(
                    dismiss.target[3] >= 44.0,
                    "Dismiss is a touch target: {:?}",
                    dismiss.target
                );
                assert!(check.target[0] >= 0.0 && check.target[0] + check.target[2] <= width + 0.5);
                assert!(
                    dismiss.target[0] >= 0.0
                        && dismiss.target[0] + dismiss.target[2] <= width + 0.5
                );
                assert!(
                    text.target[1] + text.target[3] <= check.target[1] + 0.5,
                    "actions sit below the single-line summary"
                );
            } else {
                assert!(check.target[3] <= 24.5, "compact desktop action: {:?}", check.target);
                assert!(
                    (center(status.target) - center(check.target)).abs() <= 0.6
                        && (center(status.target) - center(dismiss.target)).abs() <= 0.6,
                    "status, summary and actions share one line at {width}"
                );
                assert!(dismiss.target[0] + dismiss.target[2] <= width + 0.5);
            }
            // Display summarising never rewrites the prompt kept for delivery.
            assert_eq!(
                rt.state
                    .conversation
                    .queue()
                    .iter()
                    .find(|entry| entry.id == "queued_demo_3")
                    .unwrap()
                    .text,
                original
            );
            rt.click("queue-remove-queued_demo_3");
            settle(&mut rt);
            assert!(
                !rt.state.conversation.queue().iter().any(|entry| entry.id == "queued_demo_3"),
                "the action works at {width}"
            );
        }
    }

    #[test]
    fn snooze_dismiss_clears_the_reminder_without_waking() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.conversation = ConversationUiState::demo_shell();
        active_session_mut(&mut state).snooze = Some(patterm_protocol::snooze::AgentSnooze {
            snoozed_at: None,
            reminder: Some("Check the deploy".into()),
        });
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 1800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(live(&rt, "snooze-dismiss") && !live(&rt, "snooze-wake"));
        rt.click("snooze-dismiss");
        settle(&mut rt);
        assert!(rt.state.active_session().is_some_and(|s| s.snooze.is_none()));
        assert!(!live(&rt, "snooze-card"));
    }

    #[test]
    fn stopped_agent_shows_recovery_and_resumes() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.conversation = ConversationUiState::demo_shell();
        active_session_mut(&mut state).status = "exited".into();
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 1800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(live(&rt, "conv-recovery"));
        assert!(
            !live(&rt, "conv-queue") && !live(&rt, "conv-task-shelf"),
            "ended hides live work"
        );
        assert!(!live(&rt, "conv-send-btn") || rt.state.conversation_ended());
        rt.click("conv-recovery-resume");
        settle(&mut rt);
        assert!(!live(&rt, "conv-recovery"), "offline resume brings the agent back");
    }

    #[test]
    fn form_submit_requires_its_required_fields() {
        let mut conversation = ConversationUiState::demo_form();
        conversation.drafts.remove("form_demo_1:endpoint");
        let mut rt = open(conversation, (1280.0, 1800.0));
        assert!(live(&rt, "form-required-form_demo_1:endpoint"));
        rt.click("form-send-form_demo_1");
        settle(&mut rt);
        assert!(live(&rt, "form-error-form_demo_1"), "the missing field is named");
        assert!(live(&rt, "form-card-form_demo_1"));
        rt.update(|s, _| {
            s.conversation
                .drafts
                .insert("form_demo_1:endpoint".into(), rune::TextEdit::new("http://x"));
            let form = &mut s.conversation.snapshot.as_mut().unwrap().forms[0];
            let mut port = form.fields[0].clone();
            port.key = "port".into();
            port.kind = patterm_protocol::conversation::FormFieldType::Integer;
            port.options.clear();
            port.when.clear();
            port.required = false;
            form.fields.push(port);
            s.conversation
                .drafts
                .insert("form_demo_1:port".into(), rune::TextEdit::new("80a"));
        });
        rt.click("form-send-form_demo_1");
        settle(&mut rt);
        assert!(live(&rt, "form-error-form_demo_1"), "a number that isn't one stays");
        rt.update(|s, _| {
            s.conversation
                .drafts
                .insert("form_demo_1:port".into(), rune::TextEdit::new("80"));
        });
        rt.click("form-send-form_demo_1");
        settle(&mut rt);
        assert!(!live(&rt, "form-card-form_demo_1"));
    }

    #[test]
    fn several_permissions_peek_behind_the_first() {
        let mut conversation = ConversationUiState::demo_interactive();
        if let Some(snapshot) = &mut conversation.snapshot {
            let mut second = snapshot.permissions[0].clone();
            second.id = "perm_demo_2".into();
            let mut third = second.clone();
            third.id = "perm_demo_3".into();
            snapshot.permissions.push(second);
            snapshot.permissions.push(third);
        }
        let rt = open(conversation, (1280.0, 2600.0));
        assert!(live(&rt, "perm-peek-1") && live(&rt, "perm-peek-2"));
        assert!(live(&rt, "perm-eyebrow"));
        assert!(!live(&rt, "perm-card-perm_demo_2"), "one card at a time");
    }

    #[test]
    fn permission_ask_reads_as_a_question() {
        let mut permission =
            ConversationUiState::demo_interactive().snapshot.unwrap().permissions.remove(0);
        assert_eq!(
            super::permission_ask(&permission),
            "Run mbx test --manifest-path ui/Cargo.toml?"
        );
        permission.command = None;
        permission.detail = None;
        permission.action = "Edit".into();
        assert_eq!(super::permission_ask(&permission), "Allow Edit ui/Cargo.toml?");
        permission.action = "Subagent: Apply these changes?".into();
        assert_eq!(super::permission_ask(&permission), "Subagent: Apply these changes?");
    }

    #[test]
    fn task_drawer_fills_the_conversation_pane_and_back_closes_it() {
        for size in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = open(ConversationUiState::demo_shell(), size);
            rt.click("conv-tasks-hdr");
            settle(&mut rt);
            rt.click("task-task_demo_2");
            settle(&mut rt);
            assert_eq!(rt.state.conversation.task_open.as_deref(), Some("task_demo_2"));

            // In the pane, not a centred 560px modal: it covers the transcript and composer
            // below the context header.
            let drawer = rect(&rt, "task-drawer");
            let body = rect(&rt, "conv-body");
            for i in 0..4 {
                assert!(
                    (drawer[i] - body[i]).abs() < 0.5,
                    "{size:?}: {drawer:?} covers {body:?}"
                );
            }
            assert!(drawer[2] > 560.0 || size.0 < 560.0, "full width: {drawer:?}");
            assert!(
                rect(&rt, "conv-header")[1] < drawer[1],
                "the context header stays above"
            );
            let header = rect(&rt, "task-drawer-header");
            assert!((header[3] - 44.0).abs() < 1.5, "h-11 header: {header:?}");
            let output = rect(&rt, "task-drawer-body");
            assert!(output[3] > drawer[3] - 50.0, "the output fills the rest: {output:?}");
            assert!(live(&rt, "task-drawer-output") && live(&rt, "task-drawer-stop"));
            let title = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("task-drawer-title") && !e.exiting)
                .and_then(|e| e.text);
            assert_eq!(title.as_deref(), Some("mbx check --target wasm32"));

            // The drawer takes the pane's pointer: the shelf header under it does not toggle.
            let [x, y, w, h] = rect(&rt, "conv-tasks-hdr");
            rt.pointer_down(x + w / 2.0, y + h / 2.0);
            rt.pointer_up(x + w / 2.0, y + h / 2.0);
            settle(&mut rt);
            assert!(
                rt.state.conversation.task_shelf_open,
                "{size:?}: covered controls stay put"
            );

            rt.click("task-drawer-back");
            settle(&mut rt);
            assert!(rt.state.conversation.task_open.is_none());
            assert!(!live(&rt, "task-drawer"));

            // Closing leaves the shelf open and its rows pressable, labelled as before.
            assert!(rt.state.conversation.task_shelf_open);
            let row = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("task-task_demo_3") && !e.exiting)
                .expect("the shelf rows stay mounted");
            assert_eq!(row.role, "button", "{size:?}");
            assert!(!row.inert, "{size:?}: the composer is no longer inert");
            assert!(
                rt.elements()
                    .into_iter()
                    .any(|e| e.key.as_deref() == Some("conv-tasks-list") && !e.exiting && !e.inert),
                "{size:?}: the list is back in the tree"
            );
            rt.click("task-task_demo_3");
            settle(&mut rt);
            assert_eq!(
                rt.state.conversation.task_open.as_deref(),
                Some("task_demo_3"),
                "{size:?}"
            );
            rt.click("task-drawer-back");
            settle(&mut rt);
        }
    }

    #[test]
    fn task_drawer_waits_for_output_when_there_is_none() {
        let mut conversation = ConversationUiState::demo_shell();
        if let Some(snapshot) = &mut conversation.snapshot {
            snapshot.tasks[0].detail = None;
        }
        conversation.task_open = Some("task_demo_1".into());
        let rt = open(conversation, (1280.0, 800.0));
        assert!(live(&rt, "task-drawer-empty") && !live(&rt, "task-drawer-output"));
    }

    #[test]
    fn task_drawer_drills_workflow_agents_and_breadcrumbs_climb_back() {
        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 900.0));
        rt.update(|s, _| s.open_task("task_demo_1"));
        settle(&mut rt);
        rt.update(|s, _| {
            s.conversation.task_drawer.read = Some("wf".into());
            s.task_output_reply(
                "wf",
                Some(serde_json::json!({
                    "format": "workflow",
                    "version": "v1",
                    "workflow": {
                        "title": "Review swarm",
                        "status": "running",
                        "phases": [{ "index": 1, "title": "Review", "status": "running" }],
                        "agents": [
                            { "id": "a", "label": "Reviewer", "phaseIndex": 1, "state": "completed",
                              "taskId": "agent_a", "inspectable": true, "tokens": 12345 },
                            { "id": "b", "label": "Fixer", "state": "running" },
                        ],
                        "result": "All **green**",
                    },
                })),
                None,
            );
        });
        settle(&mut rt);
        for key in [
            "task-wf-title",
            "task-wf-phase-1",
            "task-wf-phase-unphased",
            "task-wf-output",
        ] {
            assert!(live(&rt, key), "{key}");
        }

        rt.click("task-wf-agent-a");
        settle(&mut rt);
        assert_eq!(rt.state.conversation.task_drawer.stack.len(), 1);
        assert!(
            rt.state.conversation.task_drawer.format.is_none(),
            "the leaf reads afresh"
        );
        assert!(live(&rt, "task-crumb-0") && !live(&rt, "task-drawer-stop"));
        let title = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("task-drawer-title") && !e.exiting)
            .and_then(|e| e.text);
        assert_eq!(title.as_deref(), Some("Reviewer"));
        // A reply for the root, still in flight when the reader drilled, never lands.
        rt.update(|s, _| {
            s.task_output_reply("wf", Some(serde_json::json!({"format": "missing"})), None)
        });
        assert!(rt.state.conversation.task_drawer.format.is_none());

        rt.click("task-crumb-0");
        settle(&mut rt);
        assert!(rt.state.conversation.task_drawer.stack.is_empty());
        assert_eq!(rt.state.conversation.task_open.as_deref(), Some("task_demo_1"));
        rt.click("task-drawer-back");
        settle(&mut rt);
        assert!(rt.state.conversation.task_open.is_none());
    }

    #[test]
    fn task_drawer_pages_a_transcript_and_shows_board_and_text_output() {
        let row = |id: &str| serde_json::json!({ "id": id, "role": "assistant", "kind": "text", "text": format!("Row {id}") });
        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 900.0));
        rt.update(|s, _| {
            s.open_task("task_demo_1");
            s.conversation.task_drawer.read = Some("t1".into());
            s.task_output_reply(
                "t1",
                Some(
                    serde_json::json!({ "format": "messages", "version": "v1", "cursor": "2",
                    "messages": [row("m3"), row("m4")] }),
                ),
                None,
            );
            s.conversation.task_drawer.read = Some("t2".into());
            s.task_output_reply(
                "t2",
                Some(
                    serde_json::json!({ "format": "messages", "version": "v2", "cursor": "3",
                    "messages": [row("m4"), row("m5")] }),
                ),
                None,
            );
            s.conversation.task_drawer.older = Some("o1".into());
            s.task_output_reply(
                "o1",
                Some(serde_json::json!({ "format": "messages", "version": "v0",
                    "messages": [row("m1"), row("m3")] })),
                None,
            );
        });
        settle(&mut rt);
        let drawer = &rt.state.conversation.task_drawer;
        let ids: Vec<_> = drawer.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["m1", "m3", "m4", "m5"],
            "refreshes keep shown rows, older pages prepend"
        );
        assert!(drawer.older_cursor.is_none() && !live(&rt, "task-out-earlier"));
        assert!(live(&rt, "task-drawer-transcript"));

        rt.update(|s, _| {
            s.conversation.task_drawer.read = Some("b1".into());
            s.task_output_reply(
                "b1",
                Some(serde_json::json!({ "format": "board", "version": "b", "board": {
                    "title": "Swarm", "members": [{ "name": "lead", "status": "working",
                        "taskId": "m_lead", "inspectable": true }],
                    "messages": [{ "seq": 1, "agent": "lead", "text": "Started" }] } })),
                None,
            );
        });
        settle(&mut rt);
        assert!(live(&rt, "task-board-member-lead") && live(&rt, "task-board-msg-1"));

        rt.update(|s, _| {
            s.conversation.task_drawer.read = Some("x1".into());
            s.task_output_reply(
                "x1",
                Some(serde_json::json!({ "format": "text", "version": "x",
                    "text": "\u{1b}[32mok\u{1b}[0m", "truncated": true })),
                None,
            );
            s.conversation.task_drawer.read = Some("x2".into());
            s.task_output_reply(
                "x2",
                Some(serde_json::json!({ "format": "unchanged", "version": "x" })),
                None,
            );
        });
        settle(&mut rt);
        assert_eq!(rt.state.conversation.task_drawer.text, "ok");
        assert!(live(&rt, "task-drawer-truncated") && live(&rt, "task-drawer-output"));
    }

    #[test]
    fn task_drawer_rereads_once_when_the_task_settles_during_a_read() {
        let text = |body: &str, version: &str| {
            Some(
                serde_json::json!({ "format": "text", "version": version, "text": body, "truncated": false }),
            )
        };
        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 900.0));
        rt.update(|s, _| {
            // Port 9 discards: nothing live answers, replies are fed by hand.
            s.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            s.conn = crate::state::types::ConnState::Live;
            s.open_task("task_demo_1");
        });
        let first = rt.state.conversation.task_drawer.read.clone().expect("opening reads");
        rt.update(|s, tx| {
            s.task_output_reply(&first, text("running", "v1"), None);
            s.task_drawer_poll(0.0, tx);
            s.task_drawer_poll(2.0, tx);
        });
        let poll = rt.state.conversation.task_drawer.read.clone().expect("a running task polls");
        // The task completes while that poll is still out; its reply holds pre-completion output.
        rt.update(|s, tx| {
            if let Some(snapshot) = &mut s.conversation.snapshot {
                snapshot.tasks[0].status = patterm_protocol::conversation::TaskStatus::Completed;
            }
            s.task_drawer_poll(2.1, tx);
            assert_eq!(
                s.conversation.task_drawer.read.as_deref(),
                Some(poll.as_str()),
                "no second read races the first"
            );
            s.task_output_reply(&poll, text("running", "v1"), None);
            s.task_drawer_poll(2.2, tx);
        });
        let settle = rt
            .state
            .conversation
            .task_drawer
            .read
            .clone()
            .expect("one final read on settle");
        rt.update(|s, tx| {
            s.task_output_reply(&settle, text("running\ndone", "v2"), None);
            s.task_drawer_poll(9.0, tx);
            assert!(
                s.conversation.task_drawer.read.is_none(),
                "a settled task stops polling"
            );
        });
        assert_eq!(rt.state.conversation.task_drawer.text, "running\ndone");
    }

    #[test]
    fn native_child_opens_read_only_over_parent_and_back_keeps_draft() {
        use patterm_protocol::conversation::{NativeAgent, Task, TaskStatus};

        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 900.0));
        rt.update(|s, _| {
            s.composer = rune::TextEdit::new("parent draft");
            s.tab = Tab::Bots;
            s.mobile_screen = MobileScreen::Home;
            s.drawer_open = true;
            if let Some(session) = s.sessions.iter_mut().find(|x| x.id == "sess_rune_spike") {
                session.native_agents.push(Task {
                    native_agent: Some(NativeAgent {
                        parent_native_id: None,
                        tool_ids: vec!["spawn_row_1".into()],
                        readable: true,
                    }),
                    id: "child_1".into(),
                    label: "Audit composer".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Running,
                    detail: None,
                    stoppable: true,
                    stops_all: false,
                });
            }
            s.open_native_agent("sess_rune_spike", "child_1");
        });
        settle(&mut rt);
        assert_eq!(rt.state.selected_native_agent(), Some("child_1"));
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_rune_spike"));
        assert_eq!(
            rt.state.tab,
            Tab::Conversation,
            "opening a child navigates to the conversation"
        );
        assert_eq!(
            rt.state.mobile_screen,
            MobileScreen::Detail,
            "and into its mobile detail"
        );
        assert!(!rt.state.drawer_open, "closing the phone library");
        assert_eq!(rt.state.composer.text, "parent draft");
        assert_eq!(
            rt.state.task_drawer_root().map(|t| t.label.as_str()),
            Some("Audit composer")
        );
        assert!(live(&rt, "task-drawer"));
        // The parent conversation keeps its own task shelf; only the child is open above it.
        assert_eq!(rt.state.conversation.tasks().len(), 3);
        let elements = rt.elements();
        let find = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                .unwrap_or_else(|| panic!("{key}"))
        };
        assert_eq!(find("task-drawer-kind").text.as_deref(), Some("Native agent"));
        assert_eq!(
            find("task-drawer-back").label.as_deref(),
            Some("Back to parent conversation")
        );
        assert!(elements.iter().any(|e| e.text.as_deref() == Some("Read-only") && !e.exiting));
        assert_eq!(find("task-drawer-stop").label.as_deref(), Some("Interrupt"));
        assert!(
            find("conv-composer-card").inert,
            "the parent composer cannot take input"
        );

        rt.click("task-drawer-stop");
        settle(&mut rt);
        assert_eq!(
            rt.state
                .sessions
                .iter()
                .find(|x| x.id == "sess_rune_spike")
                .unwrap()
                .native_agents[0]
                .status,
            TaskStatus::Stopped
        );
        assert_eq!(
            rt.state.conversation.snapshot.as_ref().unwrap().tasks[0].status,
            TaskStatus::Running,
            "the parent's shell tasks stay untouched"
        );

        rt.click("task-drawer-back");
        settle(&mut rt);
        assert_eq!(rt.state.selected_native_agent(), None);
        assert_eq!(rt.state.conversation.task_open, None);
        assert!(!live(&rt, "task-drawer"));
        assert_eq!(rt.state.composer.text, "parent draft");
    }

    #[test]
    fn native_child_from_fresh_snapshot_opens_before_workbench_catches_up() {
        use patterm_protocol::conversation::{NativeAgent, Task, TaskStatus};

        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 900.0));
        rt.update(|s, _| {
            if let Some(snapshot) = &mut s.conversation.snapshot {
                snapshot.tasks.push(Task {
                    native_agent: Some(NativeAgent {
                        parent_native_id: None,
                        tool_ids: vec!["spawn_row_fresh".into()],
                        readable: true,
                    }),
                    id: "fresh_child".into(),
                    label: "Fresh child".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Running,
                    detail: None,
                    stoppable: true,
                    stops_all: false,
                });
            }
            // Another session's conversation cannot claim this snapshot task.
            s.open_native_agent("sess_review", "fresh_child");
            assert_eq!(s.selected_native_agent(), None);
            s.open_native_agent("sess_rune_spike", "fresh_child");
        });
        settle(&mut rt);
        assert_eq!(rt.state.selected_native_agent(), Some("fresh_child"));
        assert_eq!(
            rt.state.task_drawer_root().map(|t| t.label.as_str()),
            Some("Fresh child")
        );
        assert!(
            !rt.state.native_agent_can_interrupt("fresh_child"),
            "interrupt waits for the owner's listing"
        );
        assert!(live(&rt, "task-drawer") && !live(&rt, "task-drawer-unreadable"));
    }

    #[test]
    fn native_child_rejects_non_agents_and_drops_a_stale_owner() {
        use patterm_protocol::conversation::{NativeAgent, Task, TaskStatus};

        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 900.0));
        rt.update(|s, _| {
            if let Some(session) = s.sessions.iter_mut().find(|x| x.id == "sess_rune_spike") {
                session.native_agents.push(Task {
                    native_agent: Some(NativeAgent {
                        parent_native_id: Some("child_a".into()),
                        tool_ids: vec!["spawn_row_2".into()],
                        readable: false,
                    }),
                    id: "child_2".into(),
                    label: "Offline check".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Running,
                    detail: None,
                    stoppable: true,
                    stops_all: true,
                });
            }
            s.open_native_agent("sess_rune_spike", "task_demo_1");
            s.open_native_agent("missing_session", "child_2");
        });
        assert_eq!(rt.state.selected_native_agent(), None);
        rt.update(|s, _| {
            s.composer = rune::TextEdit::new("keep me");
            s.open_native_agent("sess_rune_spike", "child_2");
        });
        settle(&mut rt);
        assert_eq!(rt.state.selected_native_agent(), Some("child_2"));
        assert!(!rt.state.task_output_supported(), "an unreadable child is never read");
        assert!(live(&rt, "task-drawer-unreadable"));
        assert!(!live(&rt, "task-drawer-stop"), "stops_all is not a scoped interrupt");
        assert!(rt.state.conversation.task_drawer.read.is_none());
        rt.update(|s, _| {
            for id in ["child_2:shared", "sibling:shared"] {
                s.messages.push(crate::state::ChatRow {
                    id: id.into(),
                    parent_id: Some("child_a:spawn_row_2".into()),
                    text: format!("captured {id}"),
                    ..Default::default()
                });
            }
        });
        settle(&mut rt);
        assert!(live(&rt, "task-drawer-transcript"));
        assert!(live(&rt, "task-out-row-child_2:shared"));
        assert!(!live(&rt, "task-out-row-sibling:shared"));
        assert!(rt.state.conversation.task_drawer.read.is_none());
        rt.update(|s, _| {
            if let Some(session) = s.sessions.iter_mut().find(|x| x.id == "sess_rune_spike") {
                session.process_id = "agent_replaced".into();
            }
            assert_eq!(s.selected_native_agent(), None);
            assert!(s.task_drawer_root().is_none());
        });
        rt.update(|s, tx| assert!(s.task_drawer_poll(0.0, tx)));
        assert_eq!(rt.state.conversation.task_open, None);
        assert_eq!(rt.state.conversation.native_agent, None);
        assert_eq!(rt.state.composer.text, "keep me");
    }

    #[test]
    fn native_child_reads_owner_output_and_pages_with_stale_reply_guard() {
        use patterm_protocol::conversation::{NativeAgent, Task, TaskStatus};

        let row = |id: &str| serde_json::json!({ "id": id, "role": "assistant", "kind": "text", "text": format!("Row {id}") });
        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 900.0));
        rt.update(|s, _| {
            if let Some(session) = s.sessions.iter_mut().find(|x| x.id == "sess_rune_spike") {
                session.process_id = "desk:process_7".into();
                session.native_agents.push(Task {
                    native_agent: Some(NativeAgent {
                        parent_native_id: None,
                        tool_ids: vec!["spawn_row_3".into()],
                        readable: true,
                    }),
                    id: "child_3".into(),
                    label: "Paged child".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Running,
                    detail: None,
                    stoppable: false,
                    stops_all: false,
                });
            }
            s.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            s.conn = crate::state::types::ConnState::Live;
            s.open_native_agent("sess_rune_spike", "child_3");
        });
        let first =
            rt.state.conversation.task_drawer.read.clone().expect("opening reads the child");
        rt.update(|s, _| {
            s.task_output_reply(
                &first,
                Some(
                    serde_json::json!({ "format": "messages", "version": "v1", "cursor": "older",
                    "messages": [row("m2")] }),
                ),
                None,
            );
        });
        assert_eq!(
            rt.state.conversation.task_drawer.older_cursor.as_deref(),
            Some("older")
        );
        rt.update(|s, _| s.task_drawer_load_older());
        let older = rt
            .state
            .conversation
            .task_drawer
            .older
            .clone()
            .expect("loads the previous page");
        rt.update(|s, _| {
            s.task_output_reply(
                &older,
                Some(serde_json::json!({ "format": "messages", "version": "v0", "messages": [row("m1")] })),
                None,
            );
        });
        let ids: Vec<_> =
            rt.state.conversation.task_drawer.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["m1", "m2"]);
        rt.update(|s, _| {
            if let Some(session) = s.sessions.iter_mut().find(|id| id.id == "sess_rune_spike") {
                session.process_id = "process_replaced".into();
            }
            s.task_output_reply(
                &first,
                Some(serde_json::json!({ "format": "text", "version": "v2", "text": "late", "truncated": false })),
                None,
            );
        });
        assert_eq!(rt.state.selected_native_agent(), None);
        assert!(rt.state.conversation.task_drawer.rows.is_empty());
        assert_eq!(rt.state.conversation.task_drawer.text, "");
    }

    #[test]
    fn task_shelf_without_task_output_keeps_detail_but_never_opens_or_reads() {
        let mut conversation = ConversationUiState::demo_shell();
        conversation.task_output = Some(false);
        let mut rt = open(conversation, (1280.0, 1800.0));
        rt.click("conv-tasks-hdr");
        settle(&mut rt);
        assert!(
            live(&rt, "task-detail-task_demo_1"),
            "the inline detail stays visible"
        );
        rt.click("task-label-task_demo_2");
        settle(&mut rt);
        assert!(
            rt.state.conversation.task_open.is_none(),
            "rows are not buttons (Vue `canOpen`)"
        );
        // Opened anyway, it shows the task's own detail and starts no read or poll.
        rt.update(|s, _| {
            s.conn = crate::state::types::ConnState::Live;
            s.open_task("task_demo_1");
        });
        settle(&mut rt);
        assert!(rt.state.conversation.task_drawer.read.is_none());
        assert!(live(&rt, "task-drawer-output"));
    }

    #[test]
    fn task_shelf_rows_share_a_28px_pitch() {
        let mut rt = open(ConversationUiState::demo_shell(), (1280.0, 1800.0));
        rt.click("conv-tasks-hdr");
        settle(&mut rt);
        assert!(live(&rt, "task-stop-task_demo_1"), "a running row carries Stop");
        // A pressable nested in another loses its button in the web accessibility mirror, so
        // the running row's open button and its Stop sit side by side, as in Vue's `<li>`.
        let elements = rt.elements();
        let find = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                .expect(key)
        };
        let (open, stop) = (find("task-task_demo_1"), find("task-stop-task_demo_1"));
        assert_eq!(open.role, "button");
        assert_eq!(open.label.as_deref(), Some("Open Review composer parity"));
        assert_eq!(stop.label.as_deref(), Some("Stop Review composer parity"));
        assert!(
            !stop.path.starts_with(&format!("{}/", open.path)),
            "{} inside {}",
            stop.path,
            open.path
        );
        for id in ["task_demo_1", "task_demo_2", "task_demo_3"] {
            let row = rect(&rt, &format!("task-{id}"));
            assert!((row[3] - super::TASK_ROW_H).abs() < 0.5, "{id}: {row:?}");
        }

        // A real tap on Stop stops the task without opening it.
        let [x, y, w, h] = rect(&rt, "task-stop-task_demo_1");
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        assert!(
            rt.state.conversation.task_open.is_none(),
            "Stop does not open its task"
        );
        assert_eq!(
            rt.state.conversation.tasks()[0].status,
            patterm_protocol::conversation::TaskStatus::Stopped
        );
        // Without a Stop, a tap on the chevron glyph opens the task.
        let [x, y, w, h] = rect(&rt, "task-chev-task_demo_3");
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        assert_eq!(rt.state.conversation.task_open.as_deref(), Some("task_demo_3"));
    }

    #[test]
    fn permission_command_block_keeps_min_h_12() {
        let rt = open(ConversationUiState::demo_interactive(), (1280.0, 1800.0));
        let block = rect(&rt, "perm-command");
        assert!(block[3] >= super::PERM_COMMAND_MIN_H - 0.5, "{block:?}");
    }

    #[test]
    fn phone_question_buttons_are_h_12_and_fill_the_row() {
        let mut rt = open(fresh_questions(), (390.0, 1800.0));
        // Fonts are process-wide, so measure with the shipped ones whatever ran first.
        for &font in rune_theme_opencode::FONTS {
            rt.add_font(font);
        }
        let (sans, mono) = rune_theme_opencode::FAMILIES;
        rt.set_font_families(sans, mono);
        settle(&mut rt);
        let next = rect(&rt, &format!("question-next-{Q}"));
        assert!((next[3] - super::PHONE_BUTTON_H).abs() < 0.5, "{next:?}");
        assert!(next[2] > 200.0, "flex-1 on a phone: {next:?}");
        rt.click(&format!("question-next-{Q}"));
        settle(&mut rt);
        let back = rect(&rt, &format!("question-back-{Q}"));
        let send = rect(&rt, &format!("question-send-{Q}"));
        assert!((back[3] - super::PHONE_BUTTON_H).abs() < 0.5);
        assert!((send[3] - super::PHONE_BUTTON_H).abs() < 0.5);
        assert!(
            (back[2] - send[2]).abs() < 0.5,
            "Back and Send split the row: {back:?} {send:?}"
        );
        assert!(
            (back[2] + 8.0 + send[2] - next[2]).abs() < 0.5,
            "and fill the row Next filled: {back:?} {send:?} {next:?}"
        );
    }
}
