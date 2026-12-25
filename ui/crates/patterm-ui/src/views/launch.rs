//! New Agent launch dialog, New Project dialog, and Close Confirmation modal — all built
//! on our shared `components::modal` (`rune_kit::Dialog`), `components::forms`
//! (`SegmentedControl`, `Checkbox`, `Button`), and `components::searchable_select` (`Combobox`).

use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::sandboxes::SessionPlacement;
use rune::{El, col, row, text};
use rune_kit::{ComboboxOption, Kit, Placement, TextArea, TextInput};

use crate::components::{self, forms};
use crate::ds::ty;
use crate::state::{AppState, ConnState};
use crate::theme::{self, icons};

fn short_harness_label(harness: HarnessId) -> &'static str {
    match harness {
        HarnessId::Claude => "Claude",
        HarnessId::Codex => "Codex",
        HarnessId::OpenCode => "OpenCode",
        HarnessId::Agy => "Agy",
    }
}

/// Mounts the New Agent modal (`rune_kit::Dialog`) into `layer` when open.
pub fn mount_new_agent(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    if !s.shell.new_agent_open {
        return;
    }
    let c = theme::c();
    let available = s.launch_harnesses();
    let harness = s.shell.launch_harness;
    let presets = s.launch_profiles(harness);
    let project = s.active_project();
    let project_name = project
        .map(|p| s.display_project_name(p).to_owned())
        .unwrap_or_else(|| "No project".into());
    let target_id = s.selected_launch_target_id().unwrap_or_default();
    let target_options: Vec<ComboboxOption> = s
        .active_launch_targets()
        .into_iter()
        .map(|target| {
            let name = s
                .projects
                .iter()
                .find(|p| p.id == target.project_id)
                .map(|owner| s.display_project_name(owner).to_owned())
                .unwrap_or_else(|| project_name.clone());
            let machine = target
                .host
                .clone()
                .unwrap_or_else(|| "This computer".into());
            ComboboxOption::new(
                target.target_project_id,
                format!("{name} · {machine}"),
            )
            .detail(match &target.host {
                Some(host) => format!("on {host}"),
                None => "This computer".into(),
            })
        })
        .collect();
    let choose_target = |st: &mut AppState, value: &str, _: &mut rune::Tx| {
        st.choose_launch_target(value);
    };

    let harness_labels: Vec<&str> = available
        .iter()
        .map(|h| short_harness_label(*h))
        .collect();
    let harness_icons: Vec<Option<&'static rune::Icon>> = available
        .iter()
        .map(|h| Some(icons::harness_icon(h.as_str())))
        .collect();
    let harness_idx = available.iter().position(|h| *h == harness);

    let harness_ctrl = forms::segmented(
        &harness_labels,
        Some(&harness_icons),
        harness_idx,
        "Harness",
        |st: &mut AppState, i, _| {
            if let Some(&h) = st.launch_harnesses().get(i) {
                st.choose_launch_harness(h);
            }
        },
        k,
    )
    .key("launch-harness-row");

    let preset_labels: Vec<&str> = presets
        .iter()
        .map(|profile| profile.name.as_str())
        .collect();
    let preset_ctrl = forms::segmented(
        &preset_labels,
        None,
        Some(s.shell.launch_preset.min(preset_labels.len().saturating_sub(1))),
        "Model preset",
        |st: &mut AppState, i, _| st.shell.launch_preset = i,
        k,
    )
    .key("launch-preset-row");

    let worktrees = s.launch_worktrees();
    let mut wt_options = vec![ComboboxOption::new("", "No worktree").detail("Project root")];
    wt_options.extend(
        worktrees
            .iter()
            .map(|w| ComboboxOption::new(w.id.clone(), w.branch.clone()).detail(w.path.clone())),
    );
    let current_wt = s.shell.launch_worktree.as_deref().unwrap_or("");
    let mut picker_layer = Vec::new();
    let target_picker = if mobile {
        components::searchable_select_mobile(
            "launch-target-picker",
            &s.shell.launch_target_combo,
            &target_options,
            |st: &mut AppState| &mut st.shell.launch_target_combo,
            Some(target_id.as_str()),
            "Target",
            "Search launch targets…",
            320.0,
            Placement::BottomStart,
            None,
            None,
            choose_target,
            k,
            &mut picker_layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::searchable_select(
            "launch-target-picker",
            &s.shell.launch_target_combo,
            &target_options,
            |st: &mut AppState| &mut st.shell.launch_target_combo,
            Some(target_id.as_str()),
            "Target",
            "Search launch targets…",
            460.0,
            Placement::BottomStart,
            None,
            None,
            choose_target,
            k,
            &mut picker_layer,
        )
    };
    let choose_worktree = |st: &mut AppState, val: &str, _: &mut rune::Tx| {
        st.shell.launch_worktree = (!val.is_empty()).then(|| val.to_owned());
        st.sandboxes.clear_eligibility();
        st.ensure_launch_sandbox_eligibility();
    };
    let wt_picker = if mobile {
        components::searchable_select_mobile(
            "launch-worktree-picker",
            &s.shell.launch_worktree_combo,
            &wt_options,
            |st: &mut AppState| &mut st.shell.launch_worktree_combo,
            Some(current_wt),
            "Worktree",
            "Search worktrees…",
            320.0,
            Placement::BottomStart,
            None,
            None,
            choose_worktree,
            k,
            &mut picker_layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::searchable_select(
            "launch-worktree-picker",
            &s.shell.launch_worktree_combo,
            &wt_options,
            |st: &mut AppState| &mut st.shell.launch_worktree_combo,
            Some(current_wt),
            "Worktree",
            "Search worktrees…",
            460.0,
            Placement::BottomStart,
            None,
            None,
            choose_worktree,
            k,
            &mut picker_layer,
        )
    };

    let show_run_on = s.launch_shows_run_on();
    let sandbox_block = s.launch_sandbox_block_reason();
    let run_on_field = show_run_on.then(|| {
        let placement = s.resolved_launch_placement();
        let idx = match placement {
            SessionPlacement::Local => 0,
            SessionPlacement::Sandbox => 1,
        };
        let ctrl = forms::segmented(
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
        .key("launch-run-on-row");
        let mut field = col()
            .key("launch-run-on")
            .w_full()
            .gap(6.0)
            .child(forms::field_label("Run on"))
            .child(ctrl);
        if let Some(reason) = sandbox_block.as_deref() {
            field = field.child(
                text(reason.to_owned())
                    .key("launch-run-on-block")
                    .role("alert")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        } else if let Some(hint) = s.launch_sandbox_ready_hint() {
            field = field.child(
                text(hint)
                    .key("launch-run-on-hint")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            );
        }
        field
    });

    let body = col()
        .key("launch-form")
        .w_full()
        .gap(12.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(forms::field_label("Target"))
                .child(target_picker),
        )
        .children(run_on_field)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(forms::field_label("Harness"))
                .child(if available.is_empty() { text("No harness available") } else { harness_ctrl }),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(forms::field_label("Model"))
                .children((!available.is_empty()).then_some(preset_ctrl)),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(forms::field_label("Worktree"))
                .child(wt_picker),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(forms::field_label("First message"))
                .child(
                    TextArea::new(&s.shell.launch_prompt)
                        .placeholder("What should the agent work on?")
                        .label("First message")
                        .width(None)
                        .auto_grow(2, 5)
                        .on_edit(|st: &mut AppState| &mut st.shell.launch_prompt)
                        .on_submit(|st: &mut AppState, _| st.launch_agent())
                        .build(k)
                        .key("launch-prompt"),
                ),
        )
        .children(s.shell.launch_error.clone().map(|err| {
            text(err)
                .font(ty::caption())
                .color(c.danger)
                .wrap()
        }));

    let footer = row()
        .gap(8.0)
        .center_y()
        .child(forms::secondary_button(
            "Cancel",
            false,
            |st: &mut AppState| st.close_new_agent(),
            k,
        ))
        .child(
            forms::primary_button(
                if s.shell.launch_pending {
                    "Launching…"
                } else if s.resolved_launch_placement() == SessionPlacement::Sandbox {
                    "Launch sandbox"
                } else {
                    "Launch"
                },
                s.shell.launch_pending || available.is_empty() || sandbox_block.is_some(),
                |st: &mut AppState| st.launch_agent(),
                k,
            )
            .key("launch-submit"),
        );

    let desc = if s.conn == ConnState::Demo {
        Some("Demo mode adds a local session, no network.".into())
    } else {
        None
    };

    components::modal_dialog(
        "new-agent-dialog",
        "New agent",
        desc,
        true,
        if mobile { 366.0 } else { 520.0 },
        body,
        Some(footer),
        |st: &mut AppState| st.close_new_agent(),
        k,
        layer,
    );
    layer.extend(picker_layer);
}

/// Mounts the New Project modal (`rune_kit::Dialog`) into `layer` when open.
pub fn mount_new_project(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    if !s.shell.new_project_open {
        return;
    }
    let c = theme::c();
    let desc = if s.conn == ConnState::Demo {
        "Demo mode registers the project locally."
    } else {
        "Register a folder on the server as a project."
    };

    let body = col()
        .key("project-form")
        .w_full()
        .gap(12.0)
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(forms::field_label("Path"))
                .child(
                    TextInput::new(&s.shell.project_path)
                        .placeholder("/path/to/repo")
                        .label("Project path")
                        .width(None)
                        .height(32.0)
                        .autofocus()
                        .on_edit(|st: &mut AppState| &mut st.shell.project_path)
                        .on_submit(|st: &mut AppState, _| st.create_project())
                        .build(k)
                        .key("project-path"),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(forms::field_label("Name (optional)"))
                .child(
                    TextInput::new(&s.shell.project_name)
                        .placeholder("Defaults to the folder name")
                        .label("Project name")
                        .width(None)
                        .height(32.0)
                        .on_edit(|st: &mut AppState| &mut st.shell.project_name)
                        .on_submit(|st: &mut AppState, _| st.create_project())
                        .build(k),
                ),
        )
        .child(forms::checkbox(
            s.shell.project_create_dir,
            "Create the folder when it is missing",
            None,
            |st: &mut AppState| st.shell.project_create_dir = !st.shell.project_create_dir,
            k,
        ))
        .children(s.shell.project_error.clone().map(|err| {
            text(err)
                .font(ty::caption())
                .color(c.danger)
                .wrap()
        }));

    let footer = row()
        .gap(8.0)
        .center_y()
        .child(forms::secondary_button(
            "Cancel",
            false,
            |st: &mut AppState| st.close_new_project(),
            k,
        ))
        .child(
            forms::primary_button(
                if s.shell.project_pending {
                    "Creating…"
                } else {
                    "Create project"
                },
                s.shell.project_pending,
                |st: &mut AppState| st.create_project(),
                k,
            )
            .key("project-submit"),
        );

    components::modal_dialog(
        "new-project-dialog",
        "New project",
        Some(desc.into()),
        true,
        if mobile { 366.0 } else { 480.0 },
        body,
        Some(footer),
        |st: &mut AppState| st.close_new_project(),
        k,
        layer,
    );
}

/// Mounts the Close Confirmation modal (`rune_kit::Dialog`) into `layer` when active.
pub fn mount_confirm(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(dialog) = s.shell.confirm.as_ref() else {
        return;
    };
    let note = (s.conn == ConnState::Demo)
        .then(|| "Demo mode leaves demo records untouched.".to_owned());
    components::confirm_dialog(
        "confirm-close-dialog",
        dialog.heading.clone(),
        dialog.body.clone(),
        note,
        dialog.confirm_label.clone(),
        true,
        true,
        mobile,
        |st: &mut AppState| st.cancel_confirm(),
        |st: &mut AppState| st.accept_confirm(),
        k,
        layer,
    );
}
