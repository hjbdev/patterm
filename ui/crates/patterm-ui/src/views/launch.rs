//! New Agent launch sheet, New Project dialog, and the close-confirmation
//! overlay. Demo mode never touches the network: it appends local records.

use patterm_protocol::harnesses::HarnessId;
use rune::{El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Kit, TextArea, TextInput};

use crate::components;
use crate::state::shell::{harness_label, preset_models};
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

fn chip(label: impl Into<String>, active: bool, on_press: impl Fn(&mut AppState) + 'static) -> El {
    let c = theme::c();
    let label = label.into();
    row()
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(9.0)
        .radius(8.0)
        .continuous_corners()
        .center_y()
        .fill(if active { c.chip_active } else { c.chip_bg })
        .hover_fill(if active { c.chip_active } else { c.chip_hover })
        .press_fill(c.chip_active)
        .press_scale(0.97)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(12.5, if active { 560.0 } else { 440.0 }).lh(15.0))
                .color(if active { c.primary } else { c.text_soft })
                .single_line(),
        )
}

fn harness_chip(harness: HarnessId, selected: bool) -> El {
    let c = theme::c();
    row()
        .role("button")
        .label(harness_label(harness))
        .h(32.0)
        .px(8.0)
        .gap(5.0)
        .radius(8.0)
        .continuous_corners()
        .center_y()
        .fill(if selected { c.chip_active } else { c.chip_bg })
        .hover_fill(if selected {
            c.chip_active
        } else {
            c.chip_hover
        })
        .press_fill(c.chip_active)
        .press_scale(0.97)
        .on_press(move |st: &mut AppState| {
            st.shell.launch_harness = harness;
            st.shell.launch_preset = 0;
        })
        .child(
            icon(icons::harness_icon(harness.as_str()), 13.0).color(if selected {
                c.primary
            } else {
                c.text_muted
            }),
        )
        .child(
            text(short_harness_label(harness))
                .font(TextStyle::new(12.0, if selected { 560.0 } else { 440.0 }).lh(15.0))
                .color(if selected { c.primary } else { c.text_soft })
                .single_line(),
        )
}

fn primary_button(label: impl Into<String>, on_press: impl Fn(&mut AppState) + 'static) -> El {
    let c = theme::c();
    let label = label.into();
    row()
        .role("button")
        .label(label.clone())
        .h(34.0)
        .px(14.0)
        .radius(9.0)
        .continuous_corners()
        .center()
        .fill(c.primary)
        .hover_brightness(0.92)
        .press_scale(0.97)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(13.0, 620.0).lh(16.0))
                .color(c.primary_fg)
                .single_line(),
        )
}

fn ghost_button(label: impl Into<String>, on_press: impl Fn(&mut AppState) + 'static) -> El {
    let c = theme::c();
    let label = label.into();
    row()
        .role("button")
        .label(label.clone())
        .h(34.0)
        .px(12.0)
        .radius(9.0)
        .continuous_corners()
        .center()
        .fill(c.chip_bg)
        .hover_fill(c.chip_hover)
        .press_scale(0.97)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(13.0, 520.0).lh(16.0))
                .color(c.text_soft)
                .single_line(),
        )
}

fn form_label(label: &str) -> El {
    let c = theme::c();
    text(label.to_owned())
        .font(TextStyle::new(11.5, 560.0).lh(15.0))
        .color(c.text_muted)
        .single_line()
}

fn form_heading(title: &str) -> El {
    let c = theme::c();
    text(title.to_owned())
        .font(TextStyle::new(17.0, 640.0).lh(22.0))
        .color(c.primary)
}

fn agent_form(s: &AppState, k: &Kit, show_heading: bool) -> El {
    let c = theme::c();
    let harness = s.shell.launch_harness;
    let presets = preset_models(harness);
    let project = s.active_project();
    let project_name = project
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "No project".into());
    let project_host = project.and_then(|p| p.host.clone());

    let harness_row = row().key("launch-harness-row").w_full().gap(6.0).children(
        HarnessId::ALL
            .into_iter()
            .map(|h| harness_chip(h, h == harness)),
    );

    let preset_row =
        row()
            .key("launch-preset-row")
            .w_full()
            .gap(6.0)
            .children(presets.iter().enumerate().map(|(idx, (label, _))| {
                chip(
                    *label,
                    idx == s.shell.launch_preset,
                    move |st: &mut AppState| {
                        st.shell.launch_preset = idx;
                    },
                )
            }));

    let worktree_chips = {
        let project_id = s.selected_project_id.clone();
        let mut chips: Vec<El> = vec![chip(
            "No worktree",
            s.shell.launch_worktree.is_none(),
            |st: &mut AppState| st.shell.launch_worktree = None,
        )];
        chips.extend(
            s.worktrees
                .iter()
                .filter(|w| project_id.as_deref().is_none_or(|pid| w.project_id == pid))
                .take(3)
                .map(|w| {
                    let id = w.id.clone();
                    let branch = if w.branch.chars().count() > 24 {
                        format!("{}…", w.branch.chars().take(23).collect::<String>())
                    } else {
                        w.branch.clone()
                    };
                    chip(
                        branch,
                        s.shell.launch_worktree.as_deref() == Some(w.id.as_str()),
                        move |st: &mut AppState| st.shell.launch_worktree = Some(id.clone()),
                    )
                }),
        );
        chips
    };

    col()
        .key("launch-form")
        .w_full()
        .gap(12.0)
        .children(show_heading.then(|| {
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(form_heading("New agent"))
                .child(spacer())
                .child(components::avatar_tile(&project_name, 24.0))
        }))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(project_name)
                        .font(TextStyle::new(12.5, 520.0).lh(16.0))
                        .color(c.text_soft)
                        .truncate(),
                )
                .children(project_host.map(|h| components::host_badge(&h))),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(form_label("Harness"))
                .child(harness_row),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(form_label("Model"))
                .child(preset_row),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(form_label("Worktree"))
                .child(row().w_full().gap(6.0).scroll_x().children(worktree_chips)),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(form_label("First message"))
                .child(
                    TextArea::new(&s.shell.launch_prompt)
                        .plain()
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
                .font(TextStyle::new(12.5, 440.0).lh(16.0))
                .color(c.danger)
                .wrap()
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(if s.conn == ConnState::Demo {
                        "Demo mode adds a local session, no network."
                    } else {
                        "Launches through POST /api/agents."
                    })
                    .font(TextStyle::new(11.0, 400.0).lh(14.0))
                    .color(c.text_faint)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
                )
                .child(ghost_button("Cancel", |st: &mut AppState| {
                    st.close_new_agent()
                }))
                .child(
                    primary_button(
                        if s.shell.launch_pending {
                            "Launching…"
                        } else {
                            "Launch"
                        },
                        |st: &mut AppState| st.launch_agent(),
                    )
                    .key("launch-submit"),
                ),
        )
}

fn project_form(s: &AppState, k: &Kit, show_heading: bool) -> El {
    let c = theme::c();
    let create_dir = s.shell.project_create_dir;
    col()
        .key("project-form")
        .w_full()
        .gap(12.0)
        .children(show_heading.then(|| form_heading("New project")))
        .child(
            text(if s.conn == ConnState::Demo {
                "Demo mode registers the project locally."
            } else {
                "Register a folder on the server as a project."
            })
            .font(TextStyle::new(12.0, 400.0).lh(16.0))
            .color(c.text_muted)
            .wrap(),
        )
        .child(
            col().w_full().gap(5.0).child(form_label("Path")).child(
                TextInput::new(&s.shell.project_path)
                    .placeholder("/path/to/repo")
                    .label("Project path")
                    .width(None)
                    .height(32.0)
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
                .child(form_label("Name (optional)"))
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
        .child(
            row()
                .role("button")
                .label("Create the folder when it is missing")
                .h(30.0)
                .gap(8.0)
                .center_y()
                .on_press(|st: &mut AppState| {
                    st.shell.project_create_dir = !st.shell.project_create_dir;
                })
                .child(
                    row()
                        .w(16.0)
                        .h(16.0)
                        .radius(4.0)
                        .continuous_corners()
                        .center()
                        .fill(if create_dir { c.primary } else { c.chip_bg })
                        .border(
                            1.0,
                            if create_dir {
                                c.primary
                            } else {
                                c.border_strong
                            },
                        )
                        .children(
                            create_dir.then(|| icon(&icons::CHECK, 11.0).color(c.primary_fg)),
                        ),
                )
                .child(
                    text("Create the folder when it is missing")
                        .font(TextStyle::new(12.5, 440.0).lh(16.0))
                        .color(c.text_soft)
                        .single_line(),
                ),
        )
        .children(s.shell.project_error.clone().map(|err| {
            text(err)
                .font(TextStyle::new(12.5, 440.0).lh(16.0))
                .color(c.danger)
                .wrap()
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(spacer())
                .child(ghost_button("Cancel", |st: &mut AppState| {
                    st.close_new_project()
                }))
                .child(
                    primary_button(
                        if s.shell.project_pending {
                            "Creating…"
                        } else {
                            "Create project"
                        },
                        |st: &mut AppState| st.create_project(),
                    )
                    .key("project-submit"),
                ),
        )
}

fn modal_card(body: El) -> El {
    let c = theme::c();
    col()
        .w(520.0)
        .max_h(680.0)
        .radius(16.0)
        .continuous_corners()
        .fill(c.popover)
        .border(1.0, c.border_strong)
        .shadow(6.0, 32.0, rune::Color::BLACK.alpha(0.55))
        .padding(16.0)
        .scroll(ScrollSpec::default())
        .child(body)
}

fn backdrop(inner: El) -> El {
    col()
        .key("modal-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(rune::Color::BLACK.alpha(0.55))
        .center()
        .padding(20.0)
        .child(inner)
}

/// New Agent sheet (mobile) or modal (desktop).
pub fn new_agent_overlay(s: &AppState, k: &Kit, mobile: bool, bottom_pad: f32) -> El {
    let form = agent_form(s, k, !mobile);
    if mobile {
        components::bottom_sheet(
            "new-agent",
            "New agent",
            bottom_pad,
            AppState::close_new_agent,
            vec![form],
        )
    } else {
        backdrop(modal_card(form))
    }
}

/// New Project dialog.
pub fn new_project_overlay(s: &AppState, k: &Kit, mobile: bool, bottom_pad: f32) -> El {
    let form = project_form(s, k, !mobile);
    if mobile {
        components::bottom_sheet(
            "new-project",
            "New project",
            bottom_pad,
            AppState::close_new_project,
            vec![form],
        )
    } else {
        backdrop(modal_card(form))
    }
}

/// Close confirmation. Demo mode's confirm leaves demo records untouched.
pub fn confirm_overlay(s: &AppState, mobile: bool) -> El {
    let c = theme::c();
    let Some(dialog) = s.shell.confirm.as_ref() else {
        return el();
    };
    let body = col()
        .w(if mobile { 360.0 } else { 420.0 })
        .radius(14.0)
        .continuous_corners()
        .fill(c.popover)
        .border(1.0, c.border_strong)
        .shadow(6.0, 28.0, rune::Color::BLACK.alpha(0.5))
        .padding(16.0)
        .gap(10.0)
        .child(
            text(dialog.heading.clone())
                .font(TextStyle::new(15.5, 620.0).lh(20.0))
                .color(c.primary),
        )
        .child(
            text(dialog.body.clone())
                .font(TextStyle::new(13.0, 400.0).lh(18.0))
                .color(c.text_muted)
                .wrap(),
        )
        .children((s.conn == ConnState::Demo).then(|| {
            text("Demo mode leaves demo records untouched.")
                .font(TextStyle::new(11.5, 440.0).lh(15.0))
                .color(c.text_faint)
                .wrap()
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(spacer())
                .child(ghost_button("Cancel", |st: &mut AppState| {
                    st.cancel_confirm()
                }))
                .child(primary_button(
                    dialog.confirm_label.clone(),
                    |st: &mut AppState| st.accept_confirm(),
                )),
        );
    backdrop(body)
}
