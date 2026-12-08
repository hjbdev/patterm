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

use crate::motion;
use crate::state::conversation::{answer_key, field_key};
use crate::state::AppState;
use crate::theme::{self, icons};

/// Every interactive card, in reading order above the composer.
pub fn cards(s: &AppState, k: &Kit, mobile: bool) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(card) = goal_card(s) {
        out.push(card);
    }
    if let Some(card) = snooze_card(s) {
        out.push(card);
    }
    if let Some(card) = close_card(s, k) {
        out.push(card);
    }
    for permission in s.conversation.permissions() {
        out.push(permission_card(s, k, permission, mobile));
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
// Shared card chrome
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Primary,
    Neutral,
    Danger,
}

fn shell(key: impl Into<String>) -> El {
    let c = theme::c();
    col()
        .key(key.into())
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .padding(12.0)
        .radius(12.0)
        .continuous_corners()
        .fill(c.popover)
        .border(1.0, c.border_subtle)
        .shadow(1.0, 10.0, rune::Color::BLACK.alpha(0.28))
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
                .font(TextStyle::new(13.0, 560.0).lh(18.0))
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
                .radius(10.0)
                .center()
                .fill(c.chip_bg)
                .child(
                    text(tag)
                        .font(TextStyle::new(11.5, 460.0).lh(14.0))
                        .color(c.text_muted)
                        .truncate(),
                )
        }))
}

fn card_button(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: Tone,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    let label = label.into();
    let (fill, fg, border) = match tone {
        Tone::Primary => (c.primary, c.primary_fg, rune::Color::TRANSPARENT),
        Tone::Neutral => (c.chip_bg, c.primary, c.border_subtle),
        Tone::Danger => (rune::Color::TRANSPARENT, c.danger, c.danger.alpha(0.45)),
    };
    let mut button = row()
        .key(key.into())
        .role("button")
        .label(label.clone())
        .h(28.0)
        .px(11.0)
        .radius(7.0)
        .continuous_corners()
        .center()
        .fill(fill)
        .hover_brightness(if tone == Tone::Primary { 0.94 } else { 1.0 })
        .press_scale(0.97)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(12.5, 520.0).lh(16.0))
                .color(fg)
                .single_line(),
        );
    if tone != Tone::Primary {
        button = button.border(1.0, border).hover_fill(c.row_hover);
    }
    button
}

fn note(kind: &str, body: &str, danger: bool) -> El {
    let c = theme::c();
    text(body.to_owned())
        .key(format!("note-{kind}"))
        .w_full()
        .min_w(0.0)
        .font(TextStyle::new(12.0, 400.0).lh(17.0))
        .color(if danger { c.danger } else { c.text_muted })
        .wrap()
        .selectable(true)
}

fn mono_block(key: impl Into<String>, body: impl Into<String>, danger: bool) -> El {
    let c = theme::c();
    text(body.into())
        .key(key.into())
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .radius(8.0)
        .continuous_corners()
        .fill(c.tool_block_bg)
        .border(1.0, c.border_subtle)
        .font(TextStyle::new(12.0, 400.0).mono().lh(18.0))
        .color(if danger { c.danger } else { c.text_soft })
        .wrap()
        .selectable(true)
}

// ---------------------------------------------------------------------------
// Approval
// ---------------------------------------------------------------------------

fn permission_card(s: &AppState, k: &Kit, permission: &Permission, mobile: bool) -> El {
    let c = theme::c();
    let request_id = permission.id.clone();

    let mut body: Vec<El> = Vec::new();
    body.push(header(
        &icons::WARNING,
        c.warning,
        "Approval required",
        permission.tool_kind.clone(),
    ));
    body.push(note("perm-action", &permission.action, false));
    if let Some(command) = &permission.command {
        body.push(mono_block("perm-command", format!("$ {command}"), false));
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
        body.push(
            text(format!("in {}", shorten_path(cwd)))
                .w_full()
                .min_w(0.0)
                .font(TextStyle::new(11.5, 400.0).lh(15.0))
                .color(c.text_faint)
                .truncate(),
        );
    }

    if permission.feedback == Some(true) {
        let draft = s.conversation.reject_note.clone();
        body.push(
            TextInput::new(&draft)
                .placeholder("Optional note for the agent if you reject")
                .label("Rejection note")
                .width(None)
                .height(30.0)
                .text_style(TextStyle::new(12.5, 400.0).lh(17.0))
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
        .unwrap_or_else(|| "Reject".into());

    let mut buttons = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .children((!mobile).then(|| spacer()));
    let reject_id = request_id.clone();
    buttons = buttons.child(card_button(
        format!("perm-reject-{}", permission.id),
        reject_label,
        Tone::Danger,
        move |st: &mut AppState| {
            st.reply_permission(&reject_id, PermissionChoice::Reject);
        },
    ));
    if !mobile {
        buttons = buttons.child(spacer());
    }
    if always_allowed {
        let id = request_id.clone();
        buttons = buttons.child(card_button(
            format!("perm-always-{}", permission.id),
            always_label,
            Tone::Neutral,
            move |st: &mut AppState| {
                st.reply_permission(&id, PermissionChoice::Always);
            },
        ));
    }
    if once_allowed {
        let id = request_id.clone();
        buttons = buttons.child(card_button(
            format!("perm-once-{}", permission.id),
            once_label,
            Tone::Primary,
            move |st: &mut AppState| {
                st.reply_permission(&id, PermissionChoice::Once);
            },
        ));
    }
    body.push(buttons);

    shell(format!("perm-card-{}", permission.id)).children(body)
}

// ---------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------

fn question_card(s: &AppState, k: &Kit, request: &QuestionRequest, mobile: bool) -> El {
    let c = theme::c();
    let mut body: Vec<El> = Vec::new();
    let heading = request
        .questions
        .first()
        .and_then(|q| q.header.clone())
        .unwrap_or_else(|| "Question".into());
    body.push(header(
        &icons::COMMENT,
        c.accent_blue,
        if request.questions.len() > 1 {
            "Questions"
        } else {
            heading.as_str()
        },
        None,
    ));

    for question in &request.questions {
        let key = answer_key(&request.id, &question.key);
        body.extend(question_block(s, k, request, question, &key, mobile));
    }

    let ready = request
        .questions
        .iter()
        .all(|question| s.conversation.ready(request, question));
    let copy = request.clone();
    body.push(
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .children((!mobile).then(|| spacer()))
            .children((!ready && !mobile).then(|| {
                text("Answer each question to send")
                    .font(TextStyle::new(11.5, 400.0).lh(15.0))
                    .color(c.text_faint)
                    .single_line()
            }))
            .child(spacer())
            .child(
                card_button(
                    format!("question-send-{}", request.id),
                    if request.questions.len() > 1 {
                        "Send answers"
                    } else {
                        "Send answer"
                    },
                    Tone::Primary,
                    move |st: &mut AppState| st.reply_question(&copy),
                )
                .disabled(!ready)
                .opacity(if ready { 1.0 } else { 0.5 }),
            ),
    );

    shell(format!("question-card-{}", request.id)).children(body)
}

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
    out.push(
        text(question.question.clone())
            .w_full()
            .min_w(0.0)
            .pt(2.0)
            .font(TextStyle::new(13.0, 520.0).lh(18.0))
            .color(c.primary)
            .wrap(),
    );
    if let Some(header) = &question.header {
        out.push(
            text(header.clone())
                .w_full()
                .font(TextStyle::new(11.5, 460.0).lh(15.0))
                .color(c.text_faint)
                .single_line(),
        );
    }
    if question.multiple {
        out.push(note("q-multiple", "Choose any that apply.", false));
    }

    for option in &question.options {
        let chosen = s.conversation.chosen(key, &option.label);
        let label = option.label.clone();
        let description = option.description.clone();
        let toggle_key = key.to_owned();
        let multiple = question.multiple;
        let mut item = row()
            .key(format!("qopt-{}-{}-{label}", request.id, question.key))
            .role(if multiple { "checkbox" } else { "radio" })
            .label(label.clone())
            .w_full()
            .min_w(0.0)
            .min_h(if mobile { 40.0 } else { 30.0 })
            .px(6.0)
            .py(5.0)
            .gap(9.0)
            .radius(8.0)
            .continuous_corners()
            .items_start()
            .hover_fill(c.row_hover)
            .on_press(move |st: &mut AppState| {
                st.conversation
                    .toggle_choice(&toggle_key, &label, multiple);
            });
        if chosen {
            item = item.fill(c.row_active);
        }
        item = item.child(choice_marker(chosen, multiple));
        let mut words = col().min_w(0.0).gap(1.0).child(
            text(option.label.clone())
                .font(TextStyle::new(13.0, 460.0).lh(18.0))
                .color(c.primary)
                .wrap(),
        );
        if let Some(description) = description {
            words = words.child(
                text(description)
                    .font(TextStyle::new(11.5, 400.0).lh(16.0))
                    .color(c.text_muted)
                    .wrap(),
            );
        }
        out.push(item.child(words));
    }

    if question.custom {
        let draft = s.conversation.drafts.get(key).cloned().unwrap_or_default();
        let edit_key = key.to_owned();
        let clear_key = key.to_owned();
        out.push(
            row()
                .w_full()
                .min_w(0.0)
                .gap(9.0)
                .items_center()
                .child(spacer().w(16.0))
                .child(
                    TextInput::new(&draft)
                        .placeholder(if question.options.is_empty() {
                            "Type your answer"
                        } else {
                            "Something else…"
                        })
                        .label(format!("Your own answer to {}", question.question))
                        .width(None)
                        .height(30.0)
                        .text_style(TextStyle::new(12.5, 400.0).lh(17.0))
                        .on_edit(move |st: &mut AppState| {
                            st.conversation.drafts.entry(edit_key.clone()).or_default()
                        })
                        .on_change(move |st: &mut AppState, _| {
                            st.conversation.answers.remove(&clear_key);
                        })
                        .build(k)
                        .grow(1.0),
                ),
        );
    }

    out
}

fn choice_marker(chosen: bool, multiple: bool) -> El {
    let c = theme::c();
    let mut marker = if multiple {
        el()
            .w(16.0)
            .h(16.0)
            .radius(4.0)
            .center()
            .border(1.0, if chosen { c.accent_blue } else { c.border_strong })
            .fill(if chosen { c.accent_blue } else { rune::Color::TRANSPARENT })
    } else {
        el()
            .w(16.0)
            .h(16.0)
            .radius(8.0)
            .center()
            .border(1.0, if chosen { c.accent_blue } else { c.border_strong })
    };
    if chosen {
        marker = marker.child(if multiple {
            icon(&icons::CHECK, 10.0).color(c.primary_fg)
        } else {
            el().w(7.0).h(7.0).radius(3.5).fill(c.accent_blue)
        });
    }
    col().w(16.0).h(18.0).center().child(marker)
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
            body.push(note("field", description, false));
        }
        match field.kind {
            FormFieldType::Boolean => {
                let chosen = s.conversation.chosen(&key, "true");
                let toggle_key = key.clone();
                let mut item = row()
                    .key(format!("fopt-{}", key))
                    .role("checkbox")
                    .label(field.title.clone().unwrap_or_else(|| field.key.clone()))
                    .w_full()
                    .min_w(0.0)
                    .min_h(if mobile { 40.0 } else { 30.0 })
                    .px(6.0)
                    .py(5.0)
                    .gap(9.0)
                    .radius(8.0)
                    .hover_fill(c.row_hover)
                    .on_press(move |st: &mut AppState| {
                        st.conversation.toggle_choice(&toggle_key, "true", false);
                    })
                    .child(choice_marker(chosen, true))
                    .child(
                        text(if chosen { "On" } else { "Off" })
                            .font(TextStyle::new(12.5, 460.0).lh(17.0))
                            .color(c.text_soft)
                            .single_line(),
                    );
                if chosen {
                    item = item.fill(c.row_active);
                }
                body.push(item);
            }
            FormFieldType::Multiselect => {
                for option in &field.options {
                    let chosen = s.conversation.chosen(&key, &option.value);
                    let label = option.label.clone();
                    let value = option.value.clone();
                    let toggle_key = key.clone();
                    let mut item = row()
                        .key(format!("fopt-{}-{value}", key))
                        .role("checkbox")
                        .label(label.clone())
                        .w_full()
                        .min_w(0.0)
                        .min_h(if mobile { 40.0 } else { 30.0 })
                        .px(6.0)
                        .py(5.0)
                        .gap(9.0)
                        .radius(8.0)
                        .hover_fill(c.row_hover)
                        .on_press(move |st: &mut AppState| {
                            st.conversation.toggle_choice(&toggle_key, &value, true);
                        })
                        .child(choice_marker(chosen, true))
                        .child(
                            text(option.label.clone())
                                .font(TextStyle::new(12.5, 460.0).lh(17.0))
                                .color(c.text_soft)
                                .single_line(),
                        );
                    if chosen {
                        item = item.fill(c.row_active);
                    }
                    body.push(item);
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
                    move |st: &mut AppState| {
                        st.reply_form(&decline, FormChoice::Decline);
                    },
                )
            }))
            .child(card_button(
                format!("form-send-{}", form.id),
                "Send",
                Tone::Primary,
                move |st: &mut AppState| {
                    st.reply_form(&accept, FormChoice::Accept);
                },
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
                        |st: &mut AppState| {
                            st.answer_close_request(CloseRequestDecision::KeepOpen)
                        },
                    ))
                    .child(card_button(
                        "close-accept",
                        "Close",
                        Tone::Primary,
                        |st: &mut AppState| {
                            st.answer_close_request(CloseRequestDecision::Close)
                        },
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
        .continuous_corners()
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

fn snooze_card(s: &AppState) -> Option<El> {    let c = theme::c();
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
                |st: &mut AppState| st.wake_agent(),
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

/// A compact pill naming the agent's state, shared with the composer bar.
pub fn status_pill(conversation_status: &str, detail: Option<&str>) -> El {
    let c = theme::c();
    let (label, tint) = match conversation_status {
        "working" => ("Working", c.success),
        "permission" => ("Needs approval", c.warning),
        "question" => ("Needs answer", c.warning),
        "error" => ("Error", c.danger),
        _ => ("Idle", c.text_faint),
    };
    row()
        .key("conv-status-pill")
        .h(22.0)
        .px(8.0)
        .gap(6.0)
        .radius(11.0)
        .center_y()
        .fill(c.chip_bg)
        .child(el().w(6.0).h(6.0).radius(3.0).fill(tint))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(11.5, 500.0).lh(14.0))
                .color(c.text_soft)
                .single_line(),
        )
        .children(detail.filter(|d| !d.is_empty()).map(|detail| {
            text(detail.to_owned())
                .font(TextStyle::new(11.5, 400.0).lh(14.0))
                .color(c.text_faint)
                .max_w(140.0)
                .min_w(0.0)
                .truncate()
        }))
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
