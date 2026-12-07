//! Streaming agent conversation view with markdown, tool calls, inline figure, and @mention composer.

use patterm_protocol::conversation::{MessageKind, Role};
use rune::{Cx, El, PillStyle, ScrollSpec, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Markdown, TextArea};

use crate::state::AppState;

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let session = s.active_session();
    let title = session
        .map(|it| it.title.clone())
        .unwrap_or_else(|| "No active session".into());
    let subtitle = session
        .map(|it| {
            let model = it.model.as_deref().unwrap_or("default");
            format!("{} · {} · {}", it.harness, model, s.conversation_status)
        })
        .unwrap_or_default();

    let header = row()
        .key("conv-header")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(
                    text(title)
                        .font(k.ty.body_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text(subtitle)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            Button::new(if s.inline_figure_open {
                "Hide Figure"
            } else {
                "Inline Figure"
            })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .on_press(|st: &mut AppState| {
                st.inline_figure_open = !st.inline_figure_open;
            })
            .build(k),
        );

    let transcript = col()
        .key("conv-transcript")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .scroll(ScrollSpec::stick_bottom())
        .children(s.messages.iter().map(|m| render_row(m, k)))
        .children(s.inline_figure_open.then(|| {
            col()
                .key("conv-inline-figure")
                .mt(4.0)
                .child(s.figure.view(cx))
        }));

    let pill_bg = k.c.info.bg;
    let pill_fg = k.c.info.fg;
    let pill_border = k.c.info.border;

    let mention_bar = row()
        .key("conv-mentions")
        .gap(6.0)
        .center_y()
        .child(
            text("Attach:")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .single_line(),
        )
        .child(
            Button::new("@patterm-ui")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.insert_mention_pill("pkg:patterm-ui", "@patterm-ui"))
                .build(k),
        )
        .child(
            Button::new("@worktree")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| {
                    let branch = st
                        .selected_worktree_id
                        .as_deref()
                        .and_then(|id| st.worktrees.iter().find(|w| w.id == id))
                        .map(|w| w.branch.clone())
                        .unwrap_or_else(|| "rune-ui-spike".into());
                    st.insert_mention_pill("wt:active", &format!("@{branch}"));
                })
                .build(k),
        )
        .child(spacer())
        .child(
            Button::new("Send")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.send_chat_message())
                .build(k),
        );

    let composer = col()
        .key("conv-composer")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .fill(k.c.layer_01)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak)
        .child(
            TextArea::new(&s.composer)
                .placeholder("Message agent (Cmd/Ctrl+Enter to send)...")
                .label("Message composer")
                .width(None)
                .auto_grow(2, 6)
                .pill_style(move |_| {
                    PillStyle::new()
                        .bg(pill_bg)
                        .fg(pill_fg)
                        .ring(pill_border, 1.0)
                        .radius(4.0)
                        .pad_x(6.0)
                        .margin_x(2.0)
                })
                .on_edit(|st: &mut AppState| &mut st.composer)
                .on_submit(|st: &mut AppState, _| st.send_chat_message())
                .build(k),
        )
        .child(mention_bar);

    col()
        .key("conv-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .child(header)
        .child(transcript)
        .child(composer)
}

fn render_row(m: &crate::state::ChatRow, k: &Kit) -> El {
    match m.kind {
        MessageKind::Tool => col()
            .key(format!("row-{}", m.id))
            .w_full()
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .gap(4.0)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_weak)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        Badge::new(m.tool_name.as_deref().unwrap_or("tool"))
                            .variant(BadgeVariant::Subtle)
                            .mono()
                            .build(k),
                    )
                    .children(m.title.as_ref().map(|t| {
                        text(t.clone())
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .truncate()
                    })),
            )
            .children((!m.text.is_empty()).then(|| {
                text(m.text.clone())
                    .font(k.ty.mono)
                    .color(k.c.text_muted)
                    .wrap()
            })),
        MessageKind::Notice => col()
            .key(format!("row-{}", m.id))
            .w_full()
            .padding(10.0)
            .radius(6.0)
            .fill(k.c.warning.bg)
            .border(1.0, k.c.warning.border)
            .child(
                text(m.text.clone())
                    .font(k.ty.small)
                    .color(k.c.warning.fg)
                    .wrap(),
            ),
        MessageKind::Reasoning | MessageKind::Text => {
            let is_user = m.role == Role::User;
            let fill = if is_user {
                k.c.layer_02
            } else {
                k.c.bg_base
            };
            let label = if is_user {
                "You"
            } else if m.kind == MessageKind::Reasoning {
                "Reasoning"
            } else {
                "Agent"
            };
            let mut card = col()
                .key(format!("row-{}", m.id))
                .w_full()
                .padding(12.0)
                .radius(8.0)
                .gap(8.0)
                .fill(fill);
            if is_user {
                card = card.border(1.0, k.c.border_weak);
            }
            card.child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(label)
                            .font(k.ty.small_medium)
                            .color(if is_user {
                                k.c.text_accent
                            } else {
                                k.c.text_muted
                            })
                            .single_line(),
                    )
                    .children(
                        m.streaming
                            .then(|| Badge::new("streaming").variant(BadgeVariant::Accent).build(k)),
                    ),
            )
            .child(
                Markdown::new(&m.text)
                    .streaming(m.streaming)
                    .build(k),
            )
        }
    }
}
