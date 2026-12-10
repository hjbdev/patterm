//! Interactive agent prompt cards: approvals, questions, forms, close requests, snooze,
//! the queued-prompt shelf, background tasks, and usage detail.
//!
//! Each card reads the conversation snapshot the harness projected and writes back through
//! the same socket tools the Vue app uses (`patterm:agent:permission`, `:question`, `:form`,
//! `:close-answer`, `:queue`, `:task-stop`). Offline, the actions update local state only.

use patterm_protocol::agents::{FormChoice, PermissionChoice, QueueAction};
use patterm_protocol::conversation::{
    FormFieldType, FormRequest, Permission, Question, QuestionRequest, QueueDelivery,
    QueuedMessage, TaskStatus,
};
use patterm_protocol::notifications::CloseRequestDecision;
use rune::{El, GrowthSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Kit, TextInput};
use rune_theme_opencode::icons as glyphs;

use crate::components::forms;
use crate::ds::{r, ty};
use crate::motion;
use crate::state::conversation::{NotifyRequest, answer_key, field_key};
use crate::state::AppState;
use crate::theme::{self, icons};

/// Every interactive card, in reading order above the composer.
pub fn cards(s: &AppState, k: &Kit, mobile: bool) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(card) = goal_card(s) {
        out.push(card);
    }
    if let Some(card) = snooze_card(s, k) {
        out.push(card);
    }
    if let Some(card) = close_card(s, k) {
        out.push(card);
    }
    let perms = s.conversation.permissions();
    if let Some(first_perm) = perms.first() {
        out.push(permission_card(s, k, first_perm, perms.len(), mobile));
    }
    for request in s.conversation.visible_notifies() {
        out.push(notify_card(request, k));
    }
    for request in s.conversation.questions() {
        out.push(question_card(s, k, request, mobile));
    }
    for form in s.conversation.forms() {
        out.push(form_card(s, k, form, mobile));
    }
    if let Some(shelf) = queue_shelf(s) {
        out.push(shelf);
    }
    if let Some(shelf) = task_shelf(s) {
        out.push(shelf);
    }
    if s.conversation.usage_open {
        if let Some(details) = usage_details(s, mobile) {
            out.push(details);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Shared card chrome (Vue `rounded-xl border-border bg-background p-4 shadow-sm`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Primary,
    Neutral,
    Ghost,
}

fn shell(key: impl Into<String>) -> El {
    let c = theme::c();
    col()
        .key(key.into())
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .padding(16.0)
        .radius(r::XL)
        .fill(c.surface)
        .border(1.0, c.border)
        .shadow(0.0, 2.0, rune::Color::BLACK.alpha(0.28))
}

fn header(glyph: &'static rune::Icon, tint: rune::Color, title: &str, tag: Option<String>) -> El {
    let c = theme::c();
    row()
        .w_full()
        .min_w(0.0)
        .gap(7.0)
        .center_y()
        .child(icon(glyph, 14.0).color(tint))
        .child(
            text(title.to_owned())
                .font(ty::ui_control())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(tag.map(|tag| {
            row()
                .h(20.0)
                .max_w(190.0)
                .px(7.0)
                .radius(r::FULL)
                .center()
                .fill(c.chip_bg)
                .child(
                    text(tag)
                        .font(ty::host_badge())
                        .color(c.text_muted)
                        .truncate(),
                )
        }))
}

fn card_button(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: Tone,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    let btn = match tone {
        Tone::Primary => forms::xs_primary_button(label, disabled, on_press, k),
        Tone::Neutral => forms::xs_secondary_button(label, disabled, on_press, k),
        Tone::Ghost => {
            let _ = disabled;
            forms::xs_ghost_button(label, on_press, k)
        }
    };
    btn.key(key.into())
}

fn note(kind: &str, body: &str, danger: bool) -> El {
    let c = theme::c();
    text(body.to_owned())
        .key(format!("note-{kind}"))
        .w_full()
        .min_w(0.0)
        .font(ty::caption())
        .color(if danger { c.danger } else { c.text_muted })
        .wrap()
        .selectable(true)
}

/// Vue `IntegratedConversation.vue:65`: `pre rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5`.
fn mono_block(key: impl Into<String>, body: impl Into<String>, danger: bool) -> El {
    let c = theme::c();
    text(body.into())
        .key(key.into())
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.40))
        .font(ty::mono_xs())
        .color(if danger { c.danger } else { c.text_soft })
        .wrap()
        .selectable(true)
}

// ---------------------------------------------------------------------------
// Approval (Vue `IntegratedConversation.vue:38-87` & Penpot Page 03)
// ---------------------------------------------------------------------------

fn permission_card(
    s: &AppState,
    k: &Kit,
    permission: &Permission,
    total_count: usize,
    mobile: bool,
) -> El {
    let c = theme::c();
    let request_id = permission.id.clone();

    let mut body: Vec<El> = Vec::new();
    // Vue `IntegratedConversation.vue:47-49`: a phone heads the card with a muted `Permission`
    // eyebrow and asks the question (`permissionAsk`) in 15px; a desktop shows muted
    // "1 of N requests" (when several) above the 14/500 action.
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
                .mb(-8.0)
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
            ty::ui_control()
        })
        .color(c.primary)
        .wrap()
        .selectable(true),
    );
    if let Some(command) = &permission.command {
        body.push(mono_block("perm-command", command.clone(), false));
    }
    if let Some(patch) = &permission.patch {
        body.push(mono_block("perm-patch", cap_lines(patch, 14), false));
    }
    if let Some(plan) = &permission.plan {
        body.push(mono_block("perm-plan", plan.clone(), false));
    }
    if permission.command.is_none() && permission.patch.is_none() && !permission.resources.is_empty()
    {
        let listed: Vec<String> = permission
            .resources
            .iter()
            .take(3)
            .map(|resource| shorten_path(resource))
            .collect();
        body.push(mono_block("perm-resources", listed.join("\n"), false));
    }
    if let Some(detail) = &permission.detail {
        body.push(note("perm-detail", detail, false));
    }
    if let Some(cwd) = &permission.cwd {
        // Vue `:67`: the full path in muted mono, wrapped (`break-all`).
        let line = text(format!("in {cwd}"))
            .key("perm-cwd")
            .w_full()
            .min_w(0.0)
            .font(ty::mono_xs())
            .color(c.text_muted)
            .mt(-6.0);
        body.push(line.wrap());
    }

    if permission.feedback == Some(true) {
        let draft = s.conversation.reject_note.clone();
        body.push(
            TextInput::new(&draft)
                .placeholder("Optional note for the agent if you deny")
                .label("Rejection note")
                .width(None)
                .height(32.0)
                .text_style(ty::compact())
                .on_edit(|st: &mut AppState| &mut st.conversation.reject_note)
                .build(k),
        );
    }

    let once_allowed = permission.once != Some(false);
    let always_allowed = permission.always != Some(false);
    let once_label = permission
        .once_label
        .clone()
        .unwrap_or_else(|| "Allow once".into());
    let always_label = permission
        .always_label
        .clone()
        .unwrap_or_else(|| "Always allow".into());
    let reject_label = permission
        .reject_label
        .clone()
        .unwrap_or_else(|| "Deny".into());

    // Vue `IntegratedConversation.vue:83-87`: `justify-end gap-2`, so a desktop groups ghost
    // `Deny` · secondary `Always allow` · primary `Allow once` on the right (`h-7`). A phone
    // (`max-sm:flex-col-reverse items-stretch`) stacks them full width, `h-12 rounded-xl
    // text-[15px]`, Allow once on top and Deny at the bottom.
    let reply = |choice: PermissionChoice| {
        let id = request_id.clone();
        move |st: &mut AppState| st.reply_permission(&id, choice)
    };
    let mut buttons = if mobile {
        col().key("perm-actions").w_full().min_w(0.0).mt(2.0).gap(8.0)
    } else {
        row().key("perm-actions").w_full().min_w(0.0).gap(8.0).center_y()
    };
    if mobile {
        if once_allowed {
            buttons = buttons.child(phone_button(
                format!("perm-once-{}", permission.id),
                once_label,
                Tone::Primary,
                reply(PermissionChoice::Once),
            ));
        }
        if always_allowed {
            buttons = buttons.child(phone_button(
                format!("perm-always-{}", permission.id),
                always_label,
                Tone::Neutral,
                reply(PermissionChoice::Always),
            ));
        }
        buttons = buttons.child(phone_button(
            format!("perm-reject-{}", permission.id),
            reject_label,
            Tone::Ghost,
            reply(PermissionChoice::Reject),
        ));
    } else {
        buttons = buttons.child(spacer()).child(card_button(
            format!("perm-reject-{}", permission.id),
            reject_label,
            Tone::Ghost,
            false,
            reply(PermissionChoice::Reject),
            k,
        ));
        if always_allowed {
            buttons = buttons.child(card_button(
                format!("perm-always-{}", permission.id),
                always_label,
                Tone::Neutral,
                false,
                reply(PermissionChoice::Always),
                k,
            ));
        }
        if once_allowed {
            buttons = buttons.child(card_button(
                format!("perm-once-{}", permission.id),
                once_label,
                Tone::Primary,
                false,
                reply(PermissionChoice::Once),
                k,
            ));
        }
    }
    body.push(buttons);

    let mut card = shell(format!("perm-card-{}", permission.id)).children(body);
    if mobile {
        // `max-sm:rounded-[18px]`.
        card = card.radius(r::BOT_BUBBLE);
    }
    if total_count > 1 {
        // Vue `IntegratedConversation.vue:38-39`: stacked depth card peeking 4px below (`inset-x-1.5`).
        col()
            .key(format!("perm-stack-{}", permission.id))
            .w_full()
            .min_w(0.0)
            .child(card)
            .child(
                row()
                    .w_full()
                    .px(6.0)
                    .child(
                        el().w_full()
                            .h(4.0)
                            .corners([0.0, 0.0, r::XL, r::XL])
                            .fill(c.surface)
                            .border_sides([0.0, 1.0, 1.0, 1.0], c.border),
                    ),
            )
    } else {
        card
    }
}

/// A phone permission answer (`max-sm:h-12 max-sm:rounded-xl max-sm:text-[15px]`), full width.
fn phone_button(
    key: String,
    label: String,
    tone: Tone,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    let (fill, hover, fg) = match tone {
        Tone::Primary => (c.primary, None, c.primary_fg),
        Tone::Neutral => (c.muted, None, c.primary),
        // Ghost: transparent at rest, so the translucent hover never mixes with a fill.
        Tone::Ghost => (rune::Color::TRANSPARENT, Some(c.row_hover), c.primary),
    };
    let mut button = row()
        .key(key)
        .role("button")
        .focusable(true)
        .label(label.clone())
        .w_full()
        .h(48.0)
        .px(12.0)
        .radius(r::XL)
        .center()
        .fill(fill)
        .press_scale(0.98)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(15.0, 500.0).lh(20.0))
                .color(fg)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    button = match hover {
        Some(hover) => button.hover_fill(hover),
        None => button.hover_brightness(0.92),
    };
    button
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
    if subagent { format!("Subagent: {ask}") } else { ask }
}

// ---------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------

/// `IntegratedQuestionCard.vue` (Penpot Page 05). Several questions show one at a time:
/// desktop steps with header chips (`✓` when answered), a phone counts `Question 1 of N`;
/// Back / Next / Send answers move through them, and Send stops at the first unanswered one.
fn question_card(s: &AppState, k: &Kit, request: &QuestionRequest, mobile: bool) -> El {
    let c = theme::c();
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
                        .fill(if current { c.muted.alpha(0.60) } else { rune::Color::TRANSPARENT })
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
    let unanswered = request
        .questions
        .get(step)
        .is_some_and(|q| !s.conversation.ready(request, q));
    let grow = |el: El| if mobile { el.grow(1.0) } else { el };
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
    if !mobile || step > 0 {
        footer = footer.child(spacer());
    }
    if step > 0 {
        let id = request.id.clone();
        let back = move |st: &mut AppState| st.question_go(&id, step - 1);
        footer = footer.child(grow(
            if mobile {
                forms::secondary_button("Back", false, back, k)
            } else {
                forms::xs_ghost_button("Back", back, k)
            }
            .key(format!("question-back-{}", request.id)),
        ));
    }
    if !last {
        let id = request.id.clone();
        let next = move |st: &mut AppState| st.question_go(&id, step + 1);
        footer = footer.child(grow(
            if mobile {
                forms::primary_button("Next", false, next, k)
            } else {
                forms::xs_primary_button("Next", false, next, k)
            }
            .key(format!("question-next-{}", request.id)),
        ));
    } else {
        let copy = request.clone();
        let label = if total > 1 { "Send answers" } else { "Send answer" };
        let send = move |st: &mut AppState| st.question_send(&copy);
        footer = footer.child(grow(
            if mobile {
                forms::primary_button(label, false, send, k)
            } else {
                forms::xs_primary_button(label, false, send, k)
            }
            .key(format!("question-send-{}", request.id)),
        ));
    }
    body.push(footer);

    shell(format!("question-card-{}", request.id))
        .gap(0.0)
        .radius(if mobile { r::BOT_BUBBLE } else { r::XL })
        .children(body)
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
    let c = theme::c();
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
                    st.conversation
                        .choose_question_option(&toggle_key, &label, multiple);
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
                    .children(option.description.clone().map(|d| {
                        text(d).font(ty::caption()).color(c.text_muted).wrap()
                    })),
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
            .text_style(if no_options { ty::ui_row() } else { ty::caption() })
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
    let c = theme::c();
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
        .fill(if chosen { c.muted.alpha(0.40) } else { rune::Color::TRANSPARENT })
        .hover_fill(c.muted.alpha(0.40))
        .on_press(on_press)
        .child(choice_mark(multiple, chosen))
}

/// `Checkbox.vue` (`#FAFAFA` square + `#18181B` check) or `RADIO_CLASS` (filled ring with a
/// dark centre), unchecked `white/25` hairline.
fn choice_mark(multiple: bool, chosen: bool) -> El {
    let c = theme::c();
    let mark = col()
        .w(16.0)
        .h(16.0)
        .mt(2.0)
        .radius(if multiple { r::BASE } else { r::FULL })
        .center()
        .a11y_hidden();
    match (multiple, chosen) {
        (true, true) => mark
            .fill(c.primary)
            .child(icon(&icons::CHECK, 12.0).color(c.primary_fg)),
        (false, true) => mark
            .fill(c.primary)
            .child(el().w(6.0).h(6.0).radius(r::FULL).fill(c.primary_fg)),
        _ => mark.border(1.0, c.checkbox_border),
    }
}

// ---------------------------------------------------------------------------
// NotifyUser (`NotifyUserCard.vue`, Penpot Page 05)
// ---------------------------------------------------------------------------

/// An agent's `notify_user` request, laid out like a figure: the title row (with an
/// `Urgent` pill and time), then a `rounded-lg border bg-card p-4` box with the message and,
/// when a child's request went to its parent, `GitFork` "Sent to the parent agent".
pub fn notify_card(request: &NotifyRequest, k: &Kit) -> El {
    let c = theme::c();
    let md_style = theme::patterm_markdown_style(k);
    let id = request.id.clone();
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .mb(6.0)
        .gap(8.0)
        .center_y()
        .child(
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
                .child(
                    text("Urgent")
                        .font(ty::caption())
                        .color(c.warning)
                        .single_line(),
                ),
        );
    }
    if let Some(time) = request.time_label() {
        header = header.child(
            text(time)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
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
            if request.urgent { c.warning.alpha(0.40) } else { c.border },
        );
    if !request.message.is_empty() {
        panel = panel.child(
            rune_kit::Markdown::new(&request.message)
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
// Forms
// ---------------------------------------------------------------------------

fn form_card(s: &AppState, k: &Kit, form: &FormRequest, mobile: bool) -> El {
    let c = theme::c();
    let mut body: Vec<El> = Vec::new();
    body.push(header(
        &glyphs::SQUARE_ARROW_TOP_RIGHT,
        c.accent_blue,
        &form.title,
        form.detail.clone(),
    ));

    for field in &form.fields {
        if !s.conversation.field_visible(form, field) {
            continue;
        }
        let key = field_key(&form.id, &field.key);
        if let Some(title) = &field.title {
            body.push(
                text(title.clone())
                    .w_full()
                    .min_w(0.0)
                    .font(TextStyle::new(12.0, 500.0).lh(16.0))
                    .color(c.primary)
                    .wrap(),
            );
        }
        if let Some(description) = &field.description {
            body.push(note(&format!("field-{key}"), description, false));
        }
        match field.kind {
            FormFieldType::Boolean => {
                let chosen = s.conversation.chosen(&key, "true");
                let toggle_key = key.clone();
                body.push(
                    forms::switch(
                        chosen,
                        if chosen { "Enabled" } else { "Disabled" },
                        None,
                        move |st: &mut AppState| {
                            st.conversation.toggle_choice(&toggle_key, "true", false);
                        },
                        k,
                    )
                    .key(format!("fopt-{key}")),
                );
            }
            FormFieldType::Multiselect => {
                for option in &field.options {
                    let chosen = s.conversation.chosen(&key, &option.value);
                    let value = option.value.clone();
                    let toggle_key = key.clone();
                    body.push(
                        forms::checkbox(
                            chosen,
                            option.label.clone(),
                            None,
                            move |st: &mut AppState| {
                                st.conversation.toggle_choice(&toggle_key, &value, true);
                            },
                            k,
                        )
                        .key(format!("fopt-{key}-{}", option.value)),
                    );
                }
            }
            _ => {
                let draft = s.conversation.drafts.get(&key).cloned().unwrap_or_default();
                let edit_key = key.clone();
                body.push(
                    TextInput::new(&draft)
                        .placeholder(field.placeholder.clone().unwrap_or_default())
                        .label(field.title.clone().unwrap_or_else(|| field.key.clone()))
                        .width(None)
                        .height(30.0)
                        .text_style(TextStyle::new(12.5, 400.0).lh(17.0))
                        .on_edit(move |st: &mut AppState| {
                            st.conversation.drafts.entry(edit_key.clone()).or_default()
                        })
                        .build(k),
                );
            }
        }
    }

    let _ = mobile;
    let declinable = form.declinable != Some(false);
    let decline = form.clone();
    let accept = form.clone();
    body.push(
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(spacer())
            .children(declinable.then(|| {
                card_button(
                    format!("form-decline-{}", form.id),
                    "Decline",
                    Tone::Neutral,
                    false,
                    move |st: &mut AppState| {
                        st.reply_form(&decline, FormChoice::Decline);
                    },
                    k,
                )
            }))
            .child(card_button(
                format!("form-send-{}", form.id),
                "Send",
                Tone::Primary,
                false,
                move |st: &mut AppState| {
                    st.reply_form(&accept, FormChoice::Accept);
                },
                k,
            )),
    );

    shell(format!("form-card-{}", form.id)).children(body)
}

// ---------------------------------------------------------------------------
// Close request & snooze
// ---------------------------------------------------------------------------

fn close_card(s: &AppState, k: &Kit) -> Option<El> {
    let c = theme::c();
    let request = s.active_session()?.close_request.clone()?;
    let draft = s.conversation.close_feedback.clone();
    Some(
        shell("close-request-card")
            .child(header(&icons::CHECK, c.success, "Ready to close", None))
            .child(note("close-summary", &request.summary, false))
            .child(
                TextInput::new(&draft)
                    .placeholder("Tell the agent why it should stay open (optional)")
                    .label("Reason to keep the agent open")
                    .width(None)
                    .height(30.0)
                    .text_style(TextStyle::new(12.5, 400.0).lh(17.0))
                    .on_edit(|st: &mut AppState| &mut st.conversation.close_feedback)
                    .on_submit(|st: &mut AppState, _| {
                        st.answer_close_request(CloseRequestDecision::KeepOpen)
                    })
                    .build(k),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(spacer())
                    .child(card_button(
                        "close-keep-open",
                        "Keep open",
                        Tone::Neutral,
                        false,
                        |st: &mut AppState| {
                            st.answer_close_request(CloseRequestDecision::KeepOpen)
                        },
                        k,
                    ))
                    .child(card_button(
                        "close-accept",
                        "Close",
                        Tone::Primary,
                        false,
                        |st: &mut AppState| {
                            st.answer_close_request(CloseRequestDecision::Close)
                        },
                        k,
                    )),
            ),
    )
}

/// The agent's open native goal: an objective it keeps working toward across turns.
fn goal_card(s: &AppState) -> Option<El> {
    let c = theme::c();
    let goal = s.conversation.goal()?;
    let (status, tint) = match goal.status {
        patterm_protocol::conversation::GoalStatus::Active => ("active", c.accent_blue),
        patterm_protocol::conversation::GoalStatus::Paused => ("paused", c.warning),
        patterm_protocol::conversation::GoalStatus::Blocked => ("blocked", c.warning),
        patterm_protocol::conversation::GoalStatus::Limited => ("limited", c.warning),
        patterm_protocol::conversation::GoalStatus::Complete => ("complete", c.success),
        patterm_protocol::conversation::GoalStatus::Failed => ("failed", c.danger),
    };
    let mut row = row()
        .key("conv-goal-card")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(9.0)
        .radius(12.0)
        .items_start()
        .fill(c.popover)
        .border(1.0, c.border_subtle)
        .child(
            col()
                .pt(1.0)
                .child(icon(&glyphs::OUTLINE_STEER, 14.0).color(tint)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text("Goal")
                                .font(TextStyle::new(11.0, 540.0).lh(14.0))
                                .color(c.text_faint)
                                .single_line(),
                        )
                        .child(
                            text(status.to_owned())
                                .font(TextStyle::new(11.0, 500.0).lh(14.0))
                                .color(tint)
                                .single_line(),
                        )
                        .child(spacer())
                        .children(goal.rounds.zip(goal.max_rounds).map(|(rounds, max)| {
                            text(format!("{rounds}/{max}"))
                                .font(TextStyle::new(11.0, 440.0).lh(14.0))
                                .color(c.text_faint)
                                .single_line()
                        })),
                )
                .child(
                    text(goal.objective.clone())
                        .font(TextStyle::new(12.5, 460.0).lh(17.0))
                        .color(c.primary)
                        .wrap(),
                ),
        );
    if let Some(reason) = &goal.reason {
        row = row.child(
            text(reason.clone())
                .font(TextStyle::new(11.5, 400.0).lh(15.0))
                .color(c.text_muted)
                .max_w(200.0)
                .truncate(),
        );
    }
    Some(row)
}

fn snooze_card(s: &AppState, k: &Kit) -> Option<El> {
    let c = theme::c();
    let snooze = s.active_session()?.snooze.clone()?;
    let snoozed = snooze.snoozed_at.is_some();
    let mut body = Vec::new();
    body.push(
        row()
            .w_full()
            .min_w(0.0)
            .gap(9.0)
            .items_start()
            .child(
                col().pt(1.0).child(
                    icon(&glyphs::OUTLINE_ROTATE_CLOCKWISE, 14.0).color(c.text_muted),
                ),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(if snoozed {
                            "Snoozed until its next message"
                        } else {
                            "Reminder from when you snoozed it"
                        })
                        .font(TextStyle::new(11.5, 460.0).lh(15.0))
                        .color(c.text_muted)
                        .single_line(),
                    )
                    .children(snooze.reminder.as_ref().map(|reminder| {
                        text(reminder.clone())
                            .font(TextStyle::new(13.0, 400.0).lh(18.0))
                            .color(c.primary)
                            .wrap()
                            .selectable(true)
                    })),
            )
            .child(card_button(
                "snooze-wake",
                if snoozed { "Wake" } else { "Dismiss" },
                Tone::Neutral,
                false,
                |st: &mut AppState| st.wake_agent(),
                k,
            )),
    );
    Some(shell("snooze-card").children(body))
}

// ---------------------------------------------------------------------------
// Queued prompts
// ---------------------------------------------------------------------------

fn queue_shelf(s: &AppState) -> Option<El> {
    let c = theme::c();
    let queue = s.conversation.queue();
    if queue.is_empty() {
        return None;
    }
    let mut body: Vec<El> = Vec::new();
    body.push(header(
        &glyphs::LAYOUT_BOTTOM,
        c.text_muted,
        "Queued prompts",
        Some(format!("{}", queue.len())),
    ));
    for entry in queue {
        body.push(queue_row(entry, c));
    }
    Some(shell("conv-queue-shelf").children(body))
}

fn queue_row(entry: &QueuedMessage, c: &theme::Colors) -> El {
    let id = entry.id.clone();
    let steer_id = entry.id.clone();
    let (delivery, tint) = match entry.delivery {
        QueueDelivery::Queue => ("Queued", c.text_muted),
        QueueDelivery::Steer => ("Steering", c.accent_blue),
        QueueDelivery::Held => ("Held", c.warning),
        QueueDelivery::Unconfirmed => ("Unconfirmed", c.warning),
        QueueDelivery::Undelivered => ("Undelivered", c.danger),
    };
    row()
        .key(format!("queue-row-{}", entry.id))
        .w_full()
        .min_w(0.0)
        .px(7.0)
        .py(6.0)
        .gap(9.0)
        .center_y()
        .radius(8.0)
        .fill(c.tool_block_bg)
        .child(
            text(delivery.to_owned())
                .font(TextStyle::new(11.0, 520.0).lh(14.0))
                .color(tint)
                .single_line(),
        )
        .child(
            text(entry.text.clone())
                .font(TextStyle::new(12.5, 400.0).lh(17.0))
                .color(c.text_soft)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(entry.files.gt(&0).then(|| {
            text(format!("{} file{}", entry.files, if entry.files == 1 { "" } else { "s" }))
                .font(TextStyle::new(11.0, 440.0).lh(14.0))
                .color(c.text_faint)
                .single_line()
        }))
        .child(
            row()
                .key(format!("queue-steer-{}", entry.id))
                .role("button")
                .label("Promote queued prompt")
                .h(22.0)
                .px(7.0)
                .radius(6.0)
                .center()
                .hover_fill(c.chip_hover)
                .press_scale(0.96)
                .on_press(move |st: &mut AppState| {
                    st.update_queue(&steer_id, QueueAction::Steer);
                })
                .child(
                    text("Steer")
                        .font(TextStyle::new(11.5, 480.0).lh(14.0))
                        .color(c.text_muted)
                        .single_line(),
                ),
        )
        .child(
            row()
                .key(format!("queue-remove-{}", entry.id))
                .role("button")
                .label("Remove queued prompt")
                .w(22.0)
                .h(22.0)
                .radius(6.0)
                .center()
                .hover_fill(c.chip_hover)
                .press_scale(0.96)
                .on_press(move |st: &mut AppState| {
                    st.update_queue(&id, QueueAction::Cancel);
                })
                .child(icon(&icons::CLOSE, 11.0).color(c.text_faint)),
        )
}

// ---------------------------------------------------------------------------
// Background tasks
// ---------------------------------------------------------------------------

fn task_shelf(s: &AppState) -> Option<El> {
    let c = theme::c();
    let tasks = s.conversation.tasks();
    if tasks.is_empty() {
        return None;
    }
    let running = tasks
        .iter()
        .filter(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Pending))
        .count();
    let failed = tasks.iter().filter(|t| t.status == TaskStatus::Failed).count();
    let open = s.conversation.task_shelf_open;
    let hdr_key = "conv-tasks-hdr";
    let keep_hdr = hdr_key.to_owned();

    let summary = if running > 0 {
        format!("{running} running")
    } else if failed > 0 {
        format!("{failed} failed")
    } else {
        "all done".into()
    };
    let latest = tasks
        .iter()
        .rev()
        .find(|t| t.detail.is_some())
        .and_then(|t| t.detail.clone())
        .unwrap_or_default();

    let hdr = row()
        .key(hdr_key)
        .role("button")
        .label("Background tasks")
        .w_full()
        .min_w(0.0)
        .px(2.0)
        .py(5.0)
        .gap(8.0)
        .radius(6.0)
        .center_y()
        .hover_fill(c.row_hover)
        .on_press_tx(move |st: &mut AppState, tx| {
            st.conversation.task_shelf_open = !st.conversation.task_shelf_open;
            tx.keep_on_screen(&keep_hdr);
        })
        .child(task_dot(if running > 0 {
            TaskStatus::Running
        } else if failed > 0 {
            TaskStatus::Failed
        } else {
            TaskStatus::Completed
        }))
        .child(
            text("Background tasks")
                .font(TextStyle::new(13.0, 460.0).lh(18.0))
                .color(c.primary)
                .single_line(),
        )
        .child(
            text(latest)
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            text(summary)
                .font(TextStyle::new(11.5, 460.0).lh(16.0))
                .color(c.text_faint)
                .single_line(),
        )
        .child(
            icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                13.0,
            )
            .color(c.text_faint),
        );

    let mut container = motion::apply_accordion(
        shell("conv-task-shelf")
            .gap(4.0)
            .padding(8.0)
            .child(hdr),
    );
    if open {
        container = container.child(
            col()
                .key("conv-tasks-list")
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .animated_changes()
                .growth(GrowthSpec::default())
                .children(tasks.iter().map(task_row)),
        );
    }
    Some(container)
}

fn task_row(task: &patterm_protocol::conversation::Task) -> El {
    let c = theme::c();
    let id = task.id.clone();
    row()
        .key(format!("task-{}", task.id))
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover_fill(c.row_hover)
        .child(task_dot(task.status))
        .child(
            text(task.label.clone())
                .font(TextStyle::new(12.5, if task.status == TaskStatus::Running {
                    500.0
                } else {
                    430.0
                })
                .lh(17.0))
                .color(if matches!(
                    task.status,
                    TaskStatus::Completed | TaskStatus::Stopped
                ) {
                    c.text_muted
                } else {
                    c.primary
                })
                .single_line(),
        )
        .children(task.detail.as_ref().map(|detail| {
            text(detail.clone())
                .font(TextStyle::new(11.5, 400.0).lh(16.0))
                .color(if task.status == TaskStatus::Failed {
                    c.danger
                } else {
                    c.text_muted
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate()
        }))
        .children((task.detail.is_none()).then(|| spacer()))
        .children(task.stoppable.then(|| {
            row()
                .key(format!("task-stop-{}", task.id))
                .role("button")
                .label(if task.stops_all {
                    "Stop all background commands"
                } else {
                    "Stop task"
                })
                .h(22.0)
                .px(7.0)
                .radius(6.0)
                .center()
                .hover_fill(c.chip_hover)
                .press_scale(0.96)
                .on_press(move |st: &mut AppState| st.stop_task(&id))
                .child(
                    text(if task.stops_all { "Stop all" } else { "Stop" })
                        .font(TextStyle::new(11.5, 480.0).lh(14.0))
                        .color(c.text_muted)
                        .single_line(),
                )
        }))
}

fn task_dot(status: TaskStatus) -> El {
    let c = theme::c();
    let color = match status {
        TaskStatus::Running | TaskStatus::Pending => c.accent_blue,
        TaskStatus::Paused => c.warning,
        TaskStatus::Completed => c.success,
        TaskStatus::Failed => c.danger,
        TaskStatus::Stopped => c.text_faint,
    };
    col().w(8.0).h(18.0).center().child(
        el().w(7.0)
            .h(7.0)
            .radius(3.5)
            .fill(if status == TaskStatus::Completed {
                rune::Color::TRANSPARENT
            } else {
                color
            })
            .border(1.5, color),
    )
}

// ---------------------------------------------------------------------------
// Usage detail
// ---------------------------------------------------------------------------

fn usage_details(s: &AppState, mobile: bool) -> Option<El> {
    let c = theme::c();
    let usage = s.conversation.usage()?;
    let rows = usage_rows(usage);
    if rows.is_empty() {
        return None;
    }
    let mut body: Vec<El> = vec![header(
        &glyphs::WAVEFORM,
        c.text_muted,
        "Session usage",
        None,
    )];
    let mut grid = col().w_full().min_w(0.0).gap(4.0);
    for (label, value) in rows {
        grid = grid.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(label)
                        .font(TextStyle::new(12.0, 440.0).lh(16.0))
                        .color(c.text_muted)
                        .w(if mobile { 78.0 } else { 92.0 })
                        .single_line(),
                )
                .child(
                    text(value)
                        .font(TextStyle::new(12.0, 460.0).lh(16.0))
                        .color(c.text_soft)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }
    body.push(grid);
    Some(shell("conv-usage-details").children(body))
}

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
        rows.push((
            "Cost".into(),
            if cost < 10.0 {
                format!("${cost:.2}")
            } else {
                format!("${cost:.0}")
            },
        ));
    }
    for limit in &usage.limits {
        rows.push((
            limit.label.clone(),
            format!("{}% used", limit.used_percent.round()),
        ));
    }
    rows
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

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn cap_lines(text: &str, max: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max {
        text.to_owned()
    } else {
        let hidden = lines.len() - max;
        let tail = lines[lines.len() - max..].join("\n");
        format!("… ({hidden} earlier lines)\n{tail}")
    }
}

fn shorten_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        path.to_owned()
    } else {
        parts[parts.len() - 3..].join("/")
    }
}

/// The agent's state as this view shows it: a pending card outranks the streamed status, so
/// answering one immediately updates the composer.
pub fn effective_status(s: &AppState) -> &'static str {
    if s.conversation_status == "working" {
        "working"
    } else if s.conversation_status == "error" {
        "error"
    } else if !s.conversation.permissions().is_empty() {
        "permission"
    } else if !s.conversation.questions().is_empty() || !s.conversation.forms().is_empty() {
        "question"
    } else {
        "idle"
    }
}

/// Vue `docked`: on a phone a pending permission, question or form takes the composer's place,
/// within a thumb's reach; the composer returns once it is answered.
pub fn docked(s: &AppState, mobile: bool) -> bool {
    mobile
        && (!s.conversation.permissions().is_empty()
            || !s.conversation.questions().is_empty()
            || !s.conversation.forms().is_empty())
}

/// The usage ring's fill colour: calm until the context runs low.
pub fn usage_tone(percent: Option<u32>) -> rune::Color {
    let c = theme::c();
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
        rt.elements()
            .into_iter()
            .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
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

    #[test]
    fn notify_cards_mark_urgency_and_routing_and_dismiss() {
        let mut rt = open(ConversationUiState::demo_notify(), (1280.0, 1800.0));
        assert!(live(&rt, "notify-card-notify_demo_1"));
        assert!(!live(&rt, "notify-urgent-notify_demo_1"));
        assert!(!live(&rt, "notify-routed-notify_demo_1"));
        assert!(live(&rt, "notify-urgent-notify_demo_2"));
        assert!(live(&rt, "notify-routed-notify_demo_2"));

        rt.click("notify-dismiss-notify_demo_1");
        settle(&mut rt);
        assert!(!live(&rt, "notify-card-notify_demo_1"));
        assert!(live(&rt, "notify-card-notify_demo_2"));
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
        assert!(deny[0] > card_x + card_w * 0.35, "Deny sits with the others: {deny:?}");
        assert!(deny[0] < always[0] && always[0] < once[0], "Deny · Always allow · Allow once");
        assert!((deny[1] - once[1]).abs() < 1.0, "one row");
        assert!(live(&rt, "conv-composer-card"), "desktop keeps the composer below the card");
        assert!(!live(&rt, "perm-eyebrow"), "a single request has no eyebrow on desktop");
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
            assert!(b[2] >= card[2] - 2.0 * 16.0 - 1.0, "{name} spans the card: {b:?} in {card:?}");
            assert!(b[0] + b[2] <= 390.0, "{name} stays on screen");
        }
        assert!(once[1] < always[1] && always[1] < deny[1], "Allow once on top, Deny at the bottom");
        assert!(live(&rt, "perm-eyebrow"), "the muted Permission eyebrow");
        assert!(!live(&rt, "conv-composer-card"), "the docked card takes the composer's place");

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

    #[test]
    fn permission_ask_reads_as_a_question() {
        let mut permission = ConversationUiState::demo_interactive()
            .snapshot
            .unwrap()
            .permissions
            .remove(0);
        assert_eq!(super::permission_ask(&permission), "Run mbx test --manifest-path ui/Cargo.toml?");
        permission.command = None;
        permission.detail = None;
        permission.action = "Edit".into();
        assert_eq!(super::permission_ask(&permission), "Allow Edit ui/Cargo.toml?");
        permission.action = "Subagent: Apply these changes?".into();
        assert_eq!(super::permission_ask(&permission), "Subagent: Apply these changes?");
    }
}
