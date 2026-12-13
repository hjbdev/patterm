//! Interactive `@rune/ui` PsychoScript figure view with VM telemetry and recorded `patterm.answer` responses.

use rune::{Cx, El, ScrollSpec, TextStyle, col, icon, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::AppState;
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, mobile: bool) -> El {
    let c = theme::c();
    let figure_el = s.figure.view(cx);
    let metrics = s.figure.metrics();
    let answers = s.figure.answers();

    let mut header = row()
        .key("fig-toolbar")
        .w_full()
        .min_w(0.0)
        .px(if mobile { 8.0 } else { 16.0 })
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell);

    if mobile {
        header = header.child(super::mobile_back_btn());
    }

    header = header
        .child(icon(&icons::CUBE, 15.0).color(c.text_muted))
        .child(
            text(s.figure.title().to_owned())
                .font(TextStyle::new(14.5, 540.0).lh(20.0))
                .color(c.primary)
                .truncate(),
        )
        .children((!mobile).then(|| {
            Badge::new("rune-psychoscript")
                .variant(BadgeVariant::Accent)
                .build(k)
        }))
        .child(spacer())
        .children((!mobile).then(|| {
            text(format!(
                "renders {} · vm calls {} · {:.1} ms",
                metrics.renders,
                metrics.vm_calls,
                metrics.vm_time.as_secs_f64() * 1000.0
            ))
            .font(k.ty.mono)
            .color(c.text_muted)
            .single_line()
        }))
        .child(
            Button::new("Reset VM")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.figure.reload_demo())
                .build(k),
        );

    // Agent-authored HTML never runs here: figures are PsychoScript, interpreted by the
    // Rune VM with host nodes. A script error is shown rather than an empty pane.
    let error = s.figure.error();
    let error_card = error.map(|message| {
        col()
            .key("fig-error")
            .w_full()
            .gap(6.0)
            .padding(14.0)
            .radius(10.0)
            .fill(c.danger.alpha(0.10))
            .border(1.0, c.danger.alpha(0.40))
            .child(
                text("This figure stopped")
                    .font(k.ty.small_medium)
                    .color(c.danger),
            )
            .child(
                text(message)
                    .font(k.ty.mono)
                    .color(c.text_soft)
                    .wrap_anywhere(),
            )
    });

    let answers_card = col()
        .key("fig-answers-card")
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .radius(12.0)
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text("Host Bridge Log (patterm.answer)")
                        .font(k.ty.small_medium)
                        .color(c.primary),
                )
                .child(spacer())
                .children((!answers.is_empty()).then(|| {
                    Button::new("Clear")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.figure.clear_answers())
                        .build(k)
                })),
        )
        .children(if answers.is_empty() {
            vec![text("Click a decision button inside the sandboxed figure above to emit patterm.answer(...) events to the Rust host. Figures run as PsychoScript in the Rune VM; agent HTML is never executed.")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap()]
        } else {
            answers
                .into_iter()
                .enumerate()
                .map(|(i, a)| {
                    row()
                        .key(format!("ans-{i}"))
                        .w_full()
                        .px(10.0)
                        .py(6.0)
                        .radius(8.0)
                        .gap(8.0)
                        .center_y()
                        .fill(c.muted)
                        .child(
                            Badge::new(a.id)
                                .variant(BadgeVariant::Success)
                                .mono()
                                .build(k),
                        )
                        .child(
                            text(a.label)
                                .font(k.ty.small_medium)
                                .color(c.primary),
                        )
                        .child(spacer())
                        .child(
                            text(a.value.to_string())
                                .font(k.ty.mono)
                                .color(c.text_muted),
                        )
                })
                .collect()
        });

    let scroll = col()
        .key("fig-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .max_w(860.0)
                .self_center()
                .padding(if mobile { 12.0 } else { 20.0 })
                .gap(14.0)
                .child(figure_el)
                .children(error_card)
                .child(answers_card),
        );

    col()
        .key("fig-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header)
        .child(scroll)
}
