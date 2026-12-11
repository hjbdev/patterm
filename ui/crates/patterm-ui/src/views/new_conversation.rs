//! `NewConversation.vue` hero launcher (Penpot Page 05 §4): the `HarnessFan` above a
//! `rounded-[26px]` hero composer card, with `LaunchTargetPickers` (preset · project ·
//! worktree) centred beneath it, separated by `·` at 50%.

use patterm_protocol::harnesses::HarnessId;
use rune::{Color, El, ScrollSpec, col, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement, TextArea};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, sz, ty};
use crate::state::palette::harness_label;
use crate::state::shell::preset_models;
use crate::state::AppState;

/// `max-w-[40rem]` hero form.
pub const HERO_MAX_W: f32 = 640.0;
/// HarnessFan tile sizes (`HarnessFan.vue`: `ITEM = 40`, `CURRENT = 52`).
const FAN_ITEM: f32 = 40.0;
const FAN_CURRENT: f32 = 52.0;

fn fan_item(harness: HarnessId, current: bool) -> El {
    let c = ds::c();
    let glyph = icons::harness_icon(harness.as_str());
    if current {
        return col()
            .key(format!("hero-fan-{}", harness.as_str()))
            .role("img")
            .label(harness_label(harness.as_str()))
            .w(FAN_CURRENT)
            .h(FAN_CURRENT)
            .radius(r::XL)
            .center()
            .child(icon(glyph, 40.0).color(c.primary));
    }
    col()
        .key(format!("hero-fan-{}", harness.as_str()))
        .w(FAN_ITEM)
        .h(FAN_CURRENT)
        .center()
        .child(
            row()
                .role("button")
                .focusable(true)
                .label(format!("Use {}", harness_label(harness.as_str())))
                .help(harness_label(harness.as_str()))
                .w(36.0)
                .h(36.0)
                .radius(r::MD)
                .center()
                .hover_fill(c.muted)
                .press_fill(c.muted)
                .press_scale(0.94)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.choose_launch_harness(harness);
                })
                .child(icon(glyph, 20.0).color(c.text_muted.alpha(0.70))),
        )
}

/// `HarnessFan.vue`: the chosen CLI's 52px tile centred, siblings 40px wide at 70% either side,
/// its name above in 11.5px.
fn harness_fan(current: HarnessId, harnesses: &[HarnessId]) -> El {
    let c = ds::c();
    let index = harnesses.iter().position(|h| *h == current).unwrap_or(0);
    let before = harnesses[..index].iter().map(|h| fan_item(*h, false));
    let after = harnesses[index + 1..].iter().map(|h| fan_item(*h, false));
    // Both wings take the wider side's width so the current tile lands exactly centred.
    let wing = index.max(harnesses.len() - index - 1) as f32 * FAN_ITEM;
    col()
        .key("hero-fan")
        .w_full()
        .items_center()
        .gap(2.0)
        .child(
            text(harness_label(current.as_str()))
                .font(ty::host_badge())
                .color(if harnesses.len() > 1 { c.primary } else { c.text_muted })
                .single_line(),
        )
        .child(
            row()
                .h(FAN_CURRENT)
                .center_y()
                .child(row().w(wing).justify_end().children(before))
                .child(fan_item(current, true))
                .child(row().w(wing).children(after)),
        )
}

fn round_icon_button(
    key: &str,
    glyph: &'static rune::Icon,
    label: &str,
    primary: bool,
    enabled: bool,
) -> El {
    let c = ds::c();
    let (fill, fg) = if primary {
        (
            if enabled { c.primary } else { c.primary.alpha(0.50) },
            c.primary_fg,
        )
    } else {
        (Color::TRANSPARENT, c.text_muted)
    };
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .focusable(true)
        .label(label.to_owned())
        .help(label.to_owned())
        .w(sz::BTN_SM)
        .h(sz::BTN_SM)
        .radius(r::FULL)
        .center()
        .fill(fill)
        .child(icon(glyph, 16.0).color(fg));
    if primary {
        b = b.hover_fill(if enabled { c.primary.alpha(0.90) } else { fill });
    } else {
        b = b.hover_fill(c.muted).press_fill(c.muted);
    }
    if enabled {
        b = b.press_scale(0.94);
    }
    b
}

/// A `LaunchTargetPickers` ghost trigger (`h-8 px-2 text-xs`, leading glyph, `ChevronsUpDown`).
fn picker_trigger(label: String, lead: Option<El>, open: bool) -> El {
    let c = ds::c();
    row()
        .role("button")
        .focusable(true)
        .label(label.clone())
        .h(sz::BTN_SM)
        .min_w(0.0)
        .max_w(220.0)
        .px(8.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .hover_fill(c.muted)
        .press_fill(c.muted)
        .children(lead)
        .child(
            text(label)
                .font(ty::compact())
                .color(if open { c.primary } else { c.text_muted })
                .min_w(0.0)
                .truncate(),
        )
        .child(icon(&icons::CHEVRONS_UP_DOWN, 12.0).color(c.text_muted.alpha(0.60)))
}

fn dot_separator() -> El {
    let c = ds::c();
    text("·")
        .font(ty::caption())
        .color(c.text_muted.alpha(0.50))
        .single_line()
        .a11y_hidden()
}

fn target_pickers(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let menu_w = if mobile { 300.0 } else { 256.0 };
    let mut items: Vec<El> = Vec::new();

    // Preset (model) — the composer selectors in the Vue hero.
    let presets = preset_models(s.shell.launch_harness);
    if presets.len() > 1 {
        let current = s.shell.launch_preset.min(presets.len() - 1);
        let options: Vec<ComboboxOption> = presets
            .iter()
            .enumerate()
            .map(|(i, (label, model))| {
                let mut o = ComboboxOption::new(i.to_string(), *label);
                if let Some(m) = model {
                    o = o.detail(*m);
                }
                o
            })
            .collect();
        let label = presets[current].0.to_owned();
        let open = s.nav.launcher.preset_combo.is_open();
        items.push(
            components::searchable_select(
                "hero-preset",
                &s.nav.launcher.preset_combo,
                &options,
                |st: &mut AppState| &mut st.nav.launcher.preset_combo,
                Some(&current.to_string()),
                "Preset",
                "Search presets…",
                menu_w,
                Placement::Bottom,
                Some(picker_trigger(label, None, open)),
                None,
                |st: &mut AppState, v, _| {
                    st.shell.launch_preset = v.parse().unwrap_or(0);
                },
                k,
                layer,
            ),
        );
    }

    // Project — leads with its logo; shown when there is more than one target.
    if let Some(project) = s.active_project() {
        let options: Vec<ComboboxOption> = s
            .projects
            .iter()
            .map(|p| {
                let mut o = ComboboxOption::new(p.id.clone(), p.name.clone());
                if let Some(host) = &p.host {
                    o = o.detail(format!("on {host}"));
                }
                o
            })
            .collect();
        let open = s.nav.launcher.project_combo.is_open();
        items.push(components::searchable_select(
            "hero-project",
            &s.nav.launcher.project_combo,
            &options,
            |st: &mut AppState| &mut st.nav.launcher.project_combo,
            Some(project.id.as_str()),
            "Project",
            "Search projects…",
            menu_w,
            Placement::Bottom,
            Some(picker_trigger(
                project.name.clone(),
                Some(components::avatar_tile(&project.name, 14.0)),
                open,
            )),
            None,
            |st: &mut AppState, id, tx| {
                tx.instant();
                st.select_project(id);
                st.open_new_conversation();
            },
            k,
            layer,
        ));
    }

    // Worktree — "Project checkout" or one of the project's worktrees.
    let project_id = s.selected_project_id.as_deref();
    let worktrees: Vec<_> = s
        .worktrees
        .iter()
        .filter(|w| project_id.is_none_or(|pid| w.project_id == pid))
        .collect();
    if !worktrees.is_empty() {
        let mut options = vec![ComboboxOption::new("", "Project checkout")];
        options.extend(worktrees.iter().map(|w| {
            ComboboxOption::new(w.id.clone(), w.branch.clone()).detail(w.path.clone())
        }));
        let current = s.shell.launch_worktree.clone().unwrap_or_default();
        let label = worktrees
            .iter()
            .find(|w| w.id == current)
            .map(|w| w.branch.rsplit('/').next().unwrap_or(&w.branch).to_owned())
            .unwrap_or_else(|| "Project checkout".into());
        let open = s.nav.launcher.worktree_combo.is_open();
        let c = ds::c();
        items.push(components::searchable_select(
            "hero-worktree",
            &s.nav.launcher.worktree_combo,
            &options,
            |st: &mut AppState| &mut st.nav.launcher.worktree_combo,
            Some(current.as_str()),
            "Worktree",
            "Search worktrees…",
            menu_w,
            Placement::Bottom,
            Some(picker_trigger(
                label,
                Some(icon(&icons::GIT_BRANCH, 12.0).color(c.text_muted)),
                open,
            )),
            None,
            |st: &mut AppState, v, _| {
                st.shell.launch_worktree = (!v.is_empty()).then(|| v.to_owned());
            },
            k,
            layer,
        ));
    }

    row()
        .key("hero-pickers")
        .w_full()
        .pt(14.0)
        .gap(2.0)
        .center()
        .flex_wrap()
        // Each separator travels with the picker after it, so a wrapped line never ends on `·`.
        .children(items.into_iter().enumerate().map(|(i, item)| {
            if i == 0 {
                item
            } else {
                row().gap(2.0).center_y().child(dot_separator()).child(item)
            }
        }))
}

pub fn view(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let harnesses = s.launch_harnesses();
    let harness = s.shell.launch_harness;

    let mut form = col()
        .key("hero-form")
        .w_full()
        .max_w(HERO_MAX_W)
        .px(if mobile { 4.0 } else { 16.0 })
        .pt(if mobile { 24.0 } else { 16.0 })
        .pb(16.0)
        .self_center();

    if s.projects.is_empty() {
        let body = col()
            .w_full()
            .gap(14.0)
            .items_center()
            .child(
                text("Add a project to start a conversation.")
                    .font(ty::ui_row())
                    .color(c.text_muted)
                    .wrap(),
            )
            .child(forms::compact_secondary_button(
                "New project",
                false,
                |st: &mut AppState| st.open_new_project(),
                k,
            ));
        form = form.child(body);
    } else if harnesses.is_empty() {
        form = form
            .child(
                row().w_full().center().child(
                    text("No installed agent CLIs were found on PATH.")
                        .font(ty::ui_row())
                        .color(c.text_muted)
                        .wrap(),
                ),
            )
            .child(target_pickers(s, k, mobile, layer));
    } else {
        let current = if harnesses.contains(&harness) {
            harness
        } else {
            harnesses[0]
        };
        let can_send = !s.shell.launch_prompt.text.trim().is_empty() && !s.shell.launch_pending;
        let placeholder = format!("What should {} work on?", harness_label(current.as_str()));
        // Vue `IntegratedComposer.vue:383`: `px-1 py-1 text-[15px] leading-6 min-h-6`.
        let editor = TextArea::new(&s.shell.launch_prompt)
            .plain()
            .placeholder(placeholder.clone())
            .label(placeholder)
            .width(None)
            .auto_grow(1, 7)
            .on_edit(|st: &mut AppState| &mut st.shell.launch_prompt)
            .on_submit(|st: &mut AppState, _| st.launch_from_hero())
            .build(ds::kit::hero_composer_kit())
            .key("hero-input")
            .px(4.0)
            .py(4.0)
            .grow(1.0)
            .min_w(0.0)
            .self_center();

        let mut send = round_icon_button("hero-send", &icons::ARROW_UP, "Send message", true, can_send);
        if can_send {
            send = send.on_press_tx(|st: &mut AppState, tx| {
                tx.instant();
                st.launch_from_hero();
            });
        }

        let card = row()
            .key("hero-card")
            .w_full()
            .padding(if mobile { 6.0 } else { 8.0 })
            .gap(if mobile { 4.0 } else { 6.0 })
            .items_end()
            .radius(r::HERO)
            .fill(c.composer_bg)
            .border(1.0, c.border_subtle)
            .shadow(1.0, 3.0, Color::BLACK.alpha(0.35))
            .child(round_icon_button(
                "hero-attach",
                &icons::PAPERCLIP,
                "Attach files",
                false,
                true,
            ))
            .child(editor)
            .child(send);

        form = form
            .child(col().w_full().pb(14.0).child(harness_fan(current, &harnesses)))
            .child(card)
            .children(s.shell.launch_error.clone().map(|err| {
                text(err)
                    .font(ty::caption())
                    .color(c.danger)
                    .pt(8.0)
                    .wrap()
            }))
            .child(target_pickers(s, k, mobile, layer));
    }

    let mut pane = col()
        .key("hero-launch")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface);
    if mobile {
        pane = pane.child(
            row()
                .w_full()
                .px(12.0)
                .pt(6.0)
                .gap(8.0)
                .center_y()
                .child(super::mobile_back_btn())
                .child(
                    text("New conversation")
                        .font(ty::context_header_mobile())
                        .color(c.primary)
                        .truncate(),
                )
                .child(spacer()),
        );
    }
    pane.child(
        col()
            .key("hero-scroll")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .min_h(if mobile { 0.0 } else { 420.0 })
                    .grow(1.0)
                    .center()
                    .pb(if mobile { 0.0 } else { 96.0 })
                    .child(form),
            ),
    )
}
