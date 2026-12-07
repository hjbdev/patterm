//! Interactive `@rune/ui` PsychoScript figure view with VM telemetry and recorded `patterm.answer` responses.

use rune::{Cx, El, ScrollSpec, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::AppState;

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let figure_el = s.figure.view(cx);
    let metrics = s.figure.metrics();
    let answers = s.figure.answers();

    let header = row()
        .key("fig-toolbar")
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
        .child(
            text(s.figure.title().to_owned())
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .single_line(),
        )
        .child(
            Badge::new("rune-psychoscript")
                .variant(BadgeVariant::Accent)
                .build(k),
        )
        .child(spacer())
        .child(
            text(format!(
                "renders {} · vm calls {} · {:.1} ms",
                metrics.renders,
                metrics.vm_calls,
                metrics.vm_time.as_secs_f64() * 1000.0
            ))
            .font(k.ty.mono)
            .color(k.c.text_muted)
            .single_line(),
        )
        .child(
            Button::new("Reset VM")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.figure.reload_demo())
                .build(k),
        );

    let answers_card = col()
        .key("fig-answers-card")
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .radius(10.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text("Host Bridge Log (patterm.answer)")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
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
            vec![text("Click a decision button inside the sandboxed figure above to emit patterm.answer(...) events to the Rust host.")
                .font(k.ty.small)
                .color(k.c.text_muted)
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
                        .radius(6.0)
                        .gap(8.0)
                        .center_y()
                        .fill(k.c.layer_02)
                        .child(
                            Badge::new(a.id)
                                .variant(BadgeVariant::Success)
                                .mono()
                                .build(k),
                        )
                        .child(
                            text(a.label)
                                .font(k.ty.small_medium)
                                .color(k.c.text_base),
                        )
                        .child(spacer())
                        .child(
                            text(a.value.to_string())
                                .font(k.ty.mono)
                                .color(k.c.text_muted),
                        )
                })
                .collect()
        });

    let scroll = col()
        .key("fig-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .scroll(ScrollSpec::default())
        .child(figure_el)
        .child(answers_card);

    col()
        .key("fig-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .child(header)
        .child(scroll)
}
