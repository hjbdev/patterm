//! `NewConversation.vue` hero launcher (Penpot Page 05 §4): the `HarnessFan` above a
//! `rounded-[26px]` hero composer card, with `LaunchTargetPickers` (profile · model · thinking · project ·
//! worktree) centred beneath it, separated by `·` at 50%.

use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::sandboxes::SessionPlacement;
use rune::{Color, El, PillStyle, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement, TextArea};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::palette::harness_label;

/// `max-w-[40rem]` hero form.
pub const HERO_MAX_W: f32 = 640.0;
/// HarnessFan tile sizes (`HarnessFan.vue`: `ITEM = 40`, `CURRENT = 52`).
const FAN_ITEM: f32 = 40.0;
const FAN_CURRENT: f32 = 52.0;

/// `.item::after`: the harness's name floating `top: -14px` over its tile, out of flow so the
/// fan stays 52px tall. The current one shows (in the foreground once there is a choice);
/// a sibling's shows while it is hovered or focused.
fn fan_name(harness: HarnessId, current: bool, open: bool) -> El {
    let c = ds::c();
    let label = text(harness_label(harness.as_str()))
        .font(ty::host_badge())
        .color(if current && open {
            c.primary
        } else {
            c.text_muted
        })
        .single_line()
        .a11y_hidden();
    let label = if current {
        label
    } else {
        label.group_opacity(0.0, 1.0)
    };
    row()
        .key(format!("hero-fan-name-{}", harness.as_str()))
        .pin(Some(-40.0), Some(-14.0), Some(-40.0), None)
        .h(15.0)
        .center()
        .child(label)
}

fn fan_item(harness: HarnessId, current: bool, open: bool) -> El {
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
            .children(open.then(|| fan_name(harness, true, open)))
            .child(icon(glyph, 40.0).color(c.primary)
                .key(format!("hero-selected-{}", harness.as_str()))
                .animated_changes().matched(format!("launch-{}", harness.as_str()))
                .matched_motion(crate::motion::INDICATOR));
    }
    col()
        .key(format!("hero-fan-{}", harness.as_str()))
        .w(FAN_ITEM)
        .h(FAN_CURRENT)
        .center()
        .hover_group()
        .child(fan_name(harness, false, open))
        .child(
            row()
                .role("button")
                .focusable(true)
                .label(format!("Use {}", harness_label(harness.as_str())))
                .w(36.0)
                .h(36.0)
                .radius(r::MD)
                .center()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.muted)
                .press_fill(c.muted)
                .press_scale(0.94)
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.animated();
                    st.choose_launch_harness(harness);
                })
                .child(
                    icon(glyph, 20.0)
                        .key(format!("hero-choice-{}", harness.as_str()))
                        .animated_changes().matched(format!("launch-{}", harness.as_str()))
                        .matched_motion(crate::motion::INDICATOR)
                        .color(c.text_muted.alpha(0.70))
                        .group_color(c.primary),
                ),
        )
}

/// `HarnessFan.vue`: the chosen CLI's 52px tile centred, siblings 40px wide at 70% either side,
/// and the hovered or chosen name floating above without adding to the fan's 52px height.
fn harness_fan(current: HarnessId, harnesses: &[HarnessId]) -> El {
    let index = harnesses.iter().position(|h| *h == current).unwrap_or(0);
    let open = harnesses.len() > 1;
    let before = harnesses[..index].iter().map(|h| fan_item(*h, false, open));
    let after = harnesses[index + 1..]
        .iter()
        .map(|h| fan_item(*h, false, open));
    // Both wings take the wider side's width so the current tile lands exactly centred.
    let wing = index.max(harnesses.len().saturating_sub(index + 1)) as f32 * FAN_ITEM;
    col().key("hero-fan").w_full().items_center().child(
        row()
            .h(FAN_CURRENT)
            .center_y()
            .child(row().w(wing).justify_end().children(before))
            .child(fan_item(current, true, open))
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
            if enabled {
                c.primary
            } else {
                c.primary.alpha(0.50)
            },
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

/// A `LaunchTargetPickers` / `IntegratedControlPicker` ghost trigger: `h-8 max-w-56 gap-1.5
/// px-2 text-xs font-medium text-muted-foreground hover:text-foreground`, its leading glyph and
/// a `ChevronsUpDown` at 60%.
fn picker_trigger(label: String, lead: Option<El>, badge: Option<El>, open: bool) -> El {
    let c = ds::c();
    row()
        .role("button")
        .focusable(true)
        .label(label.clone())
        .animated_changes()
        .motion(crate::motion::ACCORDION)
        .h(sz::BTN_SM)
        .min_w(0.0)
        .max_w(224.0)
        .px(8.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .hover_group()
        .fill(if open { c.muted } else { Color::TRANSPARENT })
        .hover_fill(c.muted)
        .press_fill(c.muted)
        .children(lead)
        .child(
            crate::motion::reveal(text(label.clone()).key(format!("choice-{label}")), 0.0)
                .font(ty::compact())
                .color(if open { c.primary } else { c.text_muted })
                .group_color(c.primary)
                .min_w(0.0)
                .truncate(),
        )
        .children(badge)
        .child(icon(&icons::CHEVRONS_UP_DOWN, 12.0).color(c.text_muted.alpha(0.60)))
}

/// The `·` between target pickers (`NewConversation.vue` meta row).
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

    let harness = s.shell.launch_harness;
    let presets = s.launch_profiles(harness);
    let current = s.shell.launch_preset.min(presets.len() - 1);
    if presets.len() > 1 {
        let options: Vec<ComboboxOption> = presets
            .iter()
            .enumerate()
            .map(|(i, profile)| {
                ComboboxOption::new(i.to_string(), profile.name.clone())
                    .detail(s.launch_summary(profile))
            })
            .collect();
        let label = presets[current].name.clone();
        let open = s.nav.launcher.preset_combo.is_open();
        let choose = |st: &mut AppState, v: &str, _: &mut rune::Tx| {
            st.nav.launcher.overrides = None;
            st.shell.launch_preset = v.parse().unwrap_or(0);
        };
        items.push(if mobile {
            components::searchable_select_mobile(
                "hero-profile",
                &s.nav.launcher.preset_combo,
                &options,
                |st: &mut AppState| &mut st.nav.launcher.preset_combo,
                Some(&current.to_string()),
                "Profile",
                "Search profiles…",
                menu_w,
                Placement::Bottom,
                Some(picker_trigger(label, None, None, open)),
                None,
                choose,
                k,
                layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::searchable_select(
                "hero-profile",
                &s.nav.launcher.preset_combo,
                &options,
                |st: &mut AppState| &mut st.nav.launcher.preset_combo,
                Some(&current.to_string()),
                "Profile",
                "Search profiles…",
                menu_w,
                Placement::Bottom,
                Some(picker_trigger(label, None, None, open)),
                None,
                choose,
                k,
                layer,
            )
        });
    }

    // Keep the profile's model selectable even if it is a custom ID outside the catalogue.
    let profile = &presets[current];
    let selection = s.launch_selection();
    let model = selection.model.as_deref();
    let launcher = &s.nav.launcher;
    let mut options = Vec::new();
    if profile.model.is_none() {
        options.push(ComboboxOption::new("", "Default model"));
    }
    for entry in s.launch_models_for(harness) {
        let mut option = ComboboxOption::new(&entry.id, &entry.label);
        if let Some(provider) = &entry.provider {
            option = option.detail(provider);
        }
        options.push(option);
    }
    for id in profile.model.iter().chain(selection.model.iter()) {
        if !options.iter().any(|o| &o.id == id) {
            options.push(ComboboxOption::new(id, id));
        }
    }
    let label = model.map_or_else(|| "Default model".into(), |_| s.launch_model_display(harness, model));
    let choose_model = |st: &mut AppState, id: &str, _: &mut rune::Tx| st.choose_launch_model(id);
    items.push(if mobile {
        components::searchable_select_mobile(
            "hero-model",
            &launcher.model_combo,
            &options,
            |st: &mut AppState| &mut st.nav.launcher.model_combo,
            Some(model.unwrap_or_default()),
            "Model",
            "Search models…",
            menu_w,
            Placement::Bottom,
            Some(picker_trigger(label, None, None, launcher.model_combo.is_open())),
            None,
            choose_model,
            k,
            layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::searchable_select(
            "hero-model",
            &launcher.model_combo,
            &options,
            |st: &mut AppState| &mut st.nav.launcher.model_combo,
            Some(model.unwrap_or_default()),
            "Model",
            "Search models…",
            menu_w,
            Placement::Bottom,
            Some(picker_trigger(label, None, None, launcher.model_combo.is_open())),
            None,
            choose_model,
            k,
            layer,
        )
    });

    if let Some(id) = model {
        let mut levels = s.launch_reasoning_levels(harness, Some(id));
        if let Some(level) = &selection.reasoning && !levels.contains(level) {
            levels.push(level.clone());
        }
        if !levels.is_empty() {
            let current = selection.reasoning.as_deref().unwrap_or_default();
            let mut options = vec![ComboboxOption::new("", "Default thinking")];
            let mut label = "Default thinking".to_owned();
            for level in levels {
                let mut name = level.clone();
                if let Some(first) = name.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                if level == current {
                    label.clone_from(&name);
                }
                options.push(ComboboxOption::new(level, name));
            }
            let choose_thinking =
                |st: &mut AppState, level: &str, _: &mut rune::Tx| st.choose_launch_reasoning(level);
            items.push(if mobile {
                components::searchable_select_mobile(
                    "hero-thinking",
                    &launcher.reasoning_combo,
                    &options,
                    |st: &mut AppState| &mut st.nav.launcher.reasoning_combo,
                    Some(current),
                    "Thinking",
                    "Search thinking levels…",
                    menu_w,
                    Placement::Bottom,
                    Some(picker_trigger(label, None, None, launcher.reasoning_combo.is_open())),
                    None,
                    choose_thinking,
                    k,
                    layer,
                    s.sheet_bottom_inset(),
                )
            } else {
                components::searchable_select(
                    "hero-thinking",
                    &launcher.reasoning_combo,
                    &options,
                    |st: &mut AppState| &mut st.nav.launcher.reasoning_combo,
                    Some(current),
                    "Thinking",
                    "Search thinking levels…",
                    menu_w,
                    Placement::Bottom,
                    Some(picker_trigger(label, None, None, launcher.reasoning_combo.is_open())),
                    None,
                    choose_thinking,
                    k,
                    layer,
                )
            });
        }
    }

    // Target — the project and the machine it launches on (`LaunchTargetPickers`), leading
    // with its logo and showing the paired host badge. One local target hides the picker.
    let targets = s.all_launch_targets();
    let active = s.active_project();
    let show_target = active.is_some()
        && (s.projects.len() > 1
            || targets.len() > 1
            || s.launch_target_host().is_some());
    if show_target && let Some(project) = active {
        let options: Vec<ComboboxOption> = targets
            .iter()
            .filter_map(|target| {
                let owner = s.projects.iter().find(|p| p.id == target.project_id)?;
                let detail = match &target.host {
                    Some(host) => format!("on {host}"),
                    None => "This computer".into(),
                };
                Some(
                    ComboboxOption::new(
                        target.target_project_id.clone(),
                        s.display_project_name(owner).to_owned(),
                    )
                    .detail(detail),
                )
            })
            .collect();
        let current_id = s.selected_launch_target_id().unwrap_or_default();
        let host = s.launch_target_host();
        let open = s.nav.launcher.project_combo.is_open();
        let trigger = picker_trigger(
            s.display_project_name(project).to_owned(),
            Some(components::project_logo(s, project, 13.0)),
            host.as_deref().map(components::host_badge),
            open,
        );
        let choose_target = |st: &mut AppState, id: &str, tx: &mut rune::Tx| {
            tx.instant();
            st.choose_launch_target(id);
        };
        items.push(if mobile {
            components::searchable_select_mobile(
                "hero-project",
                &s.nav.launcher.project_combo,
                &options,
                |st: &mut AppState| &mut st.nav.launcher.project_combo,
                Some(current_id.as_str()),
                "Project",
                "Search launch targets…",
                menu_w,
                Placement::Bottom,
                Some(trigger),
                None,
                choose_target,
                k,
                layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::searchable_select(
                "hero-project",
                &s.nav.launcher.project_combo,
                &options,
                |st: &mut AppState| &mut st.nav.launcher.project_combo,
                Some(current_id.as_str()),
                "Project",
                "Search launch targets…",
                menu_w,
                Placement::Bottom,
                Some(trigger),
                None,
                choose_target,
                k,
                layer,
            )
        });
    }

    // Worktree — "Project checkout" or one of the target host's worktrees.
    let worktrees = s.launch_worktrees();
    if !worktrees.is_empty() {
        let mut options = vec![ComboboxOption::new("", "Project checkout")];
        options.extend(
            worktrees.iter().map(|w| {
                ComboboxOption::new(w.id.clone(), w.branch.clone()).detail(w.path.clone())
            }),
        );
        let current = s.shell.launch_worktree.clone().unwrap_or_default();
        let label = worktrees
            .iter()
            .find(|w| w.id == current)
            .map(|w| w.branch.rsplit('/').next().unwrap_or(&w.branch).to_owned())
            .unwrap_or_else(|| "Project checkout".into());
        let open = s.nav.launcher.worktree_combo.is_open();
        let c = ds::c();
        let trigger = picker_trigger(
            label,
            Some(icon(&icons::GIT_BRANCH, 12.0).color(c.text_muted)),
            None,
            open,
        );
        let choose_worktree = |st: &mut AppState, v: &str, _: &mut rune::Tx| {
            st.shell.launch_worktree = (!v.is_empty()).then(|| v.to_owned());
            st.sandboxes.clear_eligibility();
            st.ensure_launch_sandbox_eligibility();
        };
        items.push(if mobile {
            components::searchable_select_mobile(
                "hero-worktree",
                &s.nav.launcher.worktree_combo,
                &options,
                |st: &mut AppState| &mut st.nav.launcher.worktree_combo,
                Some(current.as_str()),
                "Worktree",
                "Search worktrees…",
                menu_w,
                Placement::Bottom,
                Some(trigger),
                None,
                choose_worktree,
                k,
                layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::searchable_select(
                "hero-worktree",
                &s.nav.launcher.worktree_combo,
                &options,
                |st: &mut AppState| &mut st.nav.launcher.worktree_combo,
                Some(current.as_str()),
                "Worktree",
                "Search worktrees…",
                menu_w,
                Placement::Bottom,
                Some(trigger),
                None,
                choose_worktree,
                k,
                layer,
            )
        });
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
                row()
                    .key(format!("hero-picker-slot-{i}"))
                    .gap(2.0)
                    .center_y()
                    .child(dot_separator())
                    .child(item)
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
        // `max-w-[40rem] px-4 pb-4 pt-6 sm:pt-4`.
        .px(16.0)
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
        let none = match s.launch_target_host() {
            Some(host) => format!("No agent CLIs found on {host}."),
            None => "No installed agent CLIs were found on PATH.".into(),
        };
        form = form
            .child(
                row().w_full().center().child(
                    text(none)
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
        let sandbox_block = s.launch_sandbox_block_reason();
        let can_send = !s.shell.launch_prompt.text.trim().is_empty()
            && !s.shell.launch_pending
            && s.attachments_block_send().is_none()
            && sandbox_block.is_none();
        let placeholder = format!("What should {} work on?", harness_label(current.as_str()));
        let (mention_bg, mention_fg) = (c.mention_bg, c.mention_fg);
        let pills = s.pill_styles(&s.shell.launch_prompt);
        // Vue `IntegratedComposer.vue:383`: `px-1 py-1 text-[15px] leading-6 min-h-6`.
        let editor = TextArea::new(&s.shell.launch_prompt)
            .plain()
            .placeholder(placeholder.clone())
            .label(placeholder)
            .width(None)
            .auto_grow(1, 7)
            .pill_style(move |token| {
                pills.get(token).copied().unwrap_or_else(|| {
                    PillStyle::new().bg(mention_bg).fg(mention_fg).radius(r::MD).pad_x(6.0).margin_x(1.0)
                })
            })
            .on_edit(|st: &mut AppState| &mut st.shell.launch_prompt)
            // `@` offers agents, bots, processes and presets here too (`NewConversation.vue`).
            .on_change(|st: &mut AppState, _| st.on_composer_changed())
            .on_input_selection(|st: &mut AppState, _| st.on_composer_changed())
            .on_key_preview(|st: &mut AppState, ev, _| st.handle_composer_mention_key(ev))
            .on_submit(|st: &mut AppState, _| st.launch_from_hero())
            .on_input_paste(|st: &mut AppState, content, _| {
                if st.mcp_intercept_callback_paste(content.text()) {
                    return true;
                }
                !st.shell.launch_pending && st.paste_attachments(content)
            })
            .build(ds::kit::hero_composer_kit())
            .key("hero-input")
            .px(4.0)
            .py(4.0)
            .grow(1.0)
            .min_w(0.0)
            .self_center();

        let mut send = round_icon_button(
            "hero-send",
            &icons::ARROW_UP,
            "Send message",
            true,
            can_send,
        );
        if can_send {
            send = send.on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.launch_from_hero();
            });
        }

        let card = row()
            .key("hero-card")
            .w_full()
            // `flex items-end gap-1.5 p-2` at every width.
            .padding(8.0)
            .gap(6.0)
            .items_end()
            .radius(r::HERO)
            .fill(c.composer_bg)
            .border(1.0, c.border_subtle)
            .shadow(1.0, 3.0, Color::BLACK.alpha(0.35))
            .child(
                round_icon_button(
                    "hero-attach",
                    &icons::PAPERCLIP,
                    "Attach files",
                    false,
                    !s.shell.launch_pending,
                )
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    if !st.shell.launch_pending {
                        st.pick_attachments(tx);
                    }
                }),
            )
            .child(editor)
            .child(send);

        let composer = col()
            .key("hero-composer")
            .w_full()
            .min_w(0.0)
            .children(
                (!s.composer_files().is_empty()).then(|| super::composer::attachment_strip(s)),
            )
            .children(
                s.attachments_block_send()
                    .map(|why| text(why).color(c.danger).wrap()),
            )
            // The `@` menu anchors here, spanning the card (`inset-x-2 bottom-full mb-2`).
            .child(el().key("hero-composer-anchor").w_full().h(0.0).px(8.0).a11y_hidden())
            .child(card)
            .on_drop_file_handles(|st: &mut AppState, files, _| st.drop_attachments(files))
            .accepts_drag(|st: &AppState, _| st.composer_takes_attachments());

        form = form
            // `pb-3.5` under the fan; the floating name sits in the form's top padding.
            .child(
                col()
                    .w_full()
                    .pb(14.0)
                    .child(harness_fan(current, &harnesses)),
            )
            .child(composer)
            .children(s.launch_shows_run_on().then(|| run_on_bar(s, k, sandbox_block.as_deref())))
            .children(
                s.shell
                    .launch_error
                    .clone()
                    .map(|err| text(err).font(ty::caption()).color(c.danger).pt(8.0).wrap()),
            )
            .child(target_pickers(s, k, mobile, layer));
        super::composer::mount_mention_popup(
            s,
            "hero-mentions",
            "hero-composer-anchor",
            HERO_MAX_W - 2.0 * 16.0 - 2.0 * 8.0,
            mobile,
            k,
            layer,
        );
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

/// "Run on" (`Local` / `New sandbox`) selector shown below the hero composer when
/// Experimental › Sandboxes is opted in on the selected launch target's host.
fn run_on_bar(s: &AppState, k: &Kit, block_reason: Option<&str>) -> El {
    let c = ds::c();
    let placement = s.resolved_launch_placement();
    let idx = match placement {
        SessionPlacement::Local => 0,
        SessionPlacement::Sandbox => 1,
    };
    let selector = forms::segmented(
        &["Local", "New sandbox"],
        Some(&[None, Some(&icons::CUBE)]),
        Some(idx),
        "Run on",
        |st: &mut AppState, i, _| {
            st.choose_launch_placement(if i == 1 {
                SessionPlacement::Sandbox
            } else {
                SessionPlacement::Local
            });
        },
        k,
    )
    .key("hero-run-on");

    let needs_settings = block_reason.is_some_and(|r| r.contains("Settings"));
    let mut bar = col()
        .key("hero-run-on-wrap")
        .w_full()
        .pt(12.0)
        .gap(6.0)
        .items_center()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(
                    text("Run on")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(selector),
        );

    if let Some(reason) = block_reason {
        let mut alert = row()
            .key("hero-run-on-block")
            .max_w(HERO_MAX_W - 32.0)
            .gap(8.0)
            .center()
            .flex_wrap()
            .child(
                text(reason.to_owned())
                    .role("alert")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        if needs_settings {
            alert = alert.child(
                forms::xs_ghost_button(
                    "Open Sandboxes settings",
                    |st: &mut AppState| st.open_sandbox_settings_for_launch_target(),
                    k,
                )
                .key("hero-run-on-open-settings"),
            );
        }
        bar = bar.child(alert);
    } else if let Some(hint) = s.launch_sandbox_ready_hint() {
        bar = bar.child(
            text(hint)
                .key("hero-run-on-hint")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    bar
}
