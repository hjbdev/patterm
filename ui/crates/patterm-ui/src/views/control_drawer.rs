//! Phone agent settings drawer (`IntegratedControlDrawer.vue:46-90`, Penpot Page 03).
//!
//! Phones move the composer's pickers into this bottom sheet so the composer keeps one row
//! of controls. The root page lists each selector (`min-h-11 rounded-lg px-3`, label, muted
//! current value, `ChevronRight`), except reasoning, which slides from least to most with an
//! optional `Default` pill. A list selector opens its own page inside the sheet with a
//! `‹ Model` back row, a search field for long lists, and `bg-primary/10` on the chosen row.
//! The drawer stays open so several settings change in one visit.

use patterm_protocol::conversation::{ControlOption, ControlSelector};
use rune::{Color, El, GridTrack, col, el, icon, row, spacer, text};
use rune_kit::headless::Slider;
use rune_kit::{Kit, TextInput};

use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::conversation::{
    DEFAULT_LEVEL, DRAWER_FILTER_AFTER, has_default_level, level_index, reasoning_levels,
    selected_label,
};

/// Reasoning thumb diameter (`h-5 w-5`).
const THUMB: f32 = 20.0;
/// Reasoning track height (`h-1.5`).
const TRACK_H: f32 = 6.0;

/// The bottom sheet, mounted into the root overlay layer while the drawer is open.
pub fn view(s: &AppState, k: &Kit) -> El {
    let body = match s.conversation.drawer.editing.as_deref() {
        Some(id) => match s.conversation.selectors().iter().find(|sel| sel.id == id) {
            Some(selector) => list_page(s, k, selector),
            None => root_page(s, k),
        },
        None => root_page(s, k),
    };
    // Escape leaves a list page first, then closes the drawer, wherever focus is.
    components::bottom_sheet(
        "control-drawer",
        "Agent settings",
        s.sheet_bottom_inset(),
        |st: &mut AppState| st.close_control_drawer(),
        body,
    )
    .on_escape(|st: &mut AppState, tx| {
        tx.instant();
        st.drawer_escape();
    })
}

fn root_page(s: &AppState, k: &Kit) -> Vec<El> {
    let _ = k;
    s.conversation
        .selectors()
        .iter()
        .map(|selector| {
            let section = col()
                .key(format!("drawer-section-{}", selector.id))
                .w_full()
                .min_w(0.0)
                .pb(8.0);
            if reasoning_levels(selector).len() > 1 {
                section.children(reasoning_section(s, selector))
            } else {
                section.child(selector_row(selector))
            }
        })
        .collect()
}

/// A list selector's row on the root page (no selected fill).
fn selector_row(selector: &ControlSelector) -> El {
    let c = ds::c();
    let id = selector.id.clone();
    row()
        .key(format!("drawer-row-{}", selector.id))
        .role("button")
        .focusable(true)
        .label(format!("{}: {}", selector.label, selected_label(selector)))
        .w_full()
        .min_w(0.0)
        .min_h(sz::TOUCH_MIN_H)
        .px(12.0)
        .gap(12.0)
        .radius(r::LG)
        .center_y()
        .hover_fill(c.muted.alpha(0.60))
        .press_fill(c.muted.alpha(0.60))
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.drawer_edit(&id);
        })
        .child(
            text(selector.label.clone())
                .font(ty::ui_row())
                .color(c.primary)
                .grow(1.0)
                .single_line(),
        )
        .child(
            text(selected_label(selector))
                .font(ty::ui_row())
                .color(c.text_muted)
                .min_w(0.0)
                .shrink()
                .truncate(),
        )
        .child(icon(&icons::CHEVRON_RIGHT, 16.0).color(c.text_muted))
}

/// Header (heading, preview, `Default` pill), the `h-11` slider and the `Low … Max` labels.
fn reasoning_section(s: &AppState, selector: &ControlSelector) -> Vec<El> {
    let c = ds::c();
    let levels = reasoning_levels(selector);
    let dragging = s.conversation.drawer.dragging.get(&selector.id).copied();
    let index = dragging.unwrap_or_else(|| level_index(selector));
    let preview = match dragging {
        Some(i) => levels.get(i).map(|l| l.label.clone()).unwrap_or_default(),
        None => selected_label(selector),
    };
    let is_default = selector.value == DEFAULT_LEVEL;

    let mut header = row()
        .key(format!("drawer-level-head-{}", selector.id))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .pt(4.0)
        .pb(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text(selector.label.clone())
                .font(ty::ui_row())
                .color(c.primary)
                .grow(1.0)
                .single_line(),
        )
        .child(
            text(preview)
                .key(format!("drawer-level-preview-{}", selector.id))
                .font(ty::ui_row())
                .color(c.text_muted)
                .single_line(),
        );
    if has_default_level(selector) {
        let id = selector.id.clone();
        header = header.child(
            row()
                .key(format!("drawer-default-{}", selector.id))
                .role("button")
                .focusable(true)
                .label("Default")
                .px(10.0)
                .py(4.0)
                .radius(r::FULL)
                .center()
                .border(
                    1.0,
                    if is_default {
                        Color::TRANSPARENT
                    } else {
                        c.border
                    },
                )
                .fill(if is_default {
                    c.row_active
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if is_default {
                    c.row_active
                } else {
                    c.row_hover
                })
                .press_scale(0.97)
                .on_press(move |st: &mut AppState| st.drawer_choose(&id, DEFAULT_LEVEL))
                .child(
                    text("Default")
                        .font(ty::caption())
                        .color(if is_default { c.primary } else { c.text_muted })
                        .single_line(),
                ),
        );
    }

    let first = levels.first().map(|l| l.label.clone()).unwrap_or_default();
    let last = levels.last().map(|l| l.label.clone()).unwrap_or_default();
    vec![
        header,
        row()
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .child(level_slider(selector, &levels, index, is_default)),
        row()
            .w_full()
            .px(12.0)
            .pb(8.0)
            .child(
                text(first)
                    .font(ty::micro())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(spacer())
            .child(
                text(last)
                    .font(ty::micro())
                    .color(c.text_muted)
                    .single_line(),
            ),
    ]
}

/// `SliderRoot` (`h-11`): `h-1.5 bg-muted` track, `bg-foreground` range (muted while on
/// Default), and a 20px `border-2 border-foreground bg-background` thumb.
fn level_slider(
    selector: &ControlSelector,
    levels: &[&ControlOption],
    index: usize,
    is_default: bool,
) -> El {
    let c = ds::c();
    let max = levels.len().saturating_sub(1).max(1) as f32;
    let frac = (index as f32 / max).clamp(0.0, 1.0);
    let hit_h = sz::TOUCH_MIN_H;
    let track_y = (hit_h - TRACK_H) * 0.5;
    let thumb_y = (hit_h - THUMB) * 0.5;

    let track = el()
        .key("track")
        .grid_place(0, 3, 0, 1)
        .h(TRACK_H)
        .mt(track_y)
        .radius(r::FULL)
        .fill(c.muted)
        .a11y_hidden();
    let range = el()
        .key("range")
        .grid_place(0, 2, 0, 1)
        .h(TRACK_H)
        .mt(track_y)
        .mr(THUMB * 0.5)
        .radius(r::FULL)
        .fill(if is_default {
            c.text_muted.alpha(0.40)
        } else {
            c.primary
        })
        .a11y_hidden();
    let thumb = el()
        .key("thumb")
        .grid_place(1, 1, 0, 1)
        .size(THUMB, THUMB)
        .mt(thumb_y)
        .radius(THUMB * 0.5)
        .fill(c.surface)
        .border(
            2.0,
            if is_default {
                c.text_muted.alpha(0.60)
            } else {
                c.primary
            },
        )
        .shadow(1.0, 3.0, Color::BLACK.alpha(0.35))
        .a11y_hidden();
    let visual = el()
        .key(format!("drawer-slider-visual-{}", selector.id))
        .w_full()
        .min_w(THUMB)
        .shrink()
        .h(hit_h)
        .grid_columns(&[
            GridTrack::new(0.0, frac * 2.0),
            GridTrack::fixed(THUMB),
            GridTrack::new(0.0, (1.0 - frac).max(0.0) * 2.0),
        ])
        .child(track)
        .child(range)
        .child(thumb);

    let id = selector.id.clone();
    let value_text = levels
        .get(index)
        .map(|level| level.label.clone())
        .unwrap_or_default();
    Slider::new(format!("drawer-slider-{}", selector.id), index as f32)
        .range(0.0..=max)
        .step(1.0)
        .knob_size(THUMB)
        .label(selector.label.clone())
        .value_text(value_text)
        .content(visual)
        .on_change(move |st: &mut AppState, value: f32, done: bool| {
            st.drawer_set_level(&id, value.round().max(0.0) as usize, done);
        })
        .build()
        .w_full()
}

/// A list selector's own page: `‹ Model` back row, search for long lists, option rows.
fn list_page(s: &AppState, k: &Kit, selector: &ControlSelector) -> Vec<El> {
    let c = ds::c();
    let mut out = vec![
        row()
            .key("drawer-back")
            .role("button")
            .focusable(true)
            .label(format!("Back from {}", selector.label))
            .h(sz::BTN_DEFAULT)
            .ml(-4.0)
            .mb(8.0)
            .px(8.0)
            .gap(4.0)
            .radius(r::MD)
            .center_y()
            .hover_fill(c.row_hover)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.drawer_back();
            })
            .child(icon(&icons::CHEVRON_LEFT, 16.0).color(c.text_muted))
            .child(
                text(selector.label.clone())
                    .font(ty::ui_row())
                    .color(c.text_muted)
                    .single_line(),
            ),
    ];

    if selector.options.len() > DRAWER_FILTER_AFTER {
        let lower = selector.label.to_lowercase();
        out.push(
            row()
                .key("drawer-search")
                .w_full()
                .h(sz::BTN_LG)
                .mb(8.0)
                .px(12.0)
                .radius(r::LG)
                .border(1.0, c.border)
                .center_y()
                .child(
                    TextInput::new(&s.conversation.drawer.filter)
                        .plain()
                        .placeholder(format!("Search {lower}"))
                        .label(format!("Search {lower}"))
                        .width(None)
                        .text_style(ty::ui_row())
                        .on_edit(|st: &mut AppState| &mut st.conversation.drawer.filter)
                        .build(k)
                        .grow(1.0),
                ),
        );
    }

    let options = s.drawer_options();
    if options.is_empty() {
        out.push(
            row().key("drawer-empty").w_full().py(24.0).center().child(
                text(format!("No matching {}.", selector.label.to_lowercase()))
                    .font(ty::ui_row())
                    .color(c.text_muted)
                    .single_line(),
            ),
        );
    }
    for option in options {
        let chosen = option.value == selector.value;
        let id = selector.id.clone();
        let value = option.value.clone();
        out.push(
            row()
                .key(format!("drawer-opt-{}", option.value))
                .role("button")
                .focusable(true)
                .label(option.label.clone())
                .w_full()
                .min_w(0.0)
                .min_h(sz::TOUCH_MIN_H)
                .px(12.0)
                .gap(12.0)
                .radius(r::LG)
                .center_y()
                .fill(if chosen {
                    c.row_active
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if chosen {
                    c.row_active
                } else {
                    c.muted.alpha(0.60)
                })
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.drawer_choose(&id, &value);
                    st.drawer_back();
                })
                .child(
                    text(option.label.clone())
                        .font(ty::ui_row())
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(option.description.clone().map(|description| {
                    text(description)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .max_w(140.0)
                        .truncate()
                }))
                .children(chosen.then(|| icon(&icons::CHECK, 16.0).color(c.primary))),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use crate::state::conversation::ConversationUiState;
    use crate::state::{AppState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn escape(rt: &mut Runtime<AppState>) {
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(rt);
    }

    fn phone() -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.drawer_open = false;
        state.conversation = ConversationUiState::demo_drawer();
        state.conversation.drawer.open = false;
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (390.0, 844.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        rt
    }

    fn selector_value(rt: &Runtime<AppState>, id: &str) -> String {
        rt.state
            .conversation
            .selectors()
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.value.clone())
            .unwrap_or_default()
    }

    #[test]
    fn gauge_opens_drawer_and_list_page_navigates_back_with_escape() {
        let mut rt = phone();
        assert!(live(&rt, "control-drawer-sheet").is_none());
        let gauge = live(&rt, "conv-drawer-btn").expect("phone composer shows the Gauge button");
        let [x, y, w, h] = gauge.target;
        assert!(
            x >= 0.0 && x + w <= 390.0 && y + h <= 844.0,
            "gauge {:?}",
            gauge.target
        );

        rt.update(|s, _| s.open_control_drawer());
        settle(&mut rt);
        let sheet = live(&rt, "control-drawer-sheet").expect("drawer sheet mounted");
        let [sx, sy, sw, sh] = sheet.target;
        assert!(sx >= -0.5 && sx + sw <= 390.5 && sy >= 0.0 && sy + sh <= 844.5);
        assert!(
            live(&rt, "drawer-row-model").is_some(),
            "model row on the root page"
        );
        assert!(
            live(&rt, "drawer-row-mode").is_some(),
            "mode row on the root page"
        );
        assert!(
            live(&rt, "drawer-row-reasoning").is_none(),
            "reasoning slides instead"
        );
        assert!(live(&rt, "drawer-slider-reasoning").is_some());

        // The model page has a search field (8 options) and filters as the owner types.
        rt.update(|s, _| s.drawer_edit("model"));
        settle(&mut rt);
        assert!(live(&rt, "drawer-back").is_some());
        assert!(live(&rt, "drawer-search").is_some());
        assert!(live(&rt, "drawer-opt-claude-opus-5.5").is_some());
        rt.update(|s, _| s.conversation.drawer.filter = rune::TextEdit::new("grok"));
        settle(&mut rt);
        assert!(live(&rt, "drawer-opt-claude-opus-5.5").is_none());
        assert!(live(&rt, "drawer-opt-grok-4.7").is_some());

        // Escape leaves the list page first, then closes the drawer.
        escape(&mut rt);
        assert!(rt.state.conversation.drawer.open);
        assert!(rt.state.conversation.drawer.editing.is_none());
        assert!(live(&rt, "drawer-row-model").is_some());
        escape(&mut rt);
        assert!(!rt.state.conversation.drawer.open);
        assert!(live(&rt, "control-drawer-sheet").is_none());

        // The short mode list has no search; choosing returns to the root, drawer still open.
        rt.update(|s, _| {
            s.open_control_drawer();
            s.drawer_edit("mode");
        });
        settle(&mut rt);
        assert!(live(&rt, "drawer-search").is_none());
        rt.update(|s, _| {
            s.drawer_choose("mode", "plan");
            s.drawer_back();
        });
        settle(&mut rt);
        assert_eq!(selector_value(&rt, "mode"), "plan");
        assert!(rt.state.conversation.drawer.open);
    }

    #[test]
    fn reasoning_slider_steps_by_keyboard_and_default_pill_selects_default() {
        let mut rt = phone();
        rt.update(|s, _| s.open_control_drawer());
        settle(&mut rt);
        assert_eq!(selector_value(&rt, "reasoning"), "high");

        // A press on the track focuses the slider (and lands on the level under it); arrow
        // keys then step one level at a time and commit.
        const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
        let slider = live(&rt, "drawer-slider-reasoning").expect("slider mounted");
        assert!(
            slider.target[2] > 300.0,
            "slider spans the sheet: {:?}",
            slider.target
        );
        rt.click("drawer-slider-reasoning");
        settle(&mut rt);
        let start = LEVELS
            .iter()
            .position(|l| *l == selector_value(&rt, "reasoning"))
            .expect("a press commits a level");
        assert!(
            (1..=3).contains(&start),
            "a centre press lands mid-range, got {start}"
        );
        rt.key(KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(selector_value(&rt, "reasoning"), LEVELS[start + 1]);
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Left,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(selector_value(&rt, "reasoning"), LEVELS[start - 1]);

        // A drag preview shows the level under the thumb before it commits.
        rt.update(|s, _| s.drawer_set_level("reasoning", 0, false));
        assert_eq!(
            rt.state.conversation.drawer.dragging.get("reasoning"),
            Some(&0)
        );
        assert_eq!(selector_value(&rt, "reasoning"), "medium");
        rt.update(|s, _| s.drawer_set_level("reasoning", 4, true));
        assert_eq!(selector_value(&rt, "reasoning"), "max");
        assert!(rt.state.conversation.drawer.dragging.is_empty());

        // The Default pill picks the harness default; the drawer stays open.
        rt.update(|s, _| s.drawer_choose("reasoning", "default"));
        settle(&mut rt);
        assert_eq!(selector_value(&rt, "reasoning"), "default");
        assert!(live(&rt, "drawer-default-reasoning").is_some());
        assert!(rt.state.conversation.drawer.open);

        // A Codex list can extend beyond Max. The last stop must commit its wire ID.
        rt.update(|s, _| {
            let controls = &mut s.conversation.snapshot.as_mut().unwrap().controls;
            let effort = controls.selectors.iter_mut().find(|s| s.id == "reasoning").unwrap();
            effort.id = "effort".into();
            effort.options.remove(0);
            for (value, label) in [("ultra", "Ultra"), ("persistent", "Persistent")] {
                let mut level = effort.options[0].clone();
                level.value = value.into();
                level.label = label.into();
                effort.options.push(level);
            }
            effort.value = "ultra".into();
        });
        settle(&mut rt);
        assert!(live(&rt, "drawer-slider-effort").is_some());
        rt.update(|s, _| s.drawer_set_level("effort", 6, true));
        settle(&mut rt);
        assert_eq!(selector_value(&rt, "effort"), "persistent");

        escape(&mut rt);
        assert!(!rt.state.conversation.drawer.open);
    }
}
