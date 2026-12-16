//! Settings › Harnesses: installed harnesses, the model catalogue and per-harness presets.

use patterm_protocol::harnesses::{HarnessId, HarnessStatus};
use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{ComboboxOption, Kit, Placement, TextInput};

use super::{
    Fit, HEADING_W, dialog_footer, dialog_width, error_line, field, harness_picker, settings_item,
    settings_list, settings_section, subtle_badge,
};
use crate::components::{self, forms};
use crate::ds::{self, icons, ty};
use crate::state::AppState;
use crate::state::settings::{CUSTOM_MODEL, SettingsConfirm, harness_label};

pub(super) fn harness_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let st = &s.settings;
    let installed: Vec<El> = st
        .harnesses
        .iter()
        .map(|h| {
            let (status, tone) = match h.status {
                HarnessStatus::Available => ("Available", c.success),
                HarnessStatus::Missing => ("Not found", c.text_muted),
                HarnessStatus::Broken => ("Won't run", c.danger),
            };
            let title = row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(icon(icons::harness_icon(h.harness.as_str()), 14.0).color(c.text_soft))
                .child(super::item_title(harness_label(h.harness).to_owned()))
                .children(h.version.clone().map(|v| {
                    text(v)
                        .font(ty::mono_xs())
                        .color(c.text_muted)
                        .single_line()
                }));
            let status_el = row()
                .gap(6.0)
                .center_y()
                .child(el().w(6.0).h(6.0).radius(3.0).fill(tone))
                .child(
                    text(status)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                );
            settings_item(
                format!("settings-harness-{}", h.harness.as_str()),
                title,
                Some(if h.executable_path.is_empty() {
                    "Not on PATH".into()
                } else {
                    h.executable_path.clone()
                }),
                Vec::new(),
                Some(status_el),
                fit,
            )
        })
        .collect();

    let mut out = vec![settings_section(
        "installed",
        "Installed",
        Some("Found by scanning PATH when Patterm starts."),
        None,
        settings_list("harnesses", installed, "No harnesses found yet."),
        fit,
    )];

    for harness in HarnessId::ALL {
        let default_id = st.presets.default_preset_id_by_harness.get(harness);
        let items: Vec<El> = st
            .presets
            .presets
            .iter()
            .filter(|p| p.harness == harness)
            .map(|p| {
                let is_default = default_id == Some(p.id.as_str());
                let title = row()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(super::item_title(p.name.clone()))
                    .children(is_default.then(|| subtle_badge("Default", k)));
                let meta = st.preset_summary(p);
                let name = p.name.clone();
                let (edit_id, def_id, del_id) = (p.id.clone(), p.id.clone(), p.id.clone());
                let mut actions = vec![forms::xs_ghost_button(
                    "Edit",
                    move |st: &mut AppState| st.settings_edit_preset(&edit_id),
                    k,
                )];
                if !is_default {
                    actions.push(forms::xs_ghost_button(
                        "Make default",
                        move |st: &mut AppState| st.settings_make_default_preset(&def_id),
                        k,
                    ));
                }
                actions.push(forms::xs_ghost_danger_button(
                    "Delete",
                    move |st: &mut AppState| {
                        st.settings_ask(SettingsConfirm::DeletePreset {
                            id: del_id.clone(),
                            name: name.clone(),
                        })
                    },
                ));
                settings_item(
                    format!("settings-preset-{}", p.id),
                    title,
                    Some(meta),
                    actions,
                    None,
                    fit,
                )
            })
            .collect();
        let add = forms::xs_secondary_button(
            "Add profile",
            false,
            move |st: &mut AppState| st.settings_add_preset(harness),
            k,
        )
        .key(format!("settings-preset-add-{}", harness.as_str()));
        out.push(harness_section(s, harness, Some(add), items, fit));
    }
    out
}

fn harness_section(
    s: &AppState,
    harness: HarnessId,
    action: Option<El>,
    items: Vec<El>,
    fit: Fit,
) -> El {
    let c = ds::c();
    let info = s.settings.harness_status_line(harness);
    let mut description = col().min_w(0.0).gap(2.0).child(
        text(info.text)
            .key(format!("settings-harness-info-{}", harness.as_str()))
            .font(ty::caption())
            .color(if info.warning {
                c.warning
            } else {
                c.text_muted
            })
            .wrap(),
    );
    if let Some(error) = s.settings.harness_catalog_error(harness) {
        description = description.child(
            text(error)
                .key(format!(
                    "settings-harness-catalog-error-{}",
                    harness.as_str()
                ))
                .font(ty::caption())
                .color(c.warning)
                .wrap(),
        );
    }
    let heading = col()
        .min_w(0.0)
        .gap(4.0)
        .child(
            row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(icon(icons::harness_icon(harness.as_str()), 14.0).color(c.text_soft))
                .child(
                    text(harness_label(harness).to_owned())
                        .font(ty::tool_row_medium())
                        .color(c.primary)
                        .wrap(),
                ),
        )
        .child(description)
        .children(action.map(|a| row().pt(8.0).gap(8.0).child(a)));
    let empty = format!(
        "No profiles. {} launches with its own model.",
        harness_label(harness)
    );
    let content = settings_list(&format!("presets-{}", harness.as_str()), items, &empty);
    if fit.wide {
        row()
            .key(format!("settings-section-{}", harness.as_str()))
            .w_full()
            .py(28.0)
            .gap(32.0)
            .items_start()
            .child(heading.w(HEADING_W))
            .child(content.grow(1.0).min_w(0.0))
    } else {
        col()
            .key(format!("settings-section-{}", harness.as_str()))
            .w_full()
            .py(24.0)
            .gap(16.0)
            .child(heading.w_full())
            .child(content.w_full())
    }
}

pub(super) fn preset_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(ed) = s.settings.preset_editor.as_ref() else {
        return;
    };
    let harness = ed.harness;
    let catalog_model = (ed.model_choice != CUSTOM_MODEL && !ed.model_choice.is_empty())
        .then_some(ed.model_choice.as_str());
    let model_options = s.settings.model_choices(harness);
    let mut picker_layer = Vec::new();
    let choose_model =
        |st: &mut AppState, value: &str, _: &mut Tx| st.settings_preset_model_chosen(value);
    let model_select = if mobile {
        components::searchable_select_mobile(
            "preset-model-select",
            &ed.model_combo,
            &model_options,
            |st: &mut AppState| {
                &mut st
                    .settings
                    .preset_editor
                    .as_mut()
                    .expect("preset editor")
                    .model_combo
            },
            Some(ed.model_choice.as_str()),
            "Model",
            "Search models…",
            300.0,
            Placement::BottomStart,
            None,
            None,
            choose_model,
            k,
            &mut picker_layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::searchable_select(
            "preset-model-select",
            &ed.model_combo,
            &model_options,
            |st: &mut AppState| {
                &mut st
                    .settings
                    .preset_editor
                    .as_mut()
                    .expect("preset editor")
                    .model_combo
            },
            Some(ed.model_choice.as_str()),
            "Model",
            "Search models…",
            360.0,
            Placement::BottomStart,
            None,
            None,
            choose_model,
            k,
            &mut picker_layer,
        )
    };

    let levels = s.settings.reasoning_levels(harness, catalog_model);
    let mut reasoning_options = vec![ComboboxOption::new("", "Model default")];
    reasoning_options.extend(
        levels
            .iter()
            .map(|level| ComboboxOption::new(level.clone(), level.clone())),
    );
    if !ed.reasoning.is_empty() && !levels.contains(&ed.reasoning) {
        reasoning_options.push(ComboboxOption::new(
            ed.reasoning.clone(),
            ed.reasoning.clone(),
        ));
    }
    let choose_reasoning =
        |st: &mut AppState, value: &str, _: &mut Tx| st.settings_preset_reasoning_chosen(value);
    let reasoning_select = if mobile {
        components::searchable_select_mobile(
            "preset-reasoning-select",
            &ed.reasoning_combo,
            &reasoning_options,
            |st: &mut AppState| {
                &mut st
                    .settings
                    .preset_editor
                    .as_mut()
                    .expect("preset editor")
                    .reasoning_combo
            },
            Some(ed.reasoning.as_str()),
            "Reasoning",
            "Search levels…",
            300.0,
            Placement::BottomStart,
            None,
            None,
            choose_reasoning,
            k,
            &mut picker_layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::searchable_select(
            "preset-reasoning-select",
            &ed.reasoning_combo,
            &reasoning_options,
            |st: &mut AppState| {
                &mut st
                    .settings
                    .preset_editor
                    .as_mut()
                    .expect("preset editor")
                    .reasoning_combo
            },
            Some(ed.reasoning.as_str()),
            "Reasoning",
            "Search levels…",
            360.0,
            Placement::BottomStart,
            None,
            None,
            choose_reasoning,
            k,
            &mut picker_layer,
        )
    };

    let mut speed_options = vec![
        ComboboxOption::new("", "Harness default"),
        ComboboxOption::new("default", "Standard"),
    ];
    let tiers = s.settings.service_tiers_for(harness, catalog_model);
    speed_options.extend(
        tiers
            .iter()
            .map(|tier| ComboboxOption::new(tier.id.clone(), tier.label.clone())),
    );
    if !ed.service_tier.is_empty()
        && ed.service_tier != "default"
        && !tiers.iter().any(|tier| tier.id == ed.service_tier)
    {
        speed_options.push(ComboboxOption::new(
            ed.service_tier.clone(),
            ed.service_tier.clone(),
        ));
    }
    let choose_speed =
        |st: &mut AppState, value: &str, _: &mut Tx| st.settings_preset_service_tier_chosen(value);
    let speed_select = if mobile {
        components::searchable_select_mobile(
            "preset-speed-select",
            &ed.service_tier_combo,
            &speed_options,
            |st: &mut AppState| {
                &mut st
                    .settings
                    .preset_editor
                    .as_mut()
                    .expect("preset editor")
                    .service_tier_combo
            },
            Some(ed.service_tier.as_str()),
            "Speed",
            "Search speeds…",
            300.0,
            Placement::BottomStart,
            None,
            None,
            choose_speed,
            k,
            &mut picker_layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::searchable_select(
            "preset-speed-select",
            &ed.service_tier_combo,
            &speed_options,
            |st: &mut AppState| {
                &mut st
                    .settings
                    .preset_editor
                    .as_mut()
                    .expect("preset editor")
                    .service_tier_combo
            },
            Some(ed.service_tier.as_str()),
            "Speed",
            "Search speeds…",
            360.0,
            Placement::BottomStart,
            None,
            None,
            choose_speed,
            k,
            &mut picker_layer,
        )
    };

    let mut body = col().key("preset-editor").w_full().gap(14.0);
    if ed.id.is_none() {
        body = body.child(field(
            "Harness",
            harness_picker(ed.harness, |st, h| st.settings_preset_harness_chosen(h), k),
        ));
    }
    body = body
        .child(field(
            "Name",
            TextInput::new(&ed.name)
                .placeholder("smartypants")
                .label("Preset name")
                .width(None)
                .height(32.0)
                .autofocus()
                .on_edit(|st: &mut AppState| {
                    &mut st
                        .settings
                        .preset_editor
                        .as_mut()
                        .expect("preset editor")
                        .name
                })
                .on_submit(|st: &mut AppState, _| st.settings_apply_preset_editor())
                .build(k),
        ))
        .child(field("Model", model_select));
    if ed.model_choice == CUSTOM_MODEL {
        body = body.child(field(
            "Custom ID",
            TextInput::new(&ed.custom_model)
                .placeholder("claude-opus-4-8")
                .label("Custom model ID")
                .width(None)
                .height(32.0)
                .on_edit(|st: &mut AppState| {
                    &mut st
                        .settings
                        .preset_editor
                        .as_mut()
                        .expect("preset editor")
                        .custom_model
                })
                .on_submit(|st: &mut AppState, _| st.settings_apply_preset_editor())
                .build(k)
                .key("preset-custom-model"),
        ));
    }
    if catalog_model.is_some() {
        body = body.child(field("Reasoning", reasoning_select));
    }
    if s.settings.harness_supports_service_tier(harness) {
        body = body.child(field("Speed", speed_select));
    }
    body = body
        .child(
            forms::checkbox(
                ed.make_default,
                format!("Default for {}", harness_label(ed.harness)),
                None,
                |st: &mut AppState| {
                    if let Some(ed) = st.settings.preset_editor.as_mut() {
                        ed.make_default = !ed.make_default;
                    }
                },
                k,
            )
            .key("preset-make-default"),
        )
        .children(error_line(&ed.error));
    let title = if ed.id.is_some() {
        format!("Edit {}", ed.name.text.trim())
    } else {
        format!("Add {} profile", harness_label(ed.harness))
    };
    let title = match ed.pin.host.as_deref() {
        Some(host) => format!("{title} on {host}"),
        None => title,
    };
    components::modal_dialog(
        "preset-dialog",
        title,
        Some("Agents started with this profile use these settings.".into()),
        true,
        dialog_width(mobile),
        body,
        Some(dialog_footer(
            |st| st.settings_close_preset_editor(),
            if ed.id.is_some() {
                "Save"
            } else {
                "Add profile"
            },
            |st| st.settings_apply_preset_editor(),
            k,
        )),
        |st: &mut AppState| st.settings_close_preset_editor(),
        k,
        layer,
    );
    layer.extend(picker_layer);
}
