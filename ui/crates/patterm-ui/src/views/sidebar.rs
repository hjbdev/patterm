//! Desktop sidebar matching Patterm's borderless dark-zinc panel beside the floating card.

use patterm_protocol::conversation::Task;
use patterm_protocol::notifications::NotificationUrgency;
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::status_labels::StatusLabel;
use rune::{
    Color, Cursor, Drag, El, LoopSpec, Orientation, Phase, ScrollSpec, SurfaceFit, TextStyle, Tx,
    col, el, icon, row, spacer, text,
};
use rune_kit::{ComboboxOption, Kit, MenuEntry, MenuItem, Placement, TextInput, context_menu};

use crate::activity::AgentActivity;
use crate::components;
use crate::components::status::WashSide;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::context::ProjectPageKind;
use crate::state::harness_names::harness_label;
use crate::state::onboarding::GetStartedPlacement;
use crate::state::palette::{ListGroup, SidebarSection, SidebarViewOption, command_port};
use crate::state::settings::SettingsSection;
use crate::state::shell::{
    AgentSnoozeUi, AgentTimerUi, ProjectAction, ProjectLogoUi, ProjectRemoveUi, ProjectRenameUi,
    ProjectSnoozeUi, SidebarContextMenu, SidebarMenuTarget, StatusLabels, describe_project_wake,
    next_workday_start, parse_timer_seconds, row_activity, session_attention, session_waiting,
};
use crate::state::types::{
    native_task_activity, native_task_attention, native_task_holds_row, native_task_working,
};
use crate::state::{AppState, SessionEntry, SidebarMode, Tab, sidebar_width};
use crate::views::get_started::{get_started, pointed_at};
use crate::views::project_logo::{self, ProjectAgentState};

pub fn view(s: &AppState, k: &Kit, window_w: f32, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    // `WorkbenchSidebar.vue:7`: `border-l border-white/[0.06] py-2 pl-2 pr-1.5`, a hairline
    // between the mode rail and the sidebar.
    let panel = col()
        .key("sidebar-panel")
        .w(s.shown_sidebar_width(window_w))
        .h_full()
        .min_h(0.0)
        .pt(8.0)
        .pb(8.0)
        .pl(8.0)
        .pr(6.0)
        .gap(2.0)
        .instant_changes()
        .fill(c.frame)
        .border_sides([0.0, 0.0, 0.0, 1.0], c.border_shell);
    let panel = match s.sidebar_mode() {
        SidebarMode::Projects => panel
            .child(project_header(s, k, layer))
            .child(page_links(s))
            .child(threads_header(s, k, layer, "Threads"))
            .child(scroll_list(agents_list(s))),
        SidebarMode::Threads => panel
            .child(threads_header(s, k, layer, "Threads"))
            .child(scroll_list(agents_list(s))),
        SidebarMode::Bots => panel.child(bots_header()).child(scroll_list(bots_list(s))),
    };
    // Bots start no agents, so they don't show how to.
    let checklist = (s.sidebar_mode() != SidebarMode::Bots)
        .then(|| get_started(s, k, GetStartedPlacement::Docked))
        .flatten()
        .map(|card| row().w_full().pb(6.0).child(card));
    panel.children(checklist).child(footer(s))
}

/// `WorkbenchSidebar.vue`'s resize handle on the sidebar's right edge: drag it, step it with
/// the arrow keys, Home and End, or double-click it to reset. Dragging well past the minimum
/// folds the sidebar to the rail, and Escape puts the width back. The root draws it above the
/// workspace card, so it overhangs the card's edge as Vue's `-right-1.5` handle does.
pub fn resize_handle(s: &AppState, window_w: f32) -> El {
    let shown = s.shown_sidebar_width(window_w);
    let line = if s.shell.sidebar_resizing {
        Color::WHITE.alpha(0.25)
    } else {
        Color::TRANSPARENT
    };
    row()
        .key("sidebar-resize")
        .role("separator")
        .orientation(Orientation::Vertical)
        .label("Resize sidebar")
        .range_value(
            f64::from(shown),
            f64::from(sz::SIDEBAR_MIN_W),
            f64::from(sz::SIDEBAR_MAX_W),
        )
        .pin(Some(sz::RAIL_W + shown - 2.0), Some(0.0), None, Some(0.0))
        .w(8.0)
        .justify_center()
        .cursor(Cursor::ResizeColumn)
        .hover_group()
        .instant_changes()
        .on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            resize_drag(st, d, tx, window_w)
        })
        .on_step(move |st: &mut AppState, steps: i32, _: &mut Tx| {
            let from = st.shown_sidebar_width(window_w);
            st.set_sidebar_width(from + steps as f32 * sidebar_width::STEP, window_w);
        })
        .on_step_limit(move |st: &mut AppState, to_max: bool, _: &mut Tx| {
            let to = if to_max {
                sz::SIDEBAR_MAX_W
            } else {
                sz::SIDEBAR_MIN_W
            };
            st.set_sidebar_width(to, window_w);
        })
        .child(
            el().w(1.0)
                .h_full()
                .fill(line)
                .group_fill(if s.shell.sidebar_resizing {
                    line
                } else {
                    Color::WHITE.alpha(0.15)
                })
                .a11y_hidden(),
        )
}

fn resize_drag(st: &mut AppState, d: &mut Drag, tx: &mut Tx, window_w: f32) {
    match d.phase {
        Phase::Down => {
            d.data = st.shown_sidebar_width(window_w);
            st.shell.sidebar_resizing = true;
        }
        Phase::Move => {
            if !st.shell.sidebar_resizing {
                tx.live_only();
                return;
            }
            let wanted = d.data + d.dx;
            if wanted < sz::SIDEBAR_MIN_W - sidebar_width::SNAP_TO_RAIL {
                // Showing the sidebar again brings back the width the drag started from.
                st.set_sidebar_width(d.data, window_w);
                st.shell.sidebar_resizing = false;
                st.shell.sidebar_collapsed = true;
                return;
            }
            st.set_sidebar_width(wanted, window_w);
        }
        Phase::Up => {
            let dragging = std::mem::replace(&mut st.shell.sidebar_resizing, false);
            if d.cancelled() {
                if dragging {
                    st.set_sidebar_width(d.data, window_w);
                }
            } else if d.clicks >= 2 && d.dx.abs() < 4.0 {
                st.set_sidebar_width(sz::SIDEBAR_W, window_w);
            } else if dragging {
                st.remember_sidebar_width();
            }
        }
    }
}

fn scroll_list(list: El) -> El {
    col()
        .key("sb-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .pb(8.0)
        .instant_changes()
        .scroll(ScrollSpec::default())
        // `SidebarList.vue:39`: `px-0.5 pb-2`.
        .child(list.px(2.0))
}

/// `ProjectHomePanel.vue` header: the project switcher (logo, name, chevrons) and `+`.
fn project_header(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let active_proj = s.selected_project_id.as_deref();
    let active_project = s.active_project();
    let proj_name = active_project
        .map(|p| s.display_project_name(p).to_owned())
        .unwrap_or_else(|| "Choose a project".into());
    let proj_host = active_project.and_then(|p| p.host.clone());
    let proj_snoozed = active_proj
        .filter(|id| s.project_snoozed(id))
        .and_then(|id| s.shell.project_snoozes.get(id))
        .cloned();

    let proj_options: Vec<ComboboxOption> = s
        .projects
        .iter()
        .map(|p| {
            let mut opt = ComboboxOption::new(p.id.clone(), s.display_project_name(p).to_owned());
            if let Some(host) = &p.host {
                opt = opt.detail(format!("on {host}"));
            }
            opt
        })
        .collect();
    let proj_open = s.shell.project_combo.is_open();
    let proj_trigger = row()
        .key("sb-proj-toggle")
        .role("button")
        .label(format!("{proj_name}, switch project"))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .h(40.0)
        .px(8.0)
        .gap(10.0)
        .radius(r::LG)
        .center_y()
        .fill(if proj_open {
            c.chip_bg
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.chip_bg)
        .press_fill(c.row_active)
        .children(active_project.map(|p| {
            project_logo::project_status_logo(
                s,
                p,
                24.0,
                project_agent_state(s, &p.id),
                "sb-proj-status",
            )
            .key("sb-proj-logo")
        }))
        .child(
            text(proj_name)
                .font(ty::sidebar_title())
                .color(c.primary)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(proj_snoozed.as_deref().map(|until| {
            icon(&icons::MOON, 14.0)
                .key("sb-proj-snoozed")
                .color(c.text_muted)
                .help(format!(
                    "Snoozed until {}",
                    crate::state::shell::describe_project_wake(until)
                ))
        }))
        .children(proj_host.as_deref().map(components::host_badge))
        .child(spacer())
        .child(icon(&icons::CHEVRONS_UP_DOWN, 14.0).color(c.text_muted));

    // `ProjectHomePanel.vue` switcher foot (`MENU_ROW`, `h-9 text-[14px]`): New project… and
    // All projects.
    let menu_row = |key: &'static str, glyph: &'static rune::Icon, label: &'static str| {
        row()
            .key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .w_full()
            .h(36.0)
            .px(8.0)
            .gap(10.0)
            .radius(r::MD)
            .center_y()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.50))
            .child(icon(glyph, 16.0).color(c.text_muted))
            .child(text(label).font(ty::ui_row()).color(c.primary).grow(1.0).single_line())
    };
    let switcher_footer = col()
        .key("sb-proj-footer")
        .w_full()
        .gap(1.0)
        .child(menu_row("sb-proj-new", &icons::PLUS, "New project…").on_press(
            |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.shell.project_combo.close();
                st.open_new_project();
            },
        ))
        .child(menu_row("sb-proj-all", &icons::FOLDERS, "All projects").on_press(
            |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.shell.project_combo.close();
                st.choose_sidebar_mode(SidebarMode::Threads);
            },
        ));

    let proj_picker = components::searchable_select(
        "sb-proj-picker",
        &s.shell.project_combo,
        &proj_options,
        |st: &mut AppState| &mut st.shell.project_combo,
        active_proj,
        "Project",
        "Find a project",
        280.0,
        Placement::BottomStart,
        Some(proj_trigger),
        Some(switcher_footer),
        |st: &mut AppState, id, tx| {
            tx.instant();
            st.select_project(id);
        },
        k,
        layer,
        None,
    )
    .grow(1.0)
    .min_w(0.0);

    let header = row()
        .key("sb-proj-header")
        .w_full()
        .h(44.0)
        .gap(2.0)
        .center_y()
        .child(proj_picker)
        .children(active_project.map(|_| project_menu(s, k, layer)));
    match active_project.map(|p| p.id.clone()) {
        Some(project_id) => header.on_secondary_press_local(move |st: &mut AppState, ev, _| {
            st.open_sidebar_project_menu(&project_id, ev.window(), ev.touch());
        }),
        None => header,
    }
}

/// `ProjectMenu.vue`: the `MoreHorizontal` (`h-8 w-8`) menu of the project's own actions.
fn project_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let open = s.project_menu_open;
    let trigger = ghost_btn("sb-project-menu", &icons::MORE, "Project actions", 32.0, |st| {
        st.project_menu_open = !st.project_menu_open;
    });
    let item = |key, glyph, label| project_item(key, glyph, label, false);
    let mut body = col()
        .key("sb-project-menu-body")
        .w_full()
        .gap(1.0)
        .child(
            item("sb-pm-new-conv", &icons::MESSAGE_SQUARE_PLUS, "New conversation").on_press(
                |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.project_menu_open = false;
                    st.open_new_conversation();
                },
            ),
        )
        .child(
            item("sb-pm-new-term", &icons::SQUARE_TERMINAL, "New terminal").on_press(
                |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.project_menu_open = false;
                    st.spawn_drawer_terminal();
                },
            ),
        )
        .child(
            item("sb-pm-context", &icons::PANEL_RIGHT, "Session context").on_press(
                |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.project_menu_open = false;
                    st.context.sidebar_open = true;
                    st.ensure_context_loaded();
                    st.ensure_session_context_loaded();
                },
            ),
        )
        .child(el().key("sb-pm-sep").w_full().my(4.0).h(1.0).fill(c.border_shell));
    body = body.child(project_actions(s, false));
    crate::components::overlay::popover(
        "sb-project-menu-pop",
        trigger,
        open,
        |st: &mut AppState| st.project_menu_open = false,
    )
    .placement(Placement::BottomEnd)
    .gutter(4.0)
    .width(208.0)
    .padding(4.0)
    .surface_fill(c.popover)
    .backdrop_blur(0.0)
    .label("Project actions")
    .child(body)
    .build(k, layer)
}

/// Mounts the one open project dialog (`ProjectActionDialogs.vue`, `ProjectLogoDialog.vue`,
/// `ProjectSnoozeDialog.vue`) into the window's overlay layer.
pub fn mount_project_dialogs(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let c = ds::c();
    // Row context menus mount over the whole window so process rows in the terminal drawer
    // work even while the sidebar is collapsed. Phones mount their drawer as a root child.
    if let Some(menu) = s.shell.sidebar_menu.as_ref() {
        if menu.drawer {
            if !mobile && let Some(sheet) = sidebar_menu_sheet(s, s.sheet_bottom_inset()) {
                layer.push(sheet);
            }
        } else {
            let _ = desktop_context_menu(s, menu, k, layer);
        }
    }
    let Some(action) = s.shell.project_action.as_ref() else {
        if let Some(message) = &s.shell.wake_error {
            components::modal_dialog(
                "wake-error",
                "Could not wake project",
                None,
                if mobile { 320. } else { 384. },
                text(message.clone()).wrap().role("alert").color(c.primary),
                None,
                |st: &mut AppState| st.shell.wake_error = None,
                k,
                layer,
            );
        }
        return;
    };
    let error_line = |error: &Option<String>| {
        error.as_ref().map(|message| components::error_line(message.clone()))
    };
    let narrow = if mobile { 356.0 } else { 384.0 };
    let wide = if mobile { 356.0 } else { 448.0 };
    match action {
        ProjectAction::Rename(form) => {
            rename_dialog(s, form, narrow, error_line(&form.error), k, layer)
        }
        ProjectAction::Logo(form) => logo_dialog(s, form, wide, error_line(&form.error), k, layer),
        ProjectAction::Snooze(form) => {
            snooze_dialog(s, form, narrow, error_line(&form.error), k, layer)
        }
        ProjectAction::Remove(form) => remove_dialog(form, wide, error_line(&form.error), k, layer),
        ProjectAction::AgentSnooze(form) => {
            agent_snooze_dialog(form, narrow, error_line(&form.error), k, layer)
        }
        ProjectAction::AgentTimer(form) => {
            agent_timer_dialog(form, narrow, error_line(&form.error), k, layer)
        }
    }
}

fn rename_dialog(
    s: &AppState,
    form: &ProjectRenameUi,
    width: f32,
    error: Option<El>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let body = col()
        .w_full()
        .gap(12.0)
        .child(components::forms::field_label("Project name"))
        .child(
            TextInput::new(&form.name)
                .label("Project name")
                .width(None)
                .height(sz::BTN_DEFAULT)
                .on_edit(|st: &mut AppState| {
                    if let Some(ProjectAction::Rename(form)) = st.shell.project_action.as_mut() {
                        &mut form.name
                    } else {
                        unreachable!()
                    }
                })
                .on_submit(|st: &mut AppState, _| st.submit_project_rename())
                .build(k)
                .key("project-rename-name"),
        )
        .children(error);
    let disabled =
        form.busy || s.shell.project_action.is_none() || form.name.text.trim().is_empty();
    let footer = row()
        .gap(8.0)
        .child(components::forms::compact_secondary_button(
            "Cancel",
            false,
            |st: &mut AppState| st.close_project_action(),
            k,
        ))
        .child(components::forms::compact_primary_button(
            "Save",
            disabled,
            |st: &mut AppState| st.submit_project_rename(),
            k,
        ));
    components::modal_dialog(
        "project-rename-dialog",
        "Rename project",
        Some("Changes the name Patterm shows. The folder keeps its name.".into()),
        width,
        body,
        Some(footer),
        |st: &mut AppState| st.close_project_action(),
        k,
        layer,
    );
}

fn logo_dialog(
    s: &AppState,
    form: &ProjectLogoUi,
    width: f32,
    error: Option<El>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = ds::c();
    let mut gallery = row().w_full().gap(6.0).flex_wrap();
    for (index, candidate) in form.candidates.iter().enumerate() {
        let data = candidate.data_url.clone();
        let path = candidate.path.clone();
        let mut tile = row()
            .key(format!("project-logo-candidate-{index}"))
            .role("button")
            .label(format!("Use {path}"))
            .help(path)
            .focusable(true)
            .w(48.0)
            .h(48.0)
            .radius(r::MD)
            .center()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.60))
            .on_press(move |st: &mut AppState| st.select_project_logo(data.clone()));
        if let Some(img) = s.decode_data_url(&candidate.data_url, 32.0) {
            tile = tile.child(el().w(32.0).h(32.0).pixels_fit(img.pixels(), SurfaceFit::Fit));
        } else {
            tile = tile.child(icon(&icons::IMAGE, 24.0).color(c.text_muted));
        }
        gallery = gallery.child(tile);
    }
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(components::forms::field_label("From this project"));
    if form.loading {
        body =
            body.child(text("Looking for logo files…").font(ty::body()).color(c.text_muted).wrap());
    } else if form.candidates.is_empty() {
        body = body.child(
            text("No favicon, icon, or logo files found.")
                .font(ty::body())
                .color(c.text_muted)
                .wrap(),
        );
    } else {
        body = body.child(if form.busy {
            gallery.inert().opacity(0.5)
        } else {
            gallery
        });
    }
    {
        body = body.child(
            row()
                .role("button")
                .label("Upload image…")
                .focusable(true)
                .h(36.)
                .w_full()
                .center()
                .radius(r::MD)
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| st.pick_project_logo(tx))
                .child(text("Upload image…").font(ty::ui_row()).color(c.primary)),
        );
    }
    body = body.children(error);
    let mut footer = row().w_full().gap(8.0);
    if form.has_logo {
        footer = footer.child(components::forms::compact_secondary_button(
            "Use monogram",
            form.busy,
            |st: &mut AppState| st.submit_project_logo(None),
            k,
        ));
    }
    footer = footer.child(spacer()).child(components::forms::compact_secondary_button(
        "Close",
        false,
        |st: &mut AppState| st.close_project_action(),
        k,
    ));
    components::modal_dialog(
        "project-logo-dialog",
        "Project logo",
        Some(format!(
            "Shown beside {} in the project menu and on the projects page.",
            form.project_name
        )),
        width,
        body,
        Some(footer),
        |st: &mut AppState| st.close_project_action(),
        k,
        layer,
    );
}

fn snooze_dialog(
    s: &AppState,
    form: &ProjectSnoozeUi,
    width: f32,
    error: Option<El>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = ds::c();
    let now = crate::state::shell::project_now();
    let one_hour = jiff::Timestamp::from_second(now.as_second() + 3_600).ok();
    let four_hours = jiff::Timestamp::from_second(now.as_second() + 4 * 3_600).ok();
    let next_workday = next_workday_start(&s.settings.local_notifications().workday_start);
    let choice = |key: &'static str, label: &'static str, until: jiff::Timestamp| {
        row()
            .key(key)
            .role("button")
            .label(format!("{label}, {}", describe_project_wake(&until.to_string())))
            .focusable(true)
            .w_full()
            .h(36.0)
            .px(8.0)
            .gap(12.0)
            .radius(r::MD)
            .center_y()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.60))
            .on_press(move |st: &mut AppState| st.snooze_project_until(until))
            .child(text(label).font(ty::ui_row()).color(c.primary).grow(1.0).single_line())
            .child(
                text(describe_project_wake(&until.to_string()))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
    };
    let mut choices = col().key("project-snooze-choices").w_full().gap(1.0).child(choice(
        "project-snooze-workday",
        "Until the next workday starts",
        next_workday,
    ));
    if let Some(until) = one_hour {
        choices = choices.child(choice("project-snooze-1h", "For 1 hour", until));
    }
    if let Some(until) = four_hours {
        choices = choices.child(choice("project-snooze-4h", "For 4 hours", until));
    }
    let custom = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&form.custom)
                .placeholder("2026-12-14 09:00")
                .label("Snooze until")
                .width(None)
                .height(sz::BTN_DEFAULT)
                .on_edit(|st: &mut AppState| {
                    if let Some(ProjectAction::Snooze(form)) = st.shell.project_action.as_mut() {
                        &mut form.custom
                    } else {
                        unreachable!()
                    }
                })
                .on_submit(|st: &mut AppState, _| st.submit_project_snooze_custom())
                .build(k)
                .key("project-snooze-custom"),
        )
        .child(components::forms::compact_secondary_button(
            "Snooze",
            form.busy || AppState::custom_wake_time(&form.custom.text).is_err(),
            |st: &mut AppState| st.submit_project_snooze_custom(),
            k,
        ));
    let body = col()
        .w_full()
        .gap(12.0)
        .child(if form.busy {
            choices.inert().opacity(0.5)
        } else {
            choices
        })
        .child(custom)
        .children(error);
    let _ = s;
    components::modal_dialog(
        "project-snooze-dialog",
        format!("Snooze {}", form.project_name),
        Some("Its notifications wait until then, and All agents tucks it away.".into()),
        width,
        body,
        None,
        |st: &mut AppState| st.close_project_action(),
        k,
        layer,
    );
}

fn remove_dialog(
    form: &ProjectRemoveUi,
    width: f32,
    error: Option<El>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = ds::c();
    let mut body = col().w_full().gap(8.0);
    if form.live_agents > 0 {
        let agents = if form.live_agents == 1 {
            "1 agent is".to_owned()
        } else {
            format!("{} agents are", form.live_agents)
        };
        body = body.child(
            text(format!("{agents} running and will be stopped."))
                .font(ty::body())
                .color(c.primary)
                .wrap(),
        );
    }
    body = body
        .child(
            text("Its agents and processes, worktree records, todos, scratchpads, links, routines, and conversation history are deleted.")
                .font(ty::body())
                .color(c.text_muted)
                .wrap(),
        )
        .child(
            text(format!(
                "Files on disk stay: {}, its worktree folders, and its branches.",
                form.project_path
            ))
            .font(ty::body())
            .color(c.text_muted)
            .wrap_anywhere(),
        )
        .children(error);
    let footer = row()
        .gap(8.0)
        .child(components::forms::compact_secondary_button(
            "Cancel",
            form.busy,
            |st: &mut AppState| st.close_project_action(),
            k,
        ))
        .child(components::forms::compact_danger_button(
            "Remove project",
            form.busy,
            |st: &mut AppState| st.submit_project_remove(),
            k,
        ));
    components::modal_dialog(
        "project-remove-dialog",
        format!("Remove {}?", form.project_name),
        Some("This deletes everything Patterm holds for it and can’t be undone.".into()),
        width,
        body,
        Some(footer),
        |st: &mut AppState| st.close_project_action(),
        k,
        layer,
    );
}

/// `Snooze <agent>` from a sidebar row's context menu: an optional reminder shown when the
/// agent wakes on its next message.
fn agent_snooze_dialog(
    form: &AgentSnoozeUi,
    width: f32,
    error: Option<El>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let body = col()
        .w_full()
        .gap(12.0)
        .child(components::forms::field_label("Reminder (optional)"))
        .child(
            TextInput::new(&form.reminder)
                .placeholder("Re-run the tests after lunch")
                .label("Reminder")
                .width(None)
                .height(sz::BTN_DEFAULT)
                .on_edit(|st: &mut AppState| {
                    if let Some(ProjectAction::AgentSnooze(form)) = st.shell.project_action.as_mut()
                    {
                        &mut form.reminder
                    } else {
                        unreachable!()
                    }
                })
                .on_submit(|st: &mut AppState, _| st.submit_sidebar_agent_snooze())
                .build(k)
                .key("agent-snooze-reminder"),
        )
        .children(error);
    let footer = row()
        .gap(8.0)
        .child(components::forms::compact_secondary_button(
            "Cancel",
            form.busy,
            |st: &mut AppState| st.close_project_action(),
            k,
        ))
        .child(components::forms::compact_primary_button(
            if form.busy { "Snoozing…" } else { "Snooze" },
            form.busy,
            |st: &mut AppState| st.submit_sidebar_agent_snooze(),
            k,
        ));
    components::modal_dialog(
        "agent-snooze-dialog",
        format!("Snooze {}", form.session_label),
        Some("It sleeps until its next message. Your reminder waits until it wakes.".into()),
        width,
        body,
        Some(footer),
        |st: &mut AppState| st.close_project_action(),
        k,
        layer,
    );
}

/// `Set timer` from a sidebar row's context menu: a delay and an optional message for the
/// agent (`POST /api/timers`).
fn agent_timer_dialog(
    form: &AgentTimerUi,
    width: f32,
    error: Option<El>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let valid = parse_timer_seconds(&form.duration.text).is_some_and(|seconds| seconds > 0.0);
    let body = col()
        .w_full()
        .gap(12.0)
        .child(components::forms::field_label("Delay"))
        .child(
            TextInput::new(&form.duration)
                .placeholder("30s, 5m, 1h")
                .label("Delay")
                .width(None)
                .height(sz::BTN_DEFAULT)
                .on_edit(|st: &mut AppState| {
                    if let Some(ProjectAction::AgentTimer(form)) = st.shell.project_action.as_mut()
                    {
                        &mut form.duration
                    } else {
                        unreachable!()
                    }
                })
                .on_submit(|st: &mut AppState, _| st.submit_sidebar_agent_timer())
                .build(k)
                .key("agent-timer-duration"),
        )
        .child(components::forms::field_label("Message (optional)"))
        .child(
            TextInput::new(&form.message)
                .placeholder("Check the deploy window")
                .label("Message")
                .width(None)
                .height(sz::BTN_DEFAULT)
                .on_edit(|st: &mut AppState| {
                    if let Some(ProjectAction::AgentTimer(form)) = st.shell.project_action.as_mut()
                    {
                        &mut form.message
                    } else {
                        unreachable!()
                    }
                })
                .on_submit(|st: &mut AppState, _| st.submit_sidebar_agent_timer())
                .build(k)
                .key("agent-timer-message"),
        )
        .children(error);
    let footer = row()
        .gap(8.0)
        .child(components::forms::compact_secondary_button(
            "Cancel",
            form.busy,
            |st: &mut AppState| st.close_project_action(),
            k,
        ))
        .child(components::forms::compact_primary_button(
            if form.busy {
                "Setting timer…"
            } else {
                "Set timer"
            },
            form.busy || !valid,
            |st: &mut AppState| st.submit_sidebar_agent_timer(),
            k,
        ));
    components::modal_dialog(
        "agent-timer-dialog",
        "Set timer",
        Some(format!(
            "Calls {} back after the delay with your message.",
            form.session_label
        )),
        width,
        body,
        Some(footer),
        |st: &mut AppState| st.close_project_action(),
        k,
        layer,
    );
}

/// `ProjectHomePanel.vue` page links: compact `h-7` chips under the switcher.
fn page_links(s: &AppState) -> El {
    let c = ds::c();
    let pid = s.selected_project_id.as_deref();
    let worktrees = s.worktrees.iter().filter(|w| pid.is_none_or(|id| w.project_id == id)).count();
    let link = |page: ProjectPageKind, glyph: &'static rune::Icon, count: usize| -> El {
        let current = s.tab == Tab::ProjectPages && s.context.page == page;
        let label = page.label();
        row()
            .key(format!("sb-page-{}", label.to_lowercase()))
            .role("button")
            .label(label)
            .checked(current)
            .focusable(true)
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .radius(r::MD)
            .center_y()
            .fill(if current {
                c.primary.alpha(0.10)
            } else {
                c.primary.alpha(0.035)
            })
            .hover_fill(if current {
                c.primary.alpha(0.10)
            } else {
                c.primary.alpha(0.07)
            })
            .press_scale(0.97)
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.context.page = page;
                st.open_tab(Tab::ProjectPages);
            })
            .child(icon(glyph, 14.0).color(if current { c.primary } else { c.text_muted }))
            .child(
                text(label)
                    .font(ty::compact_125())
                    .color(if current { c.primary } else { c.text_muted })
                    .single_line(),
            )
            .children((count > 0).then(|| {
                text(count.to_string())
                    .font(ty::compact())
                    .color(c.text_muted.alpha(0.70))
                    .single_line()
            }))
    };
    row()
        .key("sb-page-links")
        .w_full()
        .px(2.0)
        .pt(4.0)
        .pb(4.0)
        .gap(4.0)
        .flex_wrap()
        // The Personal project is not a repository, so it has no worktrees.
        .children(
            s.active_project()
                .is_none_or(|p| p.kind != ProjectKind::Personal)
                .then(|| link(ProjectPageKind::Worktrees, &icons::FOLDER_GIT_2, worktrees)),
        )
        .child(link(ProjectPageKind::History, &icons::HISTORY, 0))
        .child(link(ProjectPageKind::Todos, &icons::LIST_TODO, 0))
        .child(link(ProjectPageKind::Scratchpads, &icons::NOTEBOOK_PEN, 0))
        .child(link(ProjectPageKind::Media, &icons::IMAGE, 0))
}

/// `SidebarList.vue` desktop header (`h-11`): the list's title, the one-click "Needs you"
/// filter (`h-7 px-2 text-[12.5px]`), and the `+` new conversation button.
fn threads_header(s: &AppState, k: &Kit, layer: &mut Vec<El>, title: &str) -> El {
    let c = ds::c();
    let pressed = s.nav.sidebar.only_waiting;
    let waiting = s.sidebar_waiting_count();

    let mut needs = row()
        .key("sb-needs-you")
        .role("button")
        .label(format!("Needs you, {waiting}"))
        .help("Show only agents needing you")
        .checked(pressed)
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .fill(if pressed {
            c.amber_badge.alpha(0.15)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if pressed {
            c.amber_badge.alpha(0.20)
        } else {
            c.chip_bg
        })
        .press_scale(0.97)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.toggle_only_waiting();
        })
        .child(
            text("Needs you")
                .font(ty::compact_125())
                .color(if pressed { c.amber_badge } else { c.text_muted })
                .single_line(),
        );
    if waiting > 0 {
        needs = needs.child(
            text(waiting.to_string()).font(ty::compact()).color(c.amber_badge).single_line(),
        );
    }

    row()
        .key("sb-agents-header")
        .w_full()
        .h(44.0)
        .pl(8.0)
        .gap(4.0)
        .center_y()
        .child(view_options(s, k, layer, title, "sb"))
        .child(spacer())
        .child(needs)
        .child(pointed_at(
            s,
            ghost_btn("sb-new-agent", &icons::PLUS, "New conversation", 32.0, |st| {
                st.open_new_conversation()
            }),
        ))
}

/// `SidebarViewOptions.vue`: the list heading (`Threads ▾`) opens a menu of checkbox
/// options that apply to the list at once and keep the menu open. Group by day and Then by
/// project only apply to Threads (All agents). Shared with the mobile header, keyed by
/// `prefix`.
pub fn view_options(
    s: &AppState,
    k: &Kit,
    layer: &mut Vec<El>,
    title: &str,
    prefix: &'static str,
) -> El {
    let c = ds::c();
    let open = s.nav.sidebar.view_options_open;
    let trigger = row()
        .key(format!("{prefix}-view-options"))
        .role("button")
        .label(format!("{title}: view options"))
        .checked(open)
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .min_w(0.0)
        .radius(r::TAB)
        .center_y()
        .fill(if open {
            c.muted.alpha(0.5)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.muted.alpha(0.5))
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.toggle_sidebar_view_options();
        })
        .child(
            text(title.to_owned())
                .font(ty::sidebar_title())
                .color(c.primary)
                .min_w(0.0)
                .truncate(),
        )
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(c.text_muted.alpha(0.6)));

    if prefix == "m" {
        // Phones show the same options in a bottom drawer, mounted by the phone shell.
        return trigger;
    }
    let body = col()
        .key(format!("{prefix}-vo-body"))
        .w_full()
        .gap(1.0)
        .children(view_options_rows(s, prefix, false));

    crate::components::overlay::popover(
        format!("{prefix}-view-options-pop"),
        trigger,
        open,
        |st: &mut AppState| st.close_sidebar_view_options(),
    )
    .placement(Placement::BottomStart)
    .gutter(4.0)
    .width(256.0)
    .padding(4.0)
    .surface_fill(c.popover)
    .backdrop_blur(0.0)
    .label("View options")
    .child(body)
    .build(k, layer)
}

/// View-options rows shared by the desktop popover and the phone bottom drawer.
fn view_options_rows(s: &AppState, prefix: &'static str, mobile: bool) -> Vec<El> {
    let c = ds::c();
    let item = |option: SidebarViewOption,
                key: &'static str,
                glyph: &'static rune::Icon,
                label: &'static str,
                indent: bool| {
        let on = s.sidebar_view_option(option);
        row()
            .key(format!("{prefix}-vo-{key}"))
            .role(if mobile { "button" } else { "menuitemcheckbox" })
            .label(label)
            .checked(on)
            .focusable(true)
            .w_full()
            .h(if mobile { 44.0 } else { 32.0 })
            .pl(if indent { 32.0 } else { 8.0 })
            .pr(8.0)
            .gap(8.0)
            .radius(r::SM)
            .center_y()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.60))
            .press_fill(c.row_active)
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                // `SidebarList.vue` slides rows a new sort or grouping moves; anything else lands.
                tx.instant();
                let before = agent_list_order(st);
                st.toggle_sidebar_view_option(option);
                animate_agent_reorder(&before, st, tx);
            })
            .child(icon(glyph, 16.0).color(c.text_muted))
            .child(
                text(label)
                    .font(ty::ui_row())
                    .color(c.primary)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line(),
            )
            .children(on.then(|| icon(&icons::CHECK, 14.0).color(c.primary)))
    };
    let threads = s.nav.sidebar.all_agents || (prefix == "m" && s.active_project().is_none());
    let mut rows = vec![item(
        SidebarViewOption::GroupByStatus,
        "status",
        &icons::CIRCLE_DOT,
        "Group by status",
        false,
    )];
    if threads {
        rows.push(item(
            SidebarViewOption::GroupByDay,
            "day",
            &icons::CALENDAR_CLOCK,
            "Group by day",
            false,
        ));
        if s.nav.sidebar.group_by_day {
            rows.push(item(
                SidebarViewOption::GroupByProject,
                "project",
                &icons::FOLDERS,
                "Then by project",
                true,
            ));
        }
    }
    rows.push(item(
        SidebarViewOption::SortByActivity,
        "sort",
        &icons::ARROW_DOWN,
        "Sort by recent activity",
        false,
    ));
    rows.push(item(
        SidebarViewOption::HideWorking,
        "hide-working",
        &icons::CIRCLE_SLASH,
        "Hide working",
        false,
    ));
    rows.push(item(
        SidebarViewOption::ShowSnoozed,
        "snoozed",
        &icons::TIMER,
        "Show snoozed",
        false,
    ));
    rows.push(item(
        SidebarViewOption::ShowBotAgents,
        "bot-agents",
        &icons::BOT,
        "Show agents started by bots",
        false,
    ));
    rows
}

/// The phone's view options drawer (`SidebarViewOptions.vue` as a bottom sheet).
pub(super) fn view_options_sheet(s: &AppState, bottom_pad: f32) -> El {
    components::bottom_sheet(
        "m-view-options",
        "View options",
        bottom_pad,
        |st: &mut AppState| st.close_sidebar_view_options(),
        view_options_rows(s, "m", true),
    )
}

/// A project sub-heading inside a day (Then by project): compact logo and name.
fn project_subheading(s: &AppState, day: ListGroup, project_id: &str, count: usize) -> El {
    let c = ds::c();
    let project = s.projects.iter().find(|p| p.id == project_id);
    let name =
        project.map_or_else(|| project_id.to_owned(), |p| s.display_project_name(p).to_owned());
    row()
        .key(format!("sb-day-{}-project-{project_id}", day.id()))
        .label(format!("{name}, {count} agents"))
        .w_full()
        .h(28.0)
        .mt(4.0)
        .pl(12.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .children(project.map(|p| project_logo::project_logo(s, p, 14.0)))
        .child(
            text(name)
                .font(ty::caption())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(text(count.to_string()).font(ty::caption()).color(c.text_muted).single_line())
}

/// `BotsPanel.vue` header: `Bots` and Manage bots.
fn bots_header() -> El {
    let c = ds::c();
    row()
        .key("sb-bots-header")
        .w_full()
        .h(44.0)
        .pl(8.0)
        .gap(4.0)
        .center_y()
        .child(
            text("Bots")
                .font(ty::sidebar_title())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(ghost_btn(
            "sb-manage-bots",
            &icons::SETTINGS,
            "Manage bots",
            32.0,
            |st| st.open_settings(SettingsSection::Bots),
        ))
}

/// `BotList.vue` panel rows (`items-start gap-2.5 px-2 py-2`): the avatar, the name with its
/// host, pin toggle and unread dot, then a second line: what it asks in amber, else its last
/// reply, else its purview.
fn bots_list(s: &AppState) -> El {
    let c = ds::c();
    let bots: Vec<_> = s.bots.bots.iter().filter(|b| b.enabled).collect();
    let mut list = col().key("sb-bots").w_full().gap(2.0);
    if bots.is_empty() {
        return list.child(
            text("No bots are on")
                .font(ty::body())
                .color(c.text_muted)
                .px(10.0)
                .py(8.0)
                .wrap(),
        );
    }
    let active = (s.tab == Tab::Bots).then_some(s.bots.selected_bot_id.as_deref()).flatten();
    list = list.children(bots.into_iter().map(|bot| {
        let selected = active == Some(bot.id.as_str());
        let asking = bot.activity.awaits_input() || s.bot_waiting_helper(bot);
        let unread = if selected {
            None
        } else {
            bot.process_id.as_deref().and_then(|pid| s.unread_urgency(pid))
        };
        let preview = s.bot_preview(&bot.id);
        let (line, line_color) = if asking {
            ("Waiting for you".to_owned(), c.amber_badge.alpha(0.90))
        } else if let Some(preview) = preview {
            (preview, c.primary.alpha(0.90))
        } else {
            (bot.scope_label.clone(), c.text_muted)
        };
        let id = bot.id.clone();
        let pin_id = bot.id.clone();
        let pinned = bot.pinned;
        row()
            .key(format!("sb-bot-{}", bot.id))
            .hover_group()
            .role("button")
            .label(bot.name.clone())
            .checked(selected)
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(8.0)
            .gap(10.0)
            .radius(r::TAB)
            .items_start()
            .fill(row_rest(selected))
            .hover_fill(row_hover(selected))
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.open_tab(Tab::Bots);
                st.select_bot(&id);
            })
            .child(col().pt(2.0).child(crate::views::bots::bot_avatar(
                s,
                bot,
                24.0,
                s.bot_responding(&bot.id) && !selected,
            )))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .h(20.0)
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(bot.name.clone())
                                    .font(
                                        TextStyle::new(14.0, if selected { 500.0 } else { 400.0 })
                                            .lh(20.0),
                                    )
                                    .color(if selected { c.primary } else { c.text_soft })
                                    .shrink()
                                    .min_w(0.0)
                                    .truncate(),
                            )
                            .children(bot.host.as_deref().map(components::host_badge))
                            .child(spacer())
                            .child(
                                row()
                                    .key(format!("sb-bot-pin-{}", bot.id))
                                    .role("button")
                                    .label(if pinned {
                                        "Unpin from rail"
                                    } else {
                                        "Pin to rail"
                                    })
                                    .help(if pinned {
                                        "Unpin from rail"
                                    } else {
                                        "Pin to rail"
                                    })
                                    .checked(pinned)
                                    .focusable(true)
                                    .w(20.0)
                                    .h(20.0)
                                    .radius(r::BASE)
                                    .center()
                                    .group_opacity(if pinned { 1.0 } else { 0.0 }, 1.0)
                                    .fill(Color::TRANSPARENT)
                                    .hover_fill(c.chip_hover)
                                    .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                                        tx.instant();
                                        st.set_bot_pinned(&pin_id, !pinned);
                                    })
                                    .child(icon(&icons::PIN, 12.0).color(c.text_muted.alpha(0.70))),
                            )
                            .children(
                                components::status::urgency_dot(unread).map(|dot| dot.mr(4.0)),
                            ),
                    )
                    .child(
                        text(line)
                            .font(TextStyle::new(13.5, 400.0).lh(18.0))
                            .color(line_color)
                            .w_full()
                            .min_w(0.0)
                            .mt(2.0)
                            .truncate(),
                    ),
            )
    }));
    list
}

/// `SidebarList.vue:166-182` footer: the Terminals drawer toggle and the collapse button.
fn footer(s: &AppState) -> El {
    let c = ds::c();
    let open = s.shell.terminal_drawer_open;
    let count = s.project_processes().len();
    row()
        .key("sb-footer")
        .w_full()
        .pt(8.0)
        .px(4.0)
        .gap(2.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
        .child(
            row()
                .key("sb-terminals")
                .role("button")
                .label("Toggle terminals drawer")
                .help("Terminals  Ctrl+`")
                .checked(open)
                .focusable(true)
                .h(32.0)
                .px(8.0)
                .gap(6.0)
                .radius(r::TAB)
                .center_y()
                .fill(if open {
                    c.primary.alpha(0.10)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if open {
                    c.primary.alpha(0.10)
                } else {
                    c.muted.alpha(0.50)
                })
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.toggle_terminal_drawer();
                })
                .child(icon(&icons::SQUARE_TERMINAL, 16.0).color(if open {
                    c.primary
                } else {
                    c.text_muted
                }))
                .child(
                    text("Terminals")
                        .font(ty::sub_135())
                        .color(if open { c.primary } else { c.text_muted })
                        .single_line(),
                )
                .children((count > 0).then(|| {
                    text(count.to_string())
                        .font(ty::caption())
                        .color(c.text_muted.alpha(0.75))
                        .single_line()
                })),
        )
        .child(spacer())
        .child(
            ghost_btn("sb-collapse", &icons::PANEL_LEFT_CLOSE, "Hide sidebar", 28.0, |st| {
                st.toggle_sidebar_collapsed()
            })
            .radius(r::TAB),
        )
}

/// A ghost icon button (`h-8 w-8 rounded-lg`), transparent at rest.
fn ghost_btn(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    size: f32,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .w(size)
        .h(size)
        .radius(r::LG)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.chip_bg)
        .press_fill(c.chip_hover)
        .press_scale(0.95)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(glyph, if size <= 28.0 { 14.0 } else { 16.0 }).color(c.text_muted))
}

/// A row's resting fill: selected `bg-primary/10`, else transparent (never an opaque fill
/// under a translucent hover); rows needing the user carry a [`components::status::tab_wash`].
fn row_rest(selected: bool) -> Color {
    let c = ds::c();
    if selected {
        c.row_active
    } else {
        Color::TRANSPARENT
    }
}

fn row_hover(selected: bool) -> Color {
    let c = ds::c();
    if selected {
        c.row_active
    } else {
        c.muted.alpha(0.50)
    }
}

/// The family tree for one agent: its subagents at any depth, in spawn order.
fn children_of<'a>(scope: &[&'a SessionEntry], parent: &str) -> Vec<&'a SessionEntry> {
    scope
        .iter()
        .copied()
        .filter(|sess| sess.parent_id.as_deref() == Some(parent))
        .collect()
}

/// Every subagent below `parent`, at any depth.
fn descendants<'a>(scope: &[&'a SessionEntry], parent: &str) -> Vec<&'a SessionEntry> {
    let mut out = Vec::new();
    for child in children_of(scope, parent) {
        out.push(child);
        out.extend(descendants(scope, &child.id));
    }
    out
}

/// `projectOverview.ts` `agentState` folded over a project's agents for its logo's status bar:
/// any agent at a prompt or failed makes the project wait; otherwise any working agent makes
/// it work. Native children contribute to their owning session's state.
fn project_agent_state(s: &AppState, project_id: &str) -> Option<ProjectAgentState> {
    let hidden = s.closing_sessions();
    let agents = s
        .sessions
        .iter()
        .filter(|x| x.project_id == project_id && !hidden.contains(&x.id));
    let mut working = false;
    for sess in agents {
        if session_attention(sess) || sess.native_tasks().any(native_task_attention) {
            return Some(ProjectAgentState::Waiting);
        }
        working |= sess.activity.is_working() || sess.native_tasks().any(native_task_working);
    }
    working.then_some(ProjectAgentState::Working)
}

/// Whether a family's (or subagent's) idle subagents show. Families start folded, so
/// `nav.sidebar.folded_families` holds the ones opened by hand (`toggle_family` flips
/// membership either way).
fn family_open(s: &AppState, id: &str) -> bool {
    s.nav.sidebar.folded_families.contains(id)
}

/// Whether a subagent keeps its row in a folded family: it is at work or needs the user.
fn holds_row(sess: &SessionEntry) -> bool {
    session_attention(sess) || row_activity(sess).is_working()
}

fn native_fold_id(session_id: &str, task_id: &str) -> String {
    format!("native:{session_id}:{task_id}")
}

/// Native children below the managed session, not including the session itself.
fn family_native_holds(sess: &SessionEntry) -> bool {
    sess.native_tasks().any(native_task_holds_row)
}

fn family_native_count(sess: &SessionEntry) -> usize {
    sess.native_tasks().count()
}

/// The path from the selected native child up to its native root, when it belongs to `sess`.
fn selected_native_path(s: &AppState, sess: &SessionEntry) -> Option<Vec<String>> {
    if s.tab != Tab::Conversation || s.selected_session_id.as_deref() != Some(sess.id.as_str()) {
        return None;
    }
    let mut id = s.selected_native_agent()?.to_owned();
    let mut path = vec![id.clone()];
    while let Some(parent) = sess
        .native_tasks()
        .find(|task| task.id == id)
        .and_then(|task| task.native_agent.as_ref())
        .and_then(|agent| agent.parent_native_id.clone())
    {
        path.push(parent.clone());
        id = parent;
        if path.len() > 64 {
            break;
        }
    }
    Some(path)
}

/// The subagents below one row, split by what folding the idle ones leaves on screen.
struct Members<'a> {
    /// Direct subagents with a row, in spawn order.
    shown: Vec<&'a SessionEntry>,
    /// Every subagent folded away, at any depth.
    hidden: Vec<&'a SessionEntry>,
    /// Direct native children with a row, in spawn order.
    natives: Vec<&'a Task>,
    /// How many the toggle shows or hides.
    idle: usize,
    open: bool,
}

/// Native children below one native row or a managed session, split by folding.
struct NativeMembers<'a> {
    shown: Vec<&'a Task>,
    idle: usize,
    open: bool,
}

fn native_members_of<'a>(
    s: &AppState,
    sess: &'a SessionEntry,
    parent: Option<&str>,
    native_path: Option<&[String]>,
) -> NativeMembers<'a> {
    let open = match parent {
        Some(id) => family_open(s, &native_fold_id(&sess.id, id)),
        None => family_open(s, &sess.id),
    };
    let on_path = |task: &Task| native_path.is_some_and(|p| p.contains(&task.id));
    let kids = match parent {
        Some(id) => sess.native_children_of(id),
        None => sess.native_root_tasks(),
    };
    let mut out = NativeMembers {
        shown: Vec::new(),
        idle: 0,
        open,
    };
    for kid in kids {
        let below = sess.native_descendants_of(&kid.id);
        let idle = !native_task_holds_row(kid) && !below.iter().any(|x| native_task_holds_row(x));
        if idle && (open || !on_path(kid)) {
            out.idle += 1 + below.len();
        }
        if open || !idle || on_path(kid) {
            out.shown.push(kid);
        }
    }
    out
}

/// Folded, a family still shows each subagent that is at work, needs the user or is open in
/// the workspace, along with whichever subagents lead down to it.
fn members_of<'a>(
    s: &AppState,
    scope: &[&'a SessionEntry],
    parent: &str,
    path: Option<&[String]>,
) -> Members<'a> {
    let open = family_open(s, parent);
    let on_path = |kid: &SessionEntry| path.is_some_and(|p| p.contains(&kid.id));
    let mut out = Members {
        shown: Vec::new(),
        hidden: Vec::new(),
        natives: Vec::new(),
        idle: 0,
        open,
    };
    for kid in children_of(scope, parent) {
        let below = descendants(scope, &kid.id);
        let native_below =
            std::iter::once(kid).chain(below.iter().copied()).any(family_native_holds);
        let idle = !holds_row(kid) && !native_below && !below.iter().any(|x| holds_row(x));
        if idle && (open || !on_path(kid)) {
            out.idle += 1
                + below.len()
                + std::iter::once(kid)
                    .chain(below.iter().copied())
                    .map(family_native_count)
                    .sum::<usize>();
        }
        if open || !idle || on_path(kid) {
            out.shown.push(kid);
        } else {
            out.hidden.push(kid);
            out.hidden.extend(below);
        }
    }
    if let Some(sess) = scope.iter().copied().find(|x| x.id == parent) {
        let native_path = selected_native_path(s, sess);
        let native = native_members_of(s, sess, None, native_path.as_deref());
        out.idle += native.idle;
        out.natives = native.shown;
    }
    out
}

/// The unread dot for a row: its own and its servers', plus those of the subagents folded
/// away under it. A row already marked as needing the user shows none.
fn row_unread(s: &AppState, sess: &SessionEntry, members: &Members) -> Option<NotificationUrgency> {
    if session_attention(sess) {
        return None;
    }
    std::iter::once(sess)
        .chain(members.hidden.iter().copied())
        .flat_map(|x| {
            std::iter::once(s.unread_urgency(&x.process_id)).chain(
                s.owned_processes(&x.process_id).into_iter().map(|p| s.unread_urgency(&p.id)),
            )
        })
        .flatten()
        .max()
}

/// The `6 idle ›` toggle at the end of a row's details.
fn member_toggle(sess: &SessionEntry, members: &Members) -> Option<El> {
    let c = ds::c();
    let idle = members.idle;
    if idle == 0 {
        return None;
    }
    let noun = if idle == 1 { "subagent" } else { "subagents" };
    let label = format!("{} {idle} idle {noun}", if members.open { "Hide" } else { "Show" });
    let id = sess.id.clone();
    Some(
        detail_button(format!("sess-fam-{}", sess.id), label)
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.animated();
                st.toggle_family(&id);
            })
            .child(
                text(format!("{idle} idle"))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(
                icon(
                    if members.open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    10.0,
                )
                .color(c.text_muted),
            ),
    )
}

/// The `N idle ›` toggle for a native child's own nested children.
fn native_member_toggle(sess: &SessionEntry, task: &Task, members: &NativeMembers) -> Option<El> {
    let c = ds::c();
    let idle = members.idle;
    if idle == 0 {
        return None;
    }
    let noun = if idle == 1 { "subagent" } else { "subagents" };
    let label = format!("{} {idle} idle {noun}", if members.open { "Hide" } else { "Show" });
    let fold_id = native_fold_id(&sess.id, &task.id);
    Some(
        detail_button(format!("native-fam-{}-{}", sess.id, task.id), label)
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.animated();
                st.toggle_family(&fold_id);
            })
            .child(
                text(format!("{idle} idle"))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(
                icon(
                    if members.open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    10.0,
                )
                .color(c.text_muted),
            ),
    )
}

/// A pressable part of a row's details: its hit area reaches past the text without moving it.
fn detail_button(key: String, label: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .h(20.0)
        .px(4.0)
        .mx(-4.0)
        .gap(2.0)
        .radius(r::BASE)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(ds::c().chip_hover)
}

/// The path from the open thread up to its root.
fn selected_path(s: &AppState) -> Option<Vec<String>> {
    if s.tab != Tab::Conversation {
        return None;
    }
    let mut id = s.selected_session_id.clone()?;
    let mut path = vec![id.clone()];
    while let Some(parent) =
        s.sessions.iter().find(|x| x.id == id).and_then(|x| x.parent_id.clone())
    {
        path.push(parent.clone());
        id = parent;
        if path.len() > 64 {
            break;
        }
    }
    Some(path)
}

/// `SidebarFamily.vue` + `styles.css` `.sidebar-tree`: members hang off a 1px `white/8%` line,
/// each with a 9px stub into its status glyph; the last member's line stops at its stub.
fn family(s: &AppState, scope: &[&SessionEntry], sess: &SessionEntry) -> El {
    let parent_host = if s.nav.sidebar.all_agents {
        s.projects.iter().find(|p| p.id == sess.project_id).and_then(|p| p.host.clone())
    } else {
        s.active_project().and_then(|p| p.host.clone())
    };
    let path = selected_path(s);
    let path = path.as_deref();
    let kids = members_of(s, scope, &sess.id, path);
    crate::motion::apply_accordion(
        col()
            .key(format!("sb-family-{}", sess.id))
            .w_full()
            .child(agent_row(s, scope, sess, &kids, parent_host.as_deref(), path, false))
            .children(member_tree(s, scope, sess, &kids, 1, path)),
    )
}

/// `SidebarNode.vue`: the members shown below `parent`, indented on the tree line up to
/// `MAX_INDENT_DEPTH` (5); deeper members stay at that indent.
fn member_tree(
    s: &AppState,
    scope: &[&SessionEntry],
    parent: &SessionEntry,
    kids: &Members,
    depth: usize,
    path: Option<&[String]>,
) -> Option<El> {
    const MAX_INDENT_DEPTH: usize = 5;
    let c = ds::c();
    let total = kids.shown.len() + kids.natives.len();
    let last = total.checked_sub(1)?;
    let indent = depth <= MAX_INDENT_DEPTH;
    let native_path = selected_native_path(s, parent);
    let native_path = native_path.as_deref();
    let mut members: Vec<El> = Vec::with_capacity(total);
    for (i, kid) in kids.shown.iter().enumerate() {
        let below = members_of(s, scope, &kid.id, path);
        let mut member =
            col()
                .key(format!("sb-member-{}", kid.id))
                .w_full()
                .pl(if indent { 4.0 } else { 0.0 });
        if indent {
            let vertical = if i == last {
                el().pin(Some(0.0), Some(0.0), None, None).w(1.0).h(17.0)
            } else {
                el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(1.0)
            };
            member = member.child(vertical.fill(c.tree_line).a11y_hidden()).child(
                el().pin(Some(1.0), Some(16.0), None, None)
                    .w(9.0)
                    .h(1.0)
                    .fill(c.tree_line)
                    .a11y_hidden(),
            );
        }
        member = member
            .child(agent_row(s, scope, kid, &below, parent.host.as_deref(), path, true))
            .children(member_tree(s, scope, kid, &below, depth + 1, path));
        members.push(crate::motion::apply_accordion(member));
    }
    for (offset, task) in kids.natives.iter().copied().enumerate() {
        let i = kids.shown.len() + offset;
        let below = native_members_of(s, parent, Some(&task.id), native_path);
        let mut member = col()
            .key(format!("sb-member-native-{}-{}", parent.id, task.id))
            .w_full()
            .pl(if indent { 4.0 } else { 0.0 });
        if indent {
            let vertical = if i == last {
                el().pin(Some(0.0), Some(0.0), None, None).w(1.0).h(17.0)
            } else {
                el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(1.0)
            };
            member = member.child(vertical.fill(c.tree_line).a11y_hidden()).child(
                el().pin(Some(1.0), Some(16.0), None, None)
                    .w(9.0)
                    .h(1.0)
                    .fill(c.tree_line)
                    .a11y_hidden(),
            );
        }
        member = member
            .child(native_row(
                s,
                parent,
                task,
                &below,
                parent.host.as_deref(),
                path,
                native_path,
                true,
            ))
            .children(native_member_tree(
                s,
                parent,
                task,
                &below,
                depth + 1,
                path,
                native_path,
            ));
        members.push(crate::motion::apply_accordion(member));
    }
    Some(
        col()
            .key(format!("sb-tree-{}", parent.id))
            .animated_changes()
            .growth(rune::GrowthSpec::default())
            .w_full()
            .pl(if indent { 16.0 } else { 0.0 })
            .children(members),
    )
}

/// The native children below one native child, indented like the managed tree.
fn native_member_tree(
    s: &AppState,
    sess: &SessionEntry,
    parent: &Task,
    kids: &NativeMembers,
    depth: usize,
    path: Option<&[String]>,
    native_path: Option<&[String]>,
) -> Option<El> {
    const MAX_INDENT_DEPTH: usize = 5;
    let c = ds::c();
    let last = kids.shown.len().checked_sub(1)?;
    let indent = depth <= MAX_INDENT_DEPTH;
    let members: Vec<El> = kids
        .shown
        .iter()
        .copied()
        .enumerate()
        .map(|(i, kid)| {
            let below = native_members_of(s, sess, Some(&kid.id), native_path);
            let mut member = col()
                .key(format!("sb-member-native-{}-{}", sess.id, kid.id))
                .w_full()
                .pl(if indent { 4.0 } else { 0.0 });
            if indent {
                let vertical = if i == last {
                    el().pin(Some(0.0), Some(0.0), None, None).w(1.0).h(17.0)
                } else {
                    el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(1.0)
                };
                member = member.child(vertical.fill(c.tree_line).a11y_hidden()).child(
                    el().pin(Some(1.0), Some(16.0), None, None)
                        .w(9.0)
                        .h(1.0)
                        .fill(c.tree_line)
                        .a11y_hidden(),
                );
            }
            member = member
                .child(native_row(
                    s,
                    sess,
                    kid,
                    &below,
                    sess.host.as_deref(),
                    path,
                    native_path,
                    true,
                ))
                .children(native_member_tree(s, sess, kid, &below, depth + 1, path, native_path));
            crate::motion::apply_accordion(member)
        })
        .collect();
    Some(
        col()
            .key(format!("sb-tree-native-{}-{}", sess.id, parent.id))
            .animated_changes()
            .growth(rune::GrowthSpec::default())
            .w_full()
            .pl(if indent { 16.0 } else { 0.0 })
            .children(members),
    )
}

/// One native child row: read-only, selecting it opens its own output. It has no managed
/// session actions (no context menu, close request or timer).
fn native_row(
    s: &AppState,
    sess: &SessionEntry,
    task: &Task,
    members: &NativeMembers,
    parent_host: Option<&str>,
    path: Option<&[String]>,
    native_path: Option<&[String]>,
    subagent: bool,
) -> El {
    let c = ds::c();
    let own = native_task_activity(task);
    let working = native_task_working(task)
        || sess.native_descendants_of(&task.id).iter().any(|x| native_task_working(x));
    let marked = own.is_mark();
    let selected = s.tab == Tab::Conversation
        && s.selected_session_id.as_deref() == Some(sess.id.as_str())
        && s.selected_native_agent() == Some(task.id.as_str());
    let on_path = native_path.is_some_and(|p| p.contains(&task.id));
    let leading = components::status_dot(if !marked && working {
        AgentActivity::Working
    } else {
        own
    })
    .key(format!("native-status-{}-{}", sess.id, task.id));
    let title_color = if selected {
        c.primary
    } else if subagent && path.is_some() && !on_path {
        c.text_muted.alpha(0.80)
    } else {
        c.text_soft
    };
    let title = row()
        .key(format!("native-line-{}-{}", sess.id, task.id))
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .gap(6.0)
        .center_y()
        .child(
            text(task.label.clone())
                .key(format!("native-title-{}-{}", sess.id, task.id))
                .font(ty::ui_row())
                .color(title_color)
                .group_color(if selected { c.primary } else { c.text_soft })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    let mut details = row()
        .key(format!("native-details-{}-{}", sess.id, task.id))
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .gap(6.0)
        .center_y()
        .child(
            text(format!("{} · Read only", harness_label(&sess.harness)))
                .font(ty::caption())
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    if let Some(host) = sess.host.as_deref().filter(|h| Some(*h) != parent_host) {
        details = details
            .child(text("·").font(ty::caption()).color(c.text_faint).single_line().a11y_hidden())
            .child(
                components::host_badge(host).key(format!("native-host-{}-{}", sess.id, task.id)),
            );
    }
    if let Some(toggle) = native_member_toggle(sess, task, members) {
        details = details
            .child(text("·").font(ty::caption()).color(c.text_faint).single_line().a11y_hidden())
            .child(toggle);
    }
    let session_id = sess.id.clone();
    let task_id = task.id.clone();
    row()
        .key(format!("native-{}-{}", sess.id, task.id))
        .hover_group()
        .role("button")
        .label(task.label.clone())
        .focusable(true)
        .press_on_return()
        .w_full()
        .min_w(0.0)
        .min_h(sz::SIDEBAR_ROW_H)
        .px(8.0)
        .py(7.0)
        .gap(10.0)
        .radius(r::TAB)
        .items_start()
        .fill(row_rest(selected))
        .hover_fill(row_hover(selected))
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_native_agent(&session_id, &task_id);
        })
        .children(
            components::status::tab_wash(
                if native_task_attention(task) {
                    AgentActivity::Error
                } else {
                    own
                },
                WashSide::Start,
            )
            .filter(|_| native_task_attention(task))
            .map(|wash| wash.key(format!("native-wash-{}-{}", sess.id, task.id))),
        )
        .child(
            row()
                .key(format!("native-lead-{}-{}", sess.id, task.id))
                .w(16.0)
                .h(20.0)
                .center()
                .child(leading),
        )
        .child(col().grow(1.0).min_w(0.0).child(title).child(details))
}

/// The servers a thread runs, as `:5331`, the process's name or a count; pressing it opens the
/// terminal. Alone on its line it reads `Server on :5331`.
fn server_link(s: &AppState, sess: &SessionEntry, alone: bool) -> Option<El> {
    let c = ds::c();
    let owned = s.owned_processes(&sess.process_id);
    let first = owned.first()?;
    let (label, help) = if owned.len() == 1 {
        let label = match command_port(&first.command) {
            Some(port) if alone => format!("Server on :{port}"),
            Some(port) => format!(":{port}"),
            None => first.name.clone(),
        };
        (label, format!("Open {} terminal", first.name))
    } else {
        let label = format!("{} processes", owned.len());
        (label.clone(), format!("{} running processes", owned.len()))
    };
    let pty = first.pty_process_id.clone();
    let project = first.project_id.clone();
    Some(
        detail_button(format!("sb-server-{}", sess.id), help)
            .min_w(0.0)
            .shrink()
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                let full_page = st.tab == Tab::Terminal;
                if st.selected_project_id.as_deref() != Some(project.as_str()) {
                    st.select_project(&project);
                }
                if full_page {
                    st.select_pty(&pty);
                } else {
                    st.select_drawer_pty(&pty);
                }
            })
            .child(
                text(label)
                    .font(ty::caption())
                    .color(c.text_muted)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            ),
    )
}

/// A row's quiet second line: its status label, snooze, paired host, servers and idle
/// subagents. A row with none of them has no second line.
fn row_details(
    s: &AppState,
    sess: &SessionEntry,
    members: &Members,
    parent_host: Option<&str>,
) -> Option<El> {
    let c = ds::c();
    let quiet = |line: String| {
        text(line)
            .font(ty::caption())
            .color(c.text_muted)
            .shrink()
            .min_w(0.0)
            .truncate()
    };
    let mut items: Vec<El> = Vec::new();
    if let Some(badge) = super::sandboxes::sidebar_badge(sess) {
        items.push(badge);
    }
    if let Some(label) = &sess.status_label {
        items.push(
            row()
                .key(format!("sess-status-{}", sess.id))
                .shrink()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(components::status_label_pill(&label.name, label.color, true))
                .child(quiet(label.name.clone())),
        );
    }
    let reminder = sess.snooze.as_ref().and_then(|z| z.reminder.clone()).filter(|r| !r.is_empty());
    if sess.is_snoozed() || reminder.is_some() {
        items.push(
            row()
                .key(format!("sess-snooze-{}", sess.id))
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .center_y()
                .children(sess.is_snoozed().then(components::snooze_indicator))
                .child(quiet(reminder.unwrap_or_else(|| "Snoozed".into()))),
        );
    }
    items.extend(
        sess.host
            .as_deref()
            .filter(|h| Some(*h) != parent_host)
            .map(|h| components::host_badge(h).key(format!("sess-host-{}", sess.id))),
    );
    let toggle = member_toggle(sess, members);
    items.extend(server_link(s, sess, items.is_empty() && toggle.is_none()));
    items.extend(toggle);
    if items.is_empty() {
        return None;
    }
    let mut line = row()
        .key(format!("sess-details-{}", sess.id))
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .gap(6.0)
        .center_y();
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            line = line.child(
                text("·").font(ty::caption()).color(c.text_faint).single_line().a11y_hidden(),
            );
        }
        line = line.child(item);
    }
    Some(line)
}

/// One agent: a status mark and its title, with everything else on lines of their own so the
/// title keeps the row's width. A row needing the user carries the amber wash, its `?` and
/// what it asks; a subagent dims while another thread is open.
///
/// The leading column is the status ring, or in Threads ("All agents") a root's project logo
/// (with a working comet circling it while busy). `?`, `✕`, `✓` and the stopped mark take the
/// column instead, moving the project logo beside the title.
fn agent_row(
    s: &AppState,
    scope: &[&SessionEntry],
    sess: &SessionEntry,
    members: &Members,
    parent_host: Option<&str>,
    path: Option<&[String]>,
    subagent: bool,
) -> El {
    let c = ds::c();
    let own = row_activity(sess);
    let marked = own.is_mark();
    let below = descendants(scope, &sess.id);
    let working = own.is_working()
        || below.iter().any(|x| row_activity(x).is_working())
        || std::iter::once(sess).chain(below.iter().copied()).any(family_native_holds);
    let selected = s.tab == Tab::Conversation
        && s.selected_session_id.as_deref() == Some(sess.id.as_str())
        && s.selected_native_agent().is_none();
    let on_path = path.is_some_and(|p| p.contains(&sess.id));
    let project = (!subagent && s.nav.sidebar.all_agents)
        .then(|| s.projects.iter().find(|p| p.id == sess.project_id))
        .flatten();

    let leading = if let Some(p) = project.filter(|_| !marked) {
        row()
            .key(format!("sess-lead-logo-{}", sess.id))
            .w(14.0)
            .h(14.0)
            .center()
            .child(
                // Under the comet the mark shrinks and dims a little, and springs back when
                // the agents settle. Only the mark moves: the slot and its hit area stay 14px.
                project_logo::project_logo(s, p, 14.0)
                    .key(format!("sess-lead-mark-{}", sess.id))
                    .scale(if working { 0.88 } else { 1.0 })
                    .scale_motion(crate::motion::INDICATOR)
                    .opacity(if working { 0.7 } else { 1.0 })
                    .opacity_motion(crate::motion::INDICATOR),
            )
            .children(working.then(|| {
                // `SidebarFamily.vue:29,214-222`: 16px StatusRing scaled 1.375× (22px)
                // orbiting the 14px project logo (`(14 - 22) / 2 = -4px`).
                icon(&icons::STATUS_RING_WORKING, 22.0)
                    .key(format!("sess-lead-comet-{}", sess.id))
                    .color(c.primary)
                    .pin(Some(-4.0), Some(-4.0), None, None)
                    .looping(LoopSpec::rotation(1.1))
            }))
    } else {
        components::status_dot(if !marked && working {
            AgentActivity::Working
        } else {
            own
        })
        .key(format!("sess-lead-status-{}", sess.id))
    };

    let title_color = if selected {
        c.primary
    } else if subagent && path.is_some() && !on_path {
        c.text_muted.alpha(0.80)
    } else {
        c.text_soft
    };
    let title =
        row()
            .key(format!("sess-line-{}", sess.id))
            .w_full()
            .min_w(0.0)
            .h(20.0)
            .gap(6.0)
            .center_y()
            // While `?`, `✕` or `✓` holds the leading column, keep the project logo beside the title.
            .children(project.filter(|_| marked).map(|p| {
                project_logo::project_logo(s, p, 15.0).key(format!("sess-proj-{}", sess.id))
            }))
            .child(
                text(sess.title.clone())
                    .key(format!("sess-title-{}", sess.id))
                    .font(if on_path && !subagent {
                        ty::ui_control()
                    } else {
                        ty::ui_row()
                    })
                    .color(title_color)
                    .group_color(if selected { c.primary } else { c.text_soft })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .children(
                components::status::urgency_dot(row_unread(s, sess, members))
                    .map(|dot| dot.key(format!("sess-unread-{}", sess.id))),
            );
    let asking = sess.asking.clone().map(|line| {
        text(line)
            .key(format!("sess-asking-{}", sess.id))
            .font(ty::tool_row())
            .color(if session_waiting(sess) {
                c.primary.alpha(0.75)
            } else {
                c.text_muted
            })
            .w_full()
            .min_w(0.0)
            .truncate()
    });

    let id = sess.id.clone();
    let (menu_id, close_id) = (id.clone(), id.clone());
    row()
        .key(format!("sess-{}", sess.id))
        .hover_group()
        .role("button")
        .label(sess.title.clone())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(sz::SIDEBAR_ROW_H)
        .px(8.0)
        .py(7.0)
        .gap(10.0)
        .radius(r::TAB)
        .items_start()
        .fill(row_rest(selected))
        .hover_fill(row_hover(selected))
        .on_hover_change({
            let id = id.clone();
            move |st: &mut AppState, inside, tx| st.thread_intent(&id, inside, tx)
        })
        .on_focus_change({
            let id = id.clone();
            move |st: &mut AppState, focused, tx| st.thread_intent(&id, focused, tx)
        })
        .on_secondary_press_local(move |st: &mut AppState, ev, _| {
            // Touch holds (Android tablets) get the bottom drawer; a mouse or pen keeps the
            // desktop menu at the pointer. Rune cancels the row press on a hold.
            st.open_sidebar_session_menu(&menu_id, ev.window(), ev.touch());
        })
        .on_middle_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.ask_close_session(&close_id);
        })
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.select_session(&id);
        })
        .children(
            components::status::tab_wash(own, WashSide::Start)
                .map(|wash| wash.key(format!("sess-wash-{}", sess.id))),
        )
        .child(
            row()
                .key(format!("sess-lead-{}", sess.id))
                .w(16.0)
                .h(20.0)
                .center()
                .child(leading),
        )
        .child(
            col().grow(1.0).min_w(0.0).child(title).children(asking).children(row_details(
                s,
                sess,
                members,
                parent_host,
            )),
        )
}

/// A group's heading (`h-8 rounded-tab px-2 text-[13.5px] font-semibold`); folded,
/// it shows who needs you and its count.
fn group_heading(
    s: &AppState,
    scope: &[&SessionEntry],
    group: ListGroup,
    sessions: &[&SessionEntry],
    first: bool,
) -> El {
    let c = ds::c();
    let open = !s.nav.sidebar.folded_groups.contains(group.id());
    let waiting = sessions
        .iter()
        .filter(|x| !x.is_snoozed() && AppState::family_waiting(scope, x))
        .count();
    row()
        .key(format!("sb-day-{}", group.id()))
        .role("button")
        .label(format!("{}, {} agents", group.label(), sessions.len()))
        .focusable(true)
        .w_full()
        .h(32.0)
        .mt(if first { 0.0 } else { 8.0 })
        .px(8.0)
        .gap(6.0)
        .radius(r::TAB)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.5))
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.toggle_list_group(group);
        })
        .child(
            icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                14.0,
            )
            .color(c.text_muted),
        )
        .child(
            text(group.label())
                .font(ty::day_heading())
                .color(if open {
                    c.primary.alpha(0.90)
                } else {
                    c.text_muted
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children((!open && waiting > 0).then(|| {
            text(format!("{waiting} need you"))
                .font(ty::caption())
                .color(c.amber_badge)
                .single_line()
        }))
        .child(
            text(sessions.len().to_string())
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
}

/// The rows of the agent lists (the desktop sidebar's `sb-sessions`, the phone's
/// `m-thread-rows`) top to bottom: day headings, project sub-headings and families, by id.
/// Compared across a change by [`animate_agent_reorder`]. The list's context comes first, so
/// switching project, Threads or the phone's scope never reads as a reorder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AgentListOrder {
    context: (Option<String>, bool),
    pub(crate) desktop: Vec<String>,
    pub(crate) phone: Vec<String>,
}

fn list_rows(s: &AppState, scope: &[&SessionEntry], all: bool) -> Vec<String> {
    let mut rows = Vec::new();
    for section in s.sidebar_sections(scope, all) {
        let Some(heading) = section.group else {
            rows.extend(section.roots().map(|x| format!("fam:{}", x.id)));
            continue;
        };
        rows.push(format!("day:{}", heading.id()));
        if s.nav.sidebar.folded_groups.contains(heading.id()) {
            continue;
        }
        for group in &section.groups {
            if let Some(pid) = group.project_id.as_deref() {
                rows.push(format!("proj:{}:{pid}", heading.id()));
            }
            rows.extend(group.roots.iter().map(|x| format!("fam:{}", x.id)));
        }
    }
    rows
}

pub(crate) fn agent_list_order(s: &AppState) -> AgentListOrder {
    let desktop = list_rows(s, &s.sidebar_scope(), s.nav.sidebar.all_agents);
    // `mobile::threads_section`: with no project open the phone lists every project's agents.
    let phone = if s.nav.sidebar.all_agents || s.active_project().is_some() {
        Vec::new()
    } else {
        list_rows(s, &s.threads_scope(), true)
    };
    AgentListOrder {
        context: (s.selected_project_id.clone(), s.nav.sidebar.all_agents),
        desktop,
        phone,
    }
}

/// Whether rows both lists hold changed places relative to each other. Rows that only came
/// or went don't count: growth carries those.
fn rows_reordered(before: &[String], after: &[String]) -> bool {
    let at: std::collections::HashMap<&str, usize> =
        before.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
    let kept: Vec<usize> = after.iter().filter_map(|k| at.get(k.as_str()).copied()).collect();
    kept.windows(2).any(|w| w[0] > w[1])
}

/// `SidebarList.vue`'s `slideFrom` watch: when a change reorders the agent list in place,
/// ask for an animated commit so its growth stack slides the rows (`sb-sessions`,
/// `m-thread-rows`; Rune lands it at once under reduced motion). Live updates otherwise
/// commit unprompted and the rows jump. Anything else, including a first load, a switch of
/// list and rows that only come or go, leaves the commit as it was. Returns whether it asked.
pub(crate) fn animate_agent_reorder(
    before: &AgentListOrder,
    s: &AppState,
    tx: &mut rune::Tx,
) -> bool {
    let after = agent_list_order(s);
    let reordered = before.context == after.context
        && (rows_reordered(&before.desktop, &after.desktop)
            || rows_reordered(&before.phone, &after.phone));
    if reordered {
        tx.animated();
    }
    reordered
}

/// The Agents list: project families, or All agents by day; "Needs you" narrows it to the
/// families waiting on the user (leaving out snoozed ones), each with its tree.
fn agents_list(s: &AppState) -> El {
    let c = ds::c();
    let view = &s.nav.sidebar;
    let scope = s.sidebar_scope();

    let mut list = col()
        .key("sb-sessions")
        .animated_changes()
        .growth(rune::GrowthSpec::default())
        .w_full()
        .gap(2.0);
    if view.all_agents {
        list = list.children(snoozed_projects(s));
    }

    if scope.is_empty() {
        return list.child(
            text("No agents running")
                .font(ty::body())
                .color(c.text_muted)
                .px(10.0)
                .py(8.0)
                .wrap(),
        );
    }

    let sections = s.sidebar_sections(&scope, view.all_agents);
    if sections.iter().all(SidebarSection::is_empty) {
        let empty = if view.only_waiting {
            "Nothing needs you right now"
        } else {
            "No agents to show"
        };
        return list
            .child(text(empty).font(ty::body()).color(c.text_muted).px(10.0).py(8.0).wrap());
    }

    let mut first = true;
    for section in &sections {
        let Some(heading) = section.group else {
            list = list.children(section.roots().map(|sess| family(s, &scope, sess)));
            continue;
        };
        let roots: Vec<&SessionEntry> = section.roots().collect();
        list = list.child(group_heading(s, &scope, heading, &roots, first));
        first = false;
        if view.folded_groups.contains(heading.id()) {
            continue;
        }
        for group in &section.groups {
            if let Some(pid) = group.project_id.as_deref() {
                list = list.child(project_subheading(s, heading, pid, group.roots.len()));
            }
            list = list.children(group.roots.iter().map(|sess| family(s, &scope, sess)));
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use crate::state::{AppState, SidebarMode, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn tap(rt: &mut Runtime<AppState>, key: &str) {
        let [x, y, w, h] = find(rt, key).unwrap_or_else(|| panic!("{key}")).target;
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(rt);
    }

    fn inside(r: [f32; 4], vw: f32, vh: f32) -> bool {
        r[0] >= 0.0 && r[1] >= 0.0 && r[0] + r[2] <= vw + 0.5 && r[1] + r[3] <= vh + 0.5
    }

    #[test]
    fn project_menu_opens_rename_logo_snooze_and_remove_dialogs() {
        use crate::state::shell::ProjectAction;

        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        let (vw, vh) = (1280.0, 800.0);
        let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(false, 1.0));
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);

        tap(&mut rt, "sb-project-menu");
        for key in ["sb-pm-rename", "sb-pm-logo", "sb-pm-snooze", "sb-pm-remove"] {
            assert!(find(&rt, key).is_some(), "{key} in the project menu");
        }

        tap(&mut rt, "sb-pm-rename");
        assert!(find(&rt, "project-rename-name").is_some());
        if let Some(ProjectAction::Rename(form)) = rt.state.shell.project_action.as_mut() {
            form.name.replace_text("Renamed project");
        }
        rt.state.submit_project_rename();
        settle(&mut rt);
        assert_eq!(rt.state.active_project().unwrap().name, "Renamed project");
        assert!(rt.state.shell.project_action.is_none());

        tap(&mut rt, "sb-project-menu");
        tap(&mut rt, "sb-pm-snooze");
        assert!(find(&rt, "project-snooze-choices").is_some());
        tap(&mut rt, "project-snooze-1h");
        assert!(
            rt.state
                .shell
                .project_snoozes
                .contains_key(&rt.state.selected_project_id.clone().unwrap())
        );
        assert!(rt.state.shell.project_action.is_none());

        // A snoozed project offers Wake instead.
        tap(&mut rt, "sb-project-menu");
        assert!(find(&rt, "sb-pm-wake").is_some());
        tap(&mut rt, "sb-pm-wake");
        assert!(rt.state.shell.project_snoozes.is_empty());

        // Remove asks first, then leaves the next project selected.
        let removed = rt.state.selected_project_id.clone().unwrap();
        tap(&mut rt, "sb-project-menu");
        tap(&mut rt, "sb-pm-remove");
        assert!(matches!(
            rt.state.shell.project_action,
            Some(ProjectAction::Remove(_))
        ));
        rt.state.submit_project_remove();
        settle(&mut rt);
        assert!(!rt.state.projects.iter().any(|p| p.id == removed));
        assert_ne!(rt.state.selected_project_id.as_deref(), Some(removed.as_str()));
    }

    #[test]
    fn project_custom_snooze_rejects_empty_and_past_times() {
        let mut state = AppState::demo();
        state.open_project_snooze("proj_patterm");
        state.submit_project_snooze_custom();
        if let Some(crate::state::shell::ProjectAction::Snooze(form)) =
            state.shell.project_action.as_mut()
        {
            assert!(form.error.as_deref().unwrap_or("").contains("Choose a time"));
            form.custom.replace_text("2000-01-01 09:00");
        }
        state.submit_project_snooze_custom();
        if let Some(crate::state::shell::ProjectAction::Snooze(form)) =
            state.shell.project_action.as_mut()
        {
            assert!(
                form.error.as_deref().unwrap_or("").contains("future"),
                "a past time is refused"
            );
        }
    }

    #[test]
    fn threads_heading_opens_view_options_that_regroup_the_list() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.choose_sidebar_mode(SidebarMode::Threads);
        let (vw, vh) = (1280.0, 800.0);
        let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(false, 1.0));
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);
        assert!(find(&rt, "sb-day-today").is_some(), "Threads groups by day");

        tap(&mut rt, "sb-view-options");
        assert!(rt.state.nav.sidebar.view_options_open);
        for key in [
            "sb-vo-day",
            "sb-vo-project",
            "sb-vo-sort",
            "sb-vo-hide-working",
        ] {
            let r = find(&rt, key).unwrap_or_else(|| panic!("{key} listed")).target;
            assert!(inside(r, vw, vh), "{key} inside the viewport: {r:?}");
        }
        let day = find(&rt, "sb-vo-day").unwrap().target;
        let project = find(&rt, "sb-vo-project").unwrap().target;
        assert!(project[1] > day[1], "Then by project sits under Group by day");

        // Then by project: each day gets project sub-headings; the menu stays open.
        tap(&mut rt, "sb-vo-project");
        assert!(rt.state.nav.sidebar.group_by_project && rt.state.nav.sidebar.view_options_open);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("sb-day-today-project-"))),
            "today splits by project"
        );

        // Group by day off: one flat list, and Then by project leaves the menu.
        tap(&mut rt, "sb-vo-day");
        assert!(find(&rt, "sb-day-today").is_none(), "no day headings");
        assert!(find(&rt, "sb-vo-project").is_none());

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(!rt.state.nav.sidebar.view_options_open, "Escape closes the menu");
    }

    fn right_click(rt: &mut Runtime<AppState>, key: &str) {
        let [x, y, w, h] = find(rt, key).unwrap_or_else(|| panic!("{key}")).target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        rt.secondary_down(x + w * 0.5, y + h * 0.5);
        rt.secondary_up(x + w * 0.5, y + h * 0.5);
        settle(rt);
    }

    #[test]
    fn desktop_row_context_menu_actions_keep_selection_and_dismiss_cleanly() {
        use crate::state::shell::ConfirmAction;

        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        state.nav.sidebar.folded_families.insert("sess_rune_spike".into());
        let clipboard = rune::clipboard::memory();
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.use_clipboard(&clipboard);
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);
        let selected = rt.state.selected_session_id.clone();
        let tab = rt.state.tab;

        right_click(&mut rt, "sess-sess_rune_spike");
        assert!(
            rt.state.shell.sidebar_menu.is_some(),
            "right-click opens the row menu"
        );
        assert_eq!(rt.state.selected_session_id, selected, "opening a menu never selects");
        assert_eq!(rt.state.tab, tab);
        for key in [
            "sb-ctx-rename",
            "sb-ctx-snooze",
            "sb-ctx-timer",
            "sb-ctx-members",
            "sb-ctx-copy-id",
            "sb-ctx-close",
        ] {
            let r = find(&rt, key).unwrap_or_else(|| panic!("{key} in the row menu")).target;
            assert!(inside(r, 1280.0, 800.0), "{key} inside the desktop viewport: {r:?}");
        }
        tap(&mut rt, "sb-ctx-copy-id");
        assert_eq!(clipboard.text().unwrap().as_str(), "agent_1");
        assert!(
            rt.state.shell.sidebar_menu.is_none(),
            "choosing an item closes the menu"
        );
        assert_eq!(rt.state.selected_session_id, selected);

        // Status opens its labels beside the menu, and picking one pins it.
        right_click(&mut rt, "sess-sess_rune_spike");
        tap(&mut rt, "sb-ctx-status");
        let label = rt.state.settings.labels[1].clone();
        let choice = format!("sb-ctx-status-{}", label.id);
        for key in [choice.as_str(), "sb-ctx-status-clear"] {
            let r = find(&rt, key).unwrap_or_else(|| panic!("{key} in the submenu")).target;
            assert!(inside(r, 1280.0, 800.0), "{key} inside the desktop viewport: {r:?}");
        }
        tap(&mut rt, &choice);
        let pinned = |rt: &Runtime<AppState>| {
            let session = rt.state.sessions.iter().find(|s| s.id == "sess_rune_spike").unwrap();
            session.status_label.as_ref().map(|label| label.name.clone())
        };
        assert!(rt.state.shell.sidebar_menu.is_none());
        assert_eq!(pinned(&rt), Some(label.name));

        // Hide idle subagents folds the family without selecting it.
        right_click(&mut rt, "sess-sess_rune_spike");
        assert!(find(&rt, "sess-sess_review").is_some(), "family is open");
        tap(&mut rt, "sb-ctx-members");
        assert!(
            find(&rt, "sess-sess_snap").is_none(),
            "idle subagents fold from the menu"
        );
        assert!(find(&rt, "sess-sess_review").is_some(), "one at work stays in view");
        assert_eq!(rt.state.selected_session_id, selected);
        rt.update(|s, _| {
            s.nav.sidebar.folded_families.insert("sess_rune_spike".into());
        });
        settle(&mut rt);

        // A subagent row has the same actions; Close asks first and leaves selection alone.
        right_click(&mut rt, "sess-sess_review");
        assert!(find(&rt, "sb-ctx-rename").is_some());
        assert!(
            find(&rt, "sb-ctx-members").is_none(),
            "a leaf subagent has no members action"
        );
        tap(&mut rt, "sb-ctx-close");
        assert!(rt.state.shell.sidebar_menu.is_none());
        assert_eq!(rt.state.selected_session_id, selected);
        match &rt.state.shell.confirm {
            Some(crate::state::shell::ConfirmDialog {
                action: ConfirmAction::CloseSession { session_id, .. },
                ..
            }) => assert_eq!(session_id, "sess_review"),
            other => panic!("expected close confirmation, got {other:?}"),
        }
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(
            rt.state.shell.confirm.is_none(),
            "Escape cancels the close confirmation"
        );
        assert_eq!(rt.state.selected_session_id, selected);

        // Escape closes the menu and returns focus to its row; outside presses dismiss too.
        tap(&mut rt, "sess-sess_review");
        settle(&mut rt);
        let focused = rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
        assert_eq!(focused.as_deref(), Some("sess-sess_review"));
        rt.key(KeyEvent {
            key: Key::ContextMenu,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(
            rt.state.shell.sidebar_menu.is_some(),
            "the Menu key opens the focused row's menu"
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(rt.state.shell.sidebar_menu.is_none());
        let focused = rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
        assert_eq!(
            focused.as_deref(),
            Some("sess-sess_review"),
            "focus returns to the row"
        );

        let after_menu = rt.state.selected_session_id.clone();
        right_click(&mut rt, "sess-sess_review");
        assert!(rt.state.shell.sidebar_menu.is_some());
        rt.pointer_down(700.0, 500.0);
        rt.pointer_up(700.0, 500.0);
        settle(&mut rt);
        assert!(
            rt.state.shell.sidebar_menu.is_none(),
            "outside press dismisses the menu"
        );
        assert_eq!(rt.state.selected_session_id, after_menu);
    }

    #[test]
    fn row_snooze_timer_and_stale_or_remote_targets() {
        use crate::state::shell::{ProjectAction, SidebarMenuTarget};

        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        state.nav.sidebar.folded_families.insert("sess_rune_spike".into());
        let clipboard = rune::clipboard::memory();
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.use_clipboard(&clipboard);
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);

        // Set timer asks in a dialog and validates its duration inline.
        right_click(&mut rt, "sess-sess_review");
        tap(&mut rt, "sb-ctx-timer");
        assert!(rt.state.shell.sidebar_menu.is_none());
        assert!(find(&rt, "agent-timer-duration").is_some());
        rt.state.submit_sidebar_agent_timer();
        settle(&mut rt);
        assert!(
            find(&rt, "agent-timer-duration").is_some(),
            "a bad duration keeps the dialog open"
        );
        if let Some(ProjectAction::AgentTimer(form)) = rt.state.shell.project_action.as_mut() {
            form.duration.replace_text("5m");
            form.message.replace_text("Check the build");
        }
        rt.state.submit_sidebar_agent_timer();
        settle(&mut rt);
        assert!(
            rt.state.shell.project_action.is_none(),
            "demo timer closes the prompt"
        );

        // A prompt left open over a replaced record refuses to submit.
        right_click(&mut rt, "sess-sess_review");
        tap(&mut rt, "sb-ctx-timer");
        if let Some(ProjectAction::AgentTimer(form)) = rt.state.shell.project_action.as_mut() {
            form.duration.replace_text("1m");
        }
        rt.update(|s, _| {
            if let Some(sess) = s.sessions.iter_mut().find(|s| s.id == "sess_review") {
                sess.process_id = "agent_other".into();
            }
        });
        rt.state.submit_sidebar_agent_timer();
        assert!(matches!(
            rt.state.shell.project_action,
            Some(ProjectAction::AgentTimer(_))
        ));
        if let Some(ProjectAction::AgentTimer(form)) = rt.state.shell.project_action.as_ref() {
            assert!(form.error.as_deref().unwrap_or("").contains("no longer available"));
        }
        rt.state.close_project_action();
        rt.update(|s, _| {
            if let Some(sess) = s.sessions.iter_mut().find(|s| s.id == "sess_review") {
                sess.process_id = "agent_3".into();
            }
        });
        settle(&mut rt);

        // Snooze sleeps the agent and offers Wake next time.
        right_click(&mut rt, "sess-sess_review");
        tap(&mut rt, "sb-ctx-snooze");
        assert!(find(&rt, "agent-snooze-reminder").is_some());
        if let Some(ProjectAction::AgentSnooze(form)) = rt.state.shell.project_action.as_mut() {
            form.reminder.replace_text("After lunch");
        }
        rt.state.submit_sidebar_agent_snooze();
        settle(&mut rt);
        assert!(rt.state.shell.project_action.is_none());
        let review = rt.state.sessions.iter().find(|s| s.id == "sess_review").unwrap();
        assert!(review.is_snoozed());
        assert_eq!(
            review.snooze.as_ref().and_then(|s| s.reminder.as_deref()),
            Some("After lunch")
        );
        right_click(&mut rt, "sess-sess_review");
        assert!(find(&rt, "sb-ctx-wake").is_some(), "snoozed rows offer Wake");
        tap(&mut rt, "sb-ctx-wake");
        assert!(!rt.state.sessions.iter().find(|s| s.id == "sess_review").unwrap().is_snoozed());

        // A stale menu is built from the row's snapshot, but its action refuses a replaced target.
        right_click(&mut rt, "sess-sess_review");
        rt.update(|s, _| {
            if let Some(sess) = s.sessions.iter_mut().find(|s| s.id == "sess_review") {
                sess.process_id = "agent_replaced".into();
            }
        });
        settle(&mut rt);
        tap(&mut rt, "sb-ctx-copy-id");
        assert!(clipboard.text().is_none(), "a replaced process is never copied");
        assert!(rt.state.shell.sidebar_menu.is_none());
        right_click(&mut rt, "sess-sess_review");
        rt.update(|s, _| {
            if let Some(sess) = s.sessions.iter_mut().find(|s| s.id == "sess_review") {
                sess.process_id = "agent_replaced_again".into();
            }
        });
        settle(&mut rt);
        tap(&mut rt, "sb-ctx-close");
        assert!(rt.state.shell.confirm.is_none(), "a replaced session is never closed");
        right_click(&mut rt, "sess-sess_review");
        rt.update(|s, _| {
            if let Some(sess) = s.sessions.iter_mut().find(|s| s.id == "sess_review") {
                sess.process_id = "agent_replaced_third".into();
            }
        });
        settle(&mut rt);
        tap(&mut rt, "sb-ctx-rename");
        assert!(!rt.state.nav.palette.open, "a replaced row never opens rename");

        // Remote sessions keep identity-safe actions and omit unrelayed snooze/wake. With no
        // known permanent host id, actions and close confirmations are refused rather than
        // guessing the host.
        rt.update(|s, _| {
            s.nav.sidebar.all_agents = true;
            let target = s.open_sidebar_session_menu(
                "sess_mobile",
                rune::PointerPress { x: 20.0, y: 20.0 },
                false,
            );
            assert!(target);
        });
        settle(&mut rt);
        let menu = rt.state.shell.sidebar_menu.clone().unwrap();
        assert!(
            matches!(&menu.target, SidebarMenuTarget::Session { process_id, host: Some(host), host_id: None, .. } if process_id == "mac-studio:agent_9" && host == "mac-studio")
        );
        assert!(find(&rt, "sb-ctx-rename").is_some());
        assert!(find(&rt, "sb-ctx-copy-id").is_some());
        assert!(find(&rt, "sb-ctx-close").is_some());
        assert!(find(&rt, "sb-ctx-snooze").is_none() && find(&rt, "sb-ctx-wake").is_none());
        assert!(find(&rt, "sb-ctx-timer").is_some());
        let surface = find(&rt, "sb-ctx-menu").expect("menu surface");
        assert!(surface.target[2] > 0.0 && surface.target[3] > 0.0);
        rt.state.close_sidebar_menu();
        settle(&mut rt);
        let before_copy = clipboard.text();
        rt.update(|s, _| {
            s.open_sidebar_session_menu(
                "sess_mobile",
                rune::PointerPress { x: 20.0, y: 20.0 },
                false,
            );
        });
        settle(&mut rt);
        tap(&mut rt, "sb-ctx-copy-id");
        assert_eq!(clipboard.text(), before_copy, "unmapped remote copy is refused");
        rt.update(|s, _| {
            s.open_sidebar_session_menu(
                "sess_mobile",
                rune::PointerPress { x: 20.0, y: 20.0 },
                false,
            );
        });
        settle(&mut rt);
        tap(&mut rt, "sb-ctx-close");
        assert!(rt.state.shell.confirm.is_none(), "unmapped remote close is refused");
        // A stale remote target cannot be woken or snoozed either.
        assert!(!rt.state.wake_sidebar_session(&menu.target));
        rt.update(|s, _| {
            let mut remote = menu.target.clone();
            if let SidebarMenuTarget::Session { host, .. } = &mut remote {
                *host = None;
            }
            assert!(!s.wake_sidebar_session(&remote), "identity includes the host");
        });
    }

    #[test]
    fn desktop_terminal_drawer_process_tabs_open_the_process_menu() {
        use crate::state::shell::ConfirmAction;

        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.shell.terminal_drawer_open = true;
        state.shell.sidebar_collapsed = true;
        state.selected_pty_id = None;
        let clipboard = rune::clipboard::memory();
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.use_clipboard(&clipboard);
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);
        assert!(
            find(&rt, "sidebar-panel").is_none(),
            "sidebar is collapsed; the drawer is elsewhere"
        );

        right_click(&mut rt, "term-drawer-tab-proc_watch");
        assert!(rt.state.shell.sidebar_menu.is_some());
        for key in [
            "sb-ctx-rename",
            "sb-ctx-open-page",
            "sb-ctx-copy-id",
            "sb-ctx-close",
        ] {
            assert!(find(&rt, key).is_some(), "{key} in the process menu");
        }
        tap(&mut rt, "sb-ctx-open-page");
        assert_eq!(rt.state.selected_pty_id.as_deref(), Some("pty_1"));
        assert_eq!(rt.state.tab, Tab::Terminal);
        assert!(rt.state.shell.sidebar_menu.is_none());

        rt.update(|s, _| {
            s.open_tab(Tab::Conversation);
            s.shell.terminal_drawer_open = true;
        });
        settle(&mut rt);
        right_click(&mut rt, "term-drawer-tab-proc_watch");
        tap(&mut rt, "sb-ctx-copy-id");
        assert_eq!(clipboard.text().unwrap().as_str(), "proc_watch");
        right_click(&mut rt, "term-drawer-tab-proc_shell");
        tap(&mut rt, "sb-ctx-close");
        match &rt.state.shell.confirm {
            Some(crate::state::shell::ConfirmDialog {
                action: ConfirmAction::CloseProcess { process_id, .. },
                ..
            }) => assert_eq!(process_id, "proc_shell"),
            other => panic!("expected process close confirmation, got {other:?}"),
        }
    }

    #[test]
    fn live_sidebar_action_refusal_and_unknown_delivery_stay_visible() {
        use crate::state::ConnState;
        use crate::state::shell::{Feedback, ProjectAction};

        let mut state = AppState::demo();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        state.nav.sidebar.folded_families.insert("sess_rune_spike".into());
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);

        right_click(&mut rt, "sess-sess_review");
        tap(&mut rt, "sb-ctx-timer");
        assert!(find(&rt, "agent-timer-duration").is_some());
        rt.update(|s, _| {
            if let Some(ProjectAction::AgentTimer(form)) = s.shell.project_action.as_mut() {
                form.duration.replace_text("5m");
                form.message.replace_text("Check the build");
            }
        });
        settle(&mut rt);
        rt.state.submit_sidebar_agent_timer();
        settle(&mut rt);
        assert!(
            find(&rt, "agent-timer-duration").is_some(),
            "the prompt stays while sending"
        );
        let token = match rt.state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => form.attempt.expect("timer token"),
            other => panic!("expected timer dialog, got {:?}", other.is_some()),
        };
        rt.update(|s, tx| {
            s.on_net_event(
                crate::net::NetEvent::RpcReply {
                    id: format!("{}timer:{token}", crate::state::shell::SIDEBAR_ACTION_ID),
                    ok: false,
                    result: None,
                    error: Some("Only a running agent can be snoozed".into()),
                },
                tx,
            );
        });
        settle(&mut rt);
        assert!(
            find(&rt, "agent-timer-duration").is_some(),
            "a refusal keeps the prompt open"
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Only a running agent can be snoozed")),
            "the server's refusal is shown in the dialog"
        );
        assert!(matches!(
            rt.state.shell.project_action,
            Some(ProjectAction::AgentTimer(_))
        ));

        rt.update(|s, _| {
            if let Some(ProjectAction::AgentTimer(form)) = s.shell.project_action.as_mut() {
                form.duration.replace_text("5m");
            }
        });
        settle(&mut rt);
        rt.state.submit_sidebar_agent_timer();
        settle(&mut rt);
        let token = match rt.state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => form.attempt.expect("second timer token"),
            _ => panic!("timer dialog should still be open"),
        };
        rt.update(|s, tx| {
            s.on_net_event(
                crate::net::NetEvent::RpcReply {
                    id: format!("{}timer:{token}", crate::state::shell::SIDEBAR_ACTION_ID),
                    ok: false,
                    result: None,
                    error: Some("Connection lost. Delivery unknown. Check before retrying.".into()),
                },
                tx,
            );
        });
        settle(&mut rt);
        assert!(find(&rt, "agent-timer-duration").is_some());
        assert!(matches!(
            rt.state.shell.project_action.as_ref(),
            Some(ProjectAction::AgentTimer(form))
                if form.error.as_deref().unwrap_or("").contains("Delivery unknown")
        ));
        assert!(matches!(
            rt.state.shell.feedback,
            Some((Feedback::ActionFailed(ref message), _)) if message.contains("Delivery unknown")
        ));
        assert!(
            rt.elements().iter().any(|e| e.text.as_deref().is_some_and(
                |text| text.contains("Delivery unknown. Check whether the timer was set")
            )),
            "unknown delivery also shows a window alert"
        );
        rt.state.close_project_action();
        settle(&mut rt);

        // Disconnecting with a snooze in flight clears stale dialogs/menus and reports unknown.
        right_click(&mut rt, "sess-sess_review");
        tap(&mut rt, "sb-ctx-snooze");
        if let Some(ProjectAction::AgentSnooze(form)) = rt.state.shell.project_action.as_mut() {
            form.reminder.replace_text("After lunch");
        }
        settle(&mut rt);
        rt.state.submit_sidebar_agent_snooze();
        settle(&mut rt);
        rt.update(|s, tx| {
            s.on_net_event(
                crate::net::NetEvent::Disconnected {
                    reason: "Connection closed".into(),
                },
                tx,
            );
        });
        settle(&mut rt);
        assert!(rt.state.shell.project_action.is_none());
        assert!(rt.state.shell.sidebar_menu.is_none());
        assert!(rt.state.shell.confirm.is_none());
        assert!(matches!(
            rt.state.shell.feedback,
            Some((Feedback::ActionFailed(ref message), _))
                if message.contains("Delivery unknown. Check whether the agent was snoozed")
        ));
    }

    #[test]
    fn project_context_menu_hides_threads_and_copies_the_path() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        let clipboard = rune::clipboard::memory();
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.use_clipboard(&clipboard);
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);
        let selected = rt.state.selected_project_id.clone();

        right_click(&mut rt, "sb-proj-toggle");
        assert!(rt.state.shell.sidebar_menu.is_some());
        for key in [
            "sb-ctx-new-conversation",
            "sb-ctx-toggle-threads",
            "sb-ctx-project-rename",
            "sb-ctx-project-logo",
            "sb-ctx-project-snooze",
            "sb-ctx-copy-path",
            "sb-ctx-project-remove",
        ] {
            assert!(find(&rt, key).is_some(), "{key} in the project menu");
        }
        tap(&mut rt, "sb-ctx-copy-path");
        assert_eq!(clipboard.text().unwrap().as_str(), "~/Dev/patterm-desktop");
        assert!(rt.state.shell.sidebar_menu.is_none());

        right_click(&mut rt, "sb-proj-toggle");
        tap(&mut rt, "sb-ctx-toggle-threads");
        assert_eq!(
            rt.state.selected_project_id, selected,
            "hiding does not change selection"
        );
        assert!(!rt.state.project_shown_in_threads("proj_patterm"));
        rt.update(|s, _| s.choose_sidebar_mode(SidebarMode::Threads));
        settle(&mut rt);
        assert!(
            find(&rt, "sess-sess_rune_spike").is_none(),
            "hidden project leaves Threads"
        );
        assert!(find(&rt, "sess-sess_mobile").is_some(), "other projects stay");
        rt.update(|s, _| {
            s.toggle_project_shown_in_threads("proj_patterm");
        });
        settle(&mut rt);
        assert!(find(&rt, "sess-sess_rune_spike").is_some());

        // A project row's Remove opens the existing confirmation, not an immediate delete.
        rt.update(|s, _| s.choose_sidebar_mode(SidebarMode::Projects));
        settle(&mut rt);
        right_click(&mut rt, "sb-proj-toggle");
        tap(&mut rt, "sb-ctx-project-remove");
        assert!(matches!(
            rt.state.shell.project_action,
            Some(crate::state::shell::ProjectAction::Remove(_))
        ));
        assert!(rt.state.projects.iter().any(|p| p.id == "proj_patterm"));

        // A paired host's project omits unrelayed snooze/wake but keeps safe actions.
        rt.state.cancel_confirm();
        rt.state.close_project_action();
        rt.update(|s, _| {
            s.select_project("proj_rune");
        });
        settle(&mut rt);
        right_click(&mut rt, "sb-proj-toggle");
        assert!(find(&rt, "sb-ctx-project-snooze").is_none());
        assert!(find(&rt, "sb-ctx-project-wake").is_none());
        assert!(find(&rt, "sb-ctx-project-rename").is_some());
        assert!(find(&rt, "sb-ctx-copy-path").is_some());
        assert!(find(&rt, "sb-ctx-project-remove").is_some());
    }

    #[test]
    fn a_live_reorder_slides_agent_rows_and_only_a_reorder_animates() {
        use super::{agent_list_order, animate_agent_reorder};

        let y = |rt: &Runtime<AppState>, id: &str| {
            find(rt, &format!("sb-family-{id}")).unwrap().rect[1]
        };
        for reduced in [false, true] {
            let mut state = AppState::demo();
            state.tab = Tab::Conversation;
            state.shell.sidebar_mode = SidebarMode::Projects;
            state.nav.sidebar.all_agents = false;
            state.nav.sidebar.sort_by_activity = true;
            // Snoozed families stay last whatever their activity.
            state.sessions.iter_mut().for_each(|x| x.snooze = None);
            let mut rt =
                Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
            settle(&mut rt);
            let order = agent_list_order(&rt.state);
            let roots: Vec<String> = order
                .desktop
                .iter()
                .filter_map(|k| k.strip_prefix("fam:"))
                .map(str::to_owned)
                .collect();
            assert!(roots.len() >= 3, "the demo project lists three families: {roots:?}");
            let (top, last) = (roots[0].clone(), roots[roots.len() - 1].clone());
            let (top0, last0) = (y(&rt, &top), y(&rt, &last));
            let selected = rt.state.selected_session_id.clone();

            // A live change that moves nothing (a retitle) leaves the commit unprompted.
            rt.update(|s, tx| {
                tx.instant();
                let before = agent_list_order(s);
                s.sessions
                    .iter_mut()
                    .find(|x| x.id == top)
                    .unwrap()
                    .title
                    .push_str(" (renamed)");
                assert!(!animate_agent_reorder(&before, s, tx), "a retitle is no reorder");
            });
            rt.frame(1.0 / 120.0);
            assert_eq!((y(&rt, &top), y(&rt, &last)), (top0, last0));

            // The last family gets the newest activity and moves to the top, as a live
            // `patterm:agent` update does; the hook turns its unprompted (instant) commit animated.
            rt.set_system_reduced_motion(reduced);
            rt.update(|s, tx| {
                tx.instant();
                let before = agent_list_order(s);
                s.sessions.iter_mut().find(|x| x.id == last).unwrap().activity_at =
                    Some("2999-01-01T00:00:00Z".into());
                assert!(
                    animate_agent_reorder(&before, s, tx),
                    "the last family moves to the top"
                );
            });
            let frames: Vec<(f32, f32)> = (0..90)
                .map(|_| {
                    rt.frame(1.0 / 120.0);
                    (y(&rt, &last), y(&rt, &top))
                })
                .collect();
            let end = frames[89];
            assert!(
                (end.0 - top0).abs() < 0.01,
                "the moved family lands at the top: {end:?} from {top0}"
            );
            assert!(end.1 > end.0, "the old top lands below it: {end:?}");
            assert_eq!(
                agent_list_order(&rt.state)
                    .desktop
                    .iter()
                    .filter_map(|k| k.strip_prefix("fam:"))
                    .next(),
                Some(last.as_str()),
            );
            if reduced {
                assert_eq!(frames[0], end, "reduced motion lands the reorder at once");
            } else {
                // The rows glide: the first frame sits between where they were and where they go,
                // each frame heads one way, and nothing jumps.
                let mid = frames[0];
                assert!(
                    mid.0 < last0 - 0.5 && mid.0 > end.0 + 0.5,
                    "moved row mid-slide on the first frame: {mid:?}, {last0} → {}",
                    end.0
                );
                assert!(
                    mid.1 > top0 + 0.01 && mid.1 < end.1 - 0.5,
                    "passed row mid-slide on the first frame: {mid:?}, {top0} → {}",
                    end.1
                );
                let step = (last0 - end.0).abs() / 3.0;
                for w in frames.windows(2) {
                    assert!(
                        w[1].0 <= w[0].0 + 0.01 && w[1].1 >= w[0].1 - 0.01,
                        "one way: {frames:?}"
                    );
                    assert!((w[1].0 - w[0].0).abs() <= step, "no jump: {frames:?}");
                }
            }
            assert_eq!(rt.state.selected_session_id, selected, "the selection stays put");
        }
    }

    #[test]
    fn optimistic_close_slides_siblings_and_exits_rows_with_reduced_motion_and_initial_load() {
        use crate::state::{ConnState, MobileScreen, ProjectEntry, SessionEntry};
        use patterm_protocol::projects::ProjectKind;
        let row = |id: &str, parent: Option<&str>, process: &str, activity: &str| SessionEntry {
            native_agents: Vec::new(),
            id: id.into(),
            project_id: "proj_close".into(),
            title: id.into(),
            process_id: process.into(),
            status: "running".into(),
            activity: activity.into(),
            harness: "claude".into(),
            model: None,
            host: None,
            status_label: None,
            asking: None,
            close_request: None,
            snooze: None,
            parent_id: parent.map(str::to_owned),
            activity_at: Some("2026-12-14T09:00:00Z".into()),
            goal: None,
            placement: patterm_protocol::sandboxes::SessionPlacement::Local,
            sandbox: None,
        };
        for reduced in [false, true] {
            let mut state = AppState::live();
            state.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            state.conn = ConnState::Live;
            state.projects.push(ProjectEntry {
                id: "proj_close".into(),
                name: "Close test".into(),
                path: "/srv/close".into(),
                kind: ProjectKind::Workspace,
                host: None,
                host_id: None,
                remotes: Vec::new(),
                logo: None,
            });
            state.selected_project_id = Some("proj_close".into());
            state.sessions = vec![
                row("a", None, "proc_a", "working"),
                row("b", None, "proc_b", "idle"),
                row("c", None, "proc_c", "idle"),
                row("d", None, "proc_d", "idle"),
            ];
            state.tab = Tab::Conversation;
            state.mobile_screen = MobileScreen::Detail;
            state.nav.sidebar.all_agents = false;
            state.nav.sidebar.sort_by_activity = false;
            state.select_session("a");
            let mut rt =
                Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
            settle(&mut rt);
            let panel = find(&rt, "sidebar-panel").unwrap().target;
            let footer = find(&rt, "sb-footer").unwrap().target;
            let rect = |rt: &Runtime<AppState>, key: &str| {
                find(rt, key).unwrap_or_else(|| panic!("{key} missing")).rect
            };
            let a0 = rect(&rt, "sess-a");
            let b0 = rect(&rt, "sess-b");
            let c0 = rect(&rt, "sess-c");
            let d0 = rect(&rt, "sess-d");
            let selected = rt.state.selected_session_id.clone();

            rt.update(|s, _| s.ask_close_session("b"));
            settle(&mut rt);
            assert!(rt.state.shell.confirm.is_some());
            rt.set_system_reduced_motion(reduced);
            let el = rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting && e.role == "button" && e.label.as_deref() == Some("Close agent")
                })
                .expect("Close agent confirm button");
            let [x, y, w, h] = el.target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);

            let mut frames = Vec::new();
            let mut ex_ops = Vec::new();
            for _ in 0..160 {
                rt.frame(1.0 / 120.0);
                let row = |key: &str| {
                    rt.elements()
                        .into_iter()
                        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                        .map(|e| e.rect)
                };
                frames.push((
                    row("sess-a"),
                    row("sess-c"),
                    row("sess-d"),
                    find(&rt, "sidebar-panel").unwrap().target,
                    find(&rt, "sb-footer").unwrap().target,
                ));
                ex_ops.push(
                    rt.elements()
                        .into_iter()
                        .find(|e| e.exiting && e.key.as_deref() == Some("sess-b"))
                        .map(|e| e.opacity),
                );
            }
            assert!(
                find(&rt, "sess-b").is_none(),
                "the closed row is gone from the live tree (reduced={reduced})"
            );
            assert_eq!(
                rt.state.selected_session_id, selected,
                "closing an unselected row leaves selection alone"
            );
            assert_eq!(rt.state.sessions.len(), 4, "authoritative rows are intact");
            let end = frames.last().unwrap();
            let end_c = end.1.expect("c remains")[1];
            let end_d = end.2.expect("d remains")[1];
            assert!(
                end_c < b0[1] + 0.5 && end_c > b0[1] - 1.0,
                "c lands where b was: {end_c} vs {}",
                b0[1]
            );
            assert!(
                end_d < c0[1] + 0.5 && end_d > c0[1] - 1.0,
                "d lands where c was: {end_d} vs {}",
                c0[1]
            );
            for (a, c, d, p, f) in &frames {
                assert_eq!(*p, panel, "the sidebar panel itself never moves (reduced={reduced})");
                assert_eq!(*f, footer, "the sidebar footer stays put (reduced={reduced})");
                assert_eq!(a.expect("a remains"), a0, "the row above b never moves");
                let c = c.expect("c remains");
                let d = d.expect("d remains");
                assert_eq!(c[0], c0[0], "c only moves vertically");
                assert_eq!(c[2], c0[2], "c keeps its width");
                assert_eq!(d[0], d0[0], "d only moves vertically");
                assert_eq!(d[2], d0[2], "d keeps its width");
                assert!(
                    c[1] <= c0[1] + 0.01 && c[1] >= end_c - 0.01,
                    "c heads one way: {}",
                    c[1]
                );
                assert!(
                    d[1] <= d0[1] + 0.01 && d[1] >= end_d - 0.01,
                    "d heads one way: {}",
                    d[1]
                );
            }
            if reduced {
                assert_eq!(
                    frames[0].1.unwrap()[1],
                    end_c,
                    "reduced motion lands siblings on the first frame"
                );
                assert_eq!(frames[0].2.unwrap()[1], end_d);
                if let Some(first) = ex_ops.iter().flatten().next() {
                    assert!(*first < 1.0, "reduced-motion exit fades without sliding rows");
                    let count = ex_ops.iter().flatten().count();
                    assert!(count < 30, "reduced-motion exit is brief: {count} frames");
                }
            } else {
                let first_c = frames[0].1.unwrap()[1];
                let first_d = frames[0].2.unwrap()[1];
                assert!(
                    first_c < c0[1] - 0.5 && first_c > end_c + 0.5,
                    "sibling c is mid-slide: {first_c}, {} -> {end_c}",
                    c0[1]
                );
                assert!(
                    first_d < d0[1] - 0.5 && first_d > end_d + 0.5,
                    "sibling d is mid-slide: {first_d}, {} -> {end_d}",
                    d0[1]
                );
                let step = (c0[1] - end_c).abs() / 3.0;
                for w in frames.windows(2) {
                    assert!(
                        (w[1].1.unwrap()[1] - w[0].1.unwrap()[1]).abs() <= step,
                        "c does not jump: {:?} -> {:?}",
                        w[0].1,
                        w[1].1
                    );
                }
                let first_opacity =
                    ex_ops.iter().flatten().next().expect("the removed row plays its exit fade");
                assert!(
                    *first_opacity < 0.99 && *first_opacity > 0.0,
                    "row exit fade started: {first_opacity}"
                );
                let mut last = *first_opacity;
                for opacity in ex_ops.iter().flatten() {
                    assert!(
                        *opacity <= last + 1e-4,
                        "exit fades monotonically: {opacity} after {last}"
                    );
                    last = *opacity;
                }
                assert!(
                    ex_ops.last().unwrap().is_none(),
                    "the exiting row unmounts after its fade"
                );
            }
        }

        // Initial load: expanded member rows land settled, never fading or sliding in.
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.projects.push(ProjectEntry {
            id: "proj_close".into(),
            name: "Close test".into(),
            path: "/srv/close".into(),
            kind: ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        });
        state.selected_project_id = Some("proj_close".into());
        state.sessions = vec![
            row("a", None, "proc_a", "working"),
            row("a1", Some("a"), "proc_a1", "idle"),
            row("a2", Some("a"), "proc_a2", "idle"),
        ];
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.nav.sidebar.all_agents = false;
        state.nav.sidebar.sort_by_activity = false;
        state.nav.sidebar.folded_families.insert("a".into());
        state.select_session("a");
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let r0 = (
            find(&rt, "sess-a").unwrap().rect,
            find(&rt, "sess-a1").unwrap().rect,
            find(&rt, "sess-a2").unwrap().rect,
        );
        for item in rt.elements() {
            if item.key.as_deref().is_some_and(|k| {
                matches!(k, "sess-a" | "sess-a1" | "sess-a2") || k.starts_with("sb-family-")
            }) {
                assert_eq!(item.opacity, 1.0, "initial rows are not faded in: {:?}", item.key);
                assert!(!item.exiting);
            }
        }
        rt.frame(1.0 / 60.0);
        assert_eq!(
            (
                find(&rt, "sess-a").unwrap().rect,
                find(&rt, "sess-a1").unwrap().rect,
                find(&rt, "sess-a2").unwrap().rect,
            ),
            r0,
            "rows are at rest on the initial load"
        );
    }

    #[test]
    fn optimistic_child_close_slides_member_siblings_and_refusal_or_disconnect_restores() {
        use crate::state::{ConnState, MobileScreen, ProjectEntry, SessionEntry};
        use patterm_protocol::projects::ProjectKind;
        let row = |id: &str, parent: Option<&str>, process: &str, activity: &str| SessionEntry {
            native_agents: Vec::new(),
            id: id.into(),
            project_id: "proj_close".into(),
            title: id.into(),
            process_id: process.into(),
            status: "running".into(),
            activity: activity.into(),
            harness: "claude".into(),
            model: None,
            host: None,
            status_label: None,
            asking: None,
            close_request: None,
            snooze: None,
            parent_id: parent.map(str::to_owned),
            activity_at: Some("2026-12-14T09:00:00Z".into()),
            goal: None,
            placement: patterm_protocol::sandboxes::SessionPlacement::Local,
            sandbox: None,
        };
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.projects.push(ProjectEntry {
            id: "proj_close".into(),
            name: "Close test".into(),
            path: "/srv/close".into(),
            kind: ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        });
        state.selected_project_id = Some("proj_close".into());
        state.sessions = vec![
            row("a", None, "proc_a", "working"),
            row("a1", Some("a"), "proc_a1", "idle"),
            row("a2", Some("a"), "proc_a2", "idle"),
            row("b", None, "proc_b", "idle"),
        ];
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.nav.sidebar.all_agents = false;
        state.nav.sidebar.sort_by_activity = false;
        state.nav.sidebar.folded_families.insert("a".into());
        state.select_session("a");
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        settle(&mut rt);
        assert!(find(&rt, "sess-a1").is_some() && find(&rt, "sess-a2").is_some());
        let a2_0 = find(&rt, "sess-a2").unwrap().rect[1];
        let b0 = find(&rt, "sess-b").unwrap().rect[1];
        let panel = find(&rt, "sidebar-panel").unwrap().target;
        rt.update(|s, _| s.ask_close_session("a1"));
        settle(&mut rt);
        let el = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.role == "button" && e.label.as_deref() == Some("Close agent"))
            .expect("Close agent confirm button");
        let [x, y, w, h] = el.target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        let mut frames = Vec::new();
        for _ in 0..160 {
            rt.frame(1.0 / 120.0);
            frames.push((
                find(&rt, "sess-a2").map(|e| e.rect[1]),
                find(&rt, "sess-b").map(|e| e.rect[1]),
                find(&rt, "sidebar-panel").unwrap().target,
            ));
        }
        assert!(find(&rt, "sess-a1").is_none());
        let end_a2 = frames.last().unwrap().0.unwrap();
        let end_b = frames.last().unwrap().1.unwrap();
        assert!(end_a2 < a2_0 - 10.0, "member sibling moves up: {a2_0} -> {end_a2}");
        assert!(
            end_b < b0 - 10.0,
            "root row below the family moves up: {b0} -> {end_b}"
        );
        let first_a2 = frames[0].0.unwrap();
        let first_b = frames[0].1.unwrap();
        assert!(
            first_a2 < a2_0 - 0.5 && first_a2 > end_a2 + 0.5,
            "member sibling glides: {first_a2} {a2_0}->{end_a2}"
        );
        assert!(
            first_b < b0 - 0.5 && first_b > end_b + 0.5,
            "root sibling glides: {first_b} {b0}->{end_b}"
        );
        assert!(frames.iter().all(|f| f.2 == panel), "panel stays still");

        // Refusal restores the child row and selection through the existing reply path.
        rt.update(|s, _| {
            s.apply_shell_rpc("close_process:1", false, None, Some("HTTP 409 refused".into()));
        });
        settle(&mut rt);
        assert!(find(&rt, "sess-a1").is_some(), "refused child returns cleanly");
        assert!(rt.state.closing_sessions().is_empty());
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("a"));

        // Disconnect clears optimistic rows; authoritative data is intact.
        rt.update(|s, _| s.ask_close_session("a1"));
        settle(&mut rt);
        let el = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.role == "button" && e.label.as_deref() == Some("Close agent"))
            .expect("Close agent confirm button");
        let [x, y, w, h] = el.target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        rt.frame(1.0 / 120.0);
        assert!(rt.state.closing_sessions().contains("a1"));
        rt.update(|s, tx| {
            s.on_net_event(
                crate::net::NetEvent::Disconnected {
                    reason: "lost".into(),
                },
                tx,
            )
        });
        assert!(rt.state.closing_sessions().is_empty());
        assert_eq!(rt.state.sessions.len(), 4);
        assert_eq!(rt.state.sidebar_scope().len(), 4);
    }

    #[test]
    fn ready_to_close_shows_the_vue_tick_and_keeps_needs_you_counts() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        state.nav.sidebar.all_agents = false;
        state.selected_project_id = Some("proj_patterm".into());
        for sess in &mut state.sessions {
            sess.close_request = None;
            sess.asking = None;
            sess.activity = "idle".into();
            sess.snooze = None;
            if crate::state::conversation::session_ended(&sess.status) || sess.status == "exited" {
                sess.status = "running".into();
            }
        }
        let root = state.sessions.iter_mut().find(|s| s.id == "sess_rune_spike").unwrap();
        root.close_request = Some(patterm_protocol::workbench::CloseRequestDto {
            summary: "Done".into(),
            requested_at: "2026-12-15T09:00:00Z".into(),
        });
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(false, 1.0));
        settle(&mut rt);

        let c = crate::ds::c();
        let status = find(&rt, "sess-lead-status-sess_rune_spike").expect("root status mark");
        let elements = rt.elements();
        let tick = elements
            .iter()
            .find(|e| {
                e.text.as_deref() == Some("✓")
                    && e.rect[0] >= status.target[0] - 0.5
                    && e.rect[1] >= status.target[1] - 0.5
                    && e.rect[0] + e.rect[2] <= status.target[0] + status.target[2] + 0.5
                    && e.rect[1] + e.rect[3] <= status.target[1] + status.target[3] + 0.5
            })
            .expect("ready-to-close root shows the Vue tick glyph");
        let style = tick.text_style.as_ref().expect("tick typography");
        assert!((style.size - 14.0).abs() < 0.01, "tick is text-sm: {style:?}");
        // The mono face may lack `✓` and borrow it, but never from the interface face.
        assert_ne!(style.family.as_deref(), Some(rt.font_families().0), "{style:?}");
        assert_eq!(tick.text_color, Some(c.primary.alpha(0.75)), "foreground/75 tick");
        assert!(
            find(&rt, "sess-wash-sess_rune_spike").is_none(),
            "ready to close is not a warning wash"
        );
        assert!(
            find(&rt, "sess-lead-status-sess_rune_spike-count").is_none(),
            "the count has its own line"
        );
        assert_eq!(
            find(&rt, "sess-fam-sess_rune_spike").unwrap().label.as_deref(),
            Some("Show 2 idle subagents")
        );
        assert_eq!(
            rt.state.sidebar_waiting_count(),
            0,
            "ready-to-close alone is not Needs you"
        );
        assert_eq!(
            rt.state.threads_waiting_count(),
            0,
            "rail badge excludes ready-to-close"
        );
        assert_eq!(
            find(&rt, "sb-needs-you").unwrap().label.as_deref(),
            Some("Needs you, 0")
        );
        assert!(find(&rt, "rail-mode-badge-threads").is_none());
        assert_eq!(
            rt.state.phone_waiting_count(),
            0,
            "phone project overview excludes ready-to-close"
        );
        assert!(
            find(&rt, "sb-proj-status-waiting").is_none(),
            "project logo stays idle for ready-to-close"
        );
        rt.update(|s, _| s.toggle_only_waiting());
        settle(&mut rt);
        assert!(
            find(&rt, "sess-sess_rune_spike").is_none(),
            "Needs you section excludes ready-to-close alone"
        );
        rt.update(|s, _| s.toggle_only_waiting());
        settle(&mut rt);

        // A genuinely waiting child keeps its own question mark and makes the family still count once.
        rt.update(|s, _| {
            let kid = s.sessions.iter_mut().find(|s| s.id == "sess_review").unwrap();
            kid.activity = "question".into();
            kid.asking = Some("Which branch?".into());
        });
        settle(&mut rt);
        tap(&mut rt, "sess-fam-sess_rune_spike");
        let root_status = find(&rt, "sess-lead-status-sess_rune_spike").expect("root status");
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.text.as_deref() == Some("✓")
            && e.rect[0] >= root_status.target[0] - 0.5
            && e.rect[1] >= root_status.target[1] - 0.5
            && e.rect[0] + e.rect[2] <= root_status.target[0] + root_status.target[2] + 0.5
            && e.rect[1] + e.rect[3] <= root_status.target[1] + root_status.target[3] + 0.5));
        assert!(
            find(&rt, "sess-wash-sess_rune_spike").is_none(),
            "the child's question stays on its own row"
        );
        assert!(find(&rt, "sess-wash-sess_review").is_some());
        assert!(find(&rt, "sess-lead-status-sess_review").is_some());
        let child_status = find(&rt, "sess-lead-status-sess_review").unwrap();
        assert!(
            !elements.iter().any(|e| e.text.as_deref() == Some("✓")
                && e.rect[0] >= child_status.target[0] - 0.5
                && e.rect[1] >= child_status.target[1] - 0.5
                && e.rect[0] + e.rect[2] <= child_status.target[0] + child_status.target[2] + 0.5
                && e.rect[1] + e.rect[3] <= child_status.target[1] + child_status.target[3] + 0.5),
            "real question stays a question mark"
        );
        assert_eq!(
            rt.state.sidebar_waiting_count(),
            1,
            "genuinely waiting child counts under a ready parent"
        );
        assert_eq!(rt.state.threads_waiting_count(), 1);
        assert_eq!(rt.state.phone_waiting_count(), 1);
        assert_eq!(
            find(&rt, "sb-needs-you").unwrap().label.as_deref(),
            Some("Needs you, 1")
        );
        rt.update(|s, _| s.toggle_only_waiting());
        settle(&mut rt);
        assert!(
            find(&rt, "sess-sess_rune_spike").is_some(),
            "ready parent stays in Needs you for its waiting child"
        );
        assert!(find(&rt, "sess-sess_review").is_some());
        rt.update(|s, _| s.toggle_only_waiting());
        settle(&mut rt);

        // A ready-to-close child ticks without tinting the parent's count as a prompt.
        rt.update(|s, _| {
            let root = s.sessions.iter_mut().find(|s| s.id == "sess_rune_spike").unwrap();
            root.close_request = None;
            for kid in s
                .sessions
                .iter_mut()
                .filter(|s| s.parent_id.as_deref() == Some("sess_rune_spike"))
            {
                kid.activity = "idle".into();
                kid.asking = None;
                kid.close_request = None;
            }
            s.sessions.iter_mut().find(|s| s.id == "sess_review").unwrap().close_request =
                Some(patterm_protocol::workbench::CloseRequestDto {
                    summary: "Done".into(),
                    requested_at: "2026-12-15T09:00:00Z".into(),
                });
        });
        settle(&mut rt);
        assert!(
            find(&rt, "sess-wash-sess_rune_spike").is_none(),
            "closing child does not count as a prompt"
        );
        assert_eq!(
            rt.state.sidebar_waiting_count(),
            0,
            "closing child alone is not Needs you"
        );
        assert_eq!(rt.state.threads_waiting_count(), 0);
        assert_eq!(rt.state.phone_waiting_count(), 0);
        let child_status = find(&rt, "sess-lead-status-sess_review").expect("child tick");
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.text.as_deref() == Some("✓")
            && e.rect[0] >= child_status.target[0] - 0.5
            && e.rect[1] >= child_status.target[1] - 0.5
            && e.rect[0] + e.rect[2] <= child_status.target[0] + child_status.target[2] + 0.5
            && e.rect[1] + e.rect[3] <= child_status.target[1] + child_status.target[3] + 0.5));

        // Without a close request, real permission input still shows and washes as before.
        rt.update(|s, _| {
            let root = s.sessions.iter_mut().find(|s| s.id == "sess_rune_spike").unwrap();
            root.activity = "permission".into();
            root.asking = Some("Allow?".into());
        });
        settle(&mut rt);
        let root_status = find(&rt, "sess-lead-status-sess_rune_spike").expect("permission mark");
        let elements = rt.elements();
        assert!(
            !elements.iter().any(|e| e.text.as_deref() == Some("✓")
                && e.rect[0] >= root_status.target[0] - 0.5
                && e.rect[1] >= root_status.target[1] - 0.5
                && e.rect[0] + e.rect[2] <= root_status.target[0] + root_status.target[2] + 0.5
                && e.rect[1] + e.rect[3] <= root_status.target[1] + root_status.target[3] + 0.5),
            "real permission is not a tick"
        );
        assert!(find(&rt, "sess-wash-sess_rune_spike").is_some());
        assert_eq!(rt.state.sidebar_waiting_count(), 1);
        assert_eq!(rt.state.phone_waiting_count(), 1);
    }

    #[test]
    fn native_children_nest_fold_select_and_keep_the_managed_parent() {
        use patterm_protocol::conversation::{NativeAgent, Task, TaskStatus};

        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        state.nav.sidebar.folded_families.insert("sess_rune_spike".into());
        state
            .sessions
            .iter_mut()
            .find(|s| s.id == "sess_rune_spike")
            .unwrap()
            .native_agents = vec![
            Task {
                native_agent: Some(NativeAgent {
                    parent_native_id: None,
                    tool_ids: vec!["spawn_a".into()],
                    readable: true,
                }),
                id: "child_a".into(),
                label: "Audit sidebar".into(),
                kind: Some("subagent".into()),
                status: TaskStatus::Running,
                detail: None,
                stoppable: false,
                stops_all: false,
            },
            Task {
                native_agent: Some(NativeAgent {
                    parent_native_id: None,
                    tool_ids: vec!["spawn_c".into()],
                    readable: true,
                }),
                id: "child_c".into(),
                label: "Fetch notes".into(),
                kind: Some("subagent".into()),
                status: TaskStatus::Running,
                detail: None,
                stoppable: false,
                stops_all: false,
            },
            Task {
                native_agent: Some(NativeAgent {
                    parent_native_id: Some("child_a".into()),
                    tool_ids: vec!["spawn_b".into()],
                    readable: false,
                }),
                id: "child_b".into(),
                label: "Nested check".into(),
                kind: Some("subagent".into()),
                status: TaskStatus::Failed,
                detail: None,
                stoppable: false,
                stops_all: false,
            },
            Task {
                native_agent: Some(NativeAgent {
                    parent_native_id: Some("child_a".into()),
                    tool_ids: Vec::new(),
                    readable: true,
                }),
                id: "child_d".into(),
                label: "Idle follow-up".into(),
                kind: Some("subagent".into()),
                status: TaskStatus::Completed,
                detail: None,
                stoppable: false,
                stops_all: false,
            },
        ];
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 900.0), Env::new(false, 1.0));
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);

        let root = find(&rt, "sess-sess_rune_spike").expect("managed root row").target;
        let child_a = find(&rt, "native-sess_rune_spike-child_a").expect("native child row").target;
        let child_b = find(&rt, "native-sess_rune_spike-child_b")
            .expect("nested failed child stays visible while folded")
            .target;
        assert!(child_a[0] > root[0] + 15.0, "native child indents under the session");
        assert!(
            child_b[0] > child_a[0] + 15.0,
            "native grandchild indents under its native parent"
        );
        assert!(
            find(&rt, "native-sess_rune_spike-child_d").is_none(),
            "idle native child is folded away"
        );
        assert!(
            find(&rt, "native-wash-sess_rune_spike-child_b").is_some(),
            "failed native child carries attention"
        );
        assert!(find(&rt, "native-wash-sess_rune_spike-child_a").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Codex · Read only") && !e.exiting)
        );

        tap(&mut rt, "native-fam-sess_rune_spike-child_a");
        assert!(
            find(&rt, "native-sess_rune_spike-child_d").is_some(),
            "toggling a native parent shows its idle child"
        );

        tap(&mut rt, "native-sess_rune_spike-child_a");
        assert_eq!(rt.state.selected_native_agent(), Some("child_a"));
        assert_eq!(
            rt.state.selected_session_id.as_deref(),
            Some("sess_rune_spike"),
            "active session stays the managed parent"
        );
        let c = crate::ds::c();
        assert_eq!(
            find(&rt, "native-title-sess_rune_spike-child_a").unwrap().text_color,
            Some(c.primary)
        );
        assert_ne!(
            find(&rt, "sess-title-sess_rune_spike").unwrap().text_color,
            Some(c.primary),
            "parent row yields selection to its child"
        );

        right_click(&mut rt, "native-sess_rune_spike-child_a");
        assert!(
            rt.state.shell.sidebar_menu.is_none(),
            "native rows have no managed context menu"
        );
        assert_eq!(rt.state.selected_native_agent(), Some("child_a"));

        rt.focus_by_role("button", "Fetch notes");
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(
            rt.state.selected_native_agent(),
            Some("child_c"),
            "keyboard Enter opens a focused native child"
        );
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_rune_spike"));

        tap(&mut rt, "sess-sess_rune_spike");
        assert_eq!(
            rt.state.selected_native_agent(),
            None,
            "clicking the parent row returns to the parent"
        );
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_rune_spike"));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SidebarMenuActionKind {
    Rename,
    Handoff,
    Snooze,
    Wake,
    Timer,
    Status,
    OpenFullPage,
    ToggleMembers,
    CopyProcessId,
    Close,
    NewConversation,
    ToggleThreads,
    ProjectRename,
    ProjectLogo,
    ProjectSnooze,
    ProjectWake,
    ProjectRemove,
    CopyPath,
}

#[derive(Clone)]
pub(super) struct SidebarMenuAction {
    pub key: &'static str,
    pub label: String,
    pub icon: &'static rune::Icon,
    pub danger: bool,
    pub disabled: bool,
    pub separator_before: bool,
    pub target: SidebarMenuTarget,
    pub kind: SidebarMenuActionKind,
}

fn sidebar_menu_action(
    target: &SidebarMenuTarget,
    key: &'static str,
    label: impl Into<String>,
    icon: &'static rune::Icon,
    kind: SidebarMenuActionKind,
) -> SidebarMenuAction {
    SidebarMenuAction {
        key,
        label: label.into(),
        icon,
        danger: false,
        disabled: false,
        separator_before: false,
        target: target.clone(),
        kind,
    }
}

/// The actions a sidebar row offers, matching Vue's `SidebarItemMenu` and
/// `ProjectContextMenu` where this client has the action. Remote snooze/wake routes are not
/// relayed, so paired hosts do not offer them.
pub(super) fn sidebar_menu_actions(
    s: &AppState,
    menu: &SidebarContextMenu,
) -> Vec<SidebarMenuAction> {
    let target = &menu.target;
    let mut actions = Vec::new();
    match target {
        SidebarMenuTarget::Session {
            session_id,
            process_id,
            host,
            snoozed,
            ended,
            members,
            members_shown,
            ..
        } => {
            actions.push(sidebar_menu_action(
                target,
                "sb-ctx-rename",
                "Rename",
                &icons::PENCIL,
                SidebarMenuActionKind::Rename,
            ));
            let is_top_level = s
                .sessions
                .iter()
                .find(|sess| sess.id == *session_id)
                .is_some_and(|sess| sess.parent_id.is_none());
            if host.is_none() && is_top_level && !process_id.is_empty() {
                actions.push(sidebar_menu_action(
                    target,
                    "sb-ctx-handoff",
                    "Hand off…",
                    &icons::ARROW_RIGHT,
                    SidebarMenuActionKind::Handoff,
                ));
            }
            if host.is_none() {
                if *snoozed {
                    actions.push(sidebar_menu_action(
                        target,
                        "sb-ctx-wake",
                        "Wake",
                        &icons::ROTATE_CW,
                        SidebarMenuActionKind::Wake,
                    ));
                } else {
                    let mut snooze = sidebar_menu_action(
                        target,
                        "sb-ctx-snooze",
                        "Snooze…",
                        &icons::MOON,
                        SidebarMenuActionKind::Snooze,
                    );
                    snooze.disabled = *ended;
                    actions.push(snooze);
                }
            }
            let mut timer = sidebar_menu_action(
                target,
                "sb-ctx-timer",
                "Set timer",
                &icons::TIMER,
                SidebarMenuActionKind::Timer,
            );
            timer.disabled = process_id.is_empty() || *ended;
            actions.push(timer);
            let mut status = sidebar_menu_action(
                target,
                "sb-ctx-status",
                "Status",
                &icons::TAG,
                SidebarMenuActionKind::Status,
            );
            status.disabled = process_id.is_empty() || *ended;
            actions.push(status);
            // The phone's drawer folds every subagent; the sidebar only the idle ones.
            let foldable = if menu.drawer {
                *members
            } else {
                let scope = s.sidebar_scope();
                members_of(s, &scope, session_id, selected_path(s).as_deref()).idle
            };
            if foldable > 0 {
                actions.push(sidebar_menu_action(
                    target,
                    "sb-ctx-members",
                    match (menu.drawer, *members_shown) {
                        (true, true) => "Hide subagents here",
                        (true, false) => "Show subagents here",
                        (false, true) => "Hide idle subagents",
                        (false, false) => "Show idle subagents",
                    },
                    &icons::LIST_TREE,
                    SidebarMenuActionKind::ToggleMembers,
                ));
            }
            let mut copy = sidebar_menu_action(
                target,
                "sb-ctx-copy-id",
                "Copy process ID",
                &icons::COPY,
                SidebarMenuActionKind::CopyProcessId,
            );
            copy.disabled = process_id.is_empty();
            actions.push(copy);
            let mut close = sidebar_menu_action(
                target,
                "sb-ctx-close",
                "Close",
                &icons::CLOSE,
                SidebarMenuActionKind::Close,
            );
            close.danger = true;
            close.separator_before = true;
            actions.push(close);
        }
        SidebarMenuTarget::Process { process_id, .. } => {
            actions.push(sidebar_menu_action(
                target,
                "sb-ctx-rename",
                "Rename",
                &icons::PENCIL,
                SidebarMenuActionKind::Rename,
            ));
            actions.push(sidebar_menu_action(
                target,
                "sb-ctx-open-page",
                "Open full page",
                &icons::MAXIMIZE_2,
                SidebarMenuActionKind::OpenFullPage,
            ));
            let mut copy = sidebar_menu_action(
                target,
                "sb-ctx-copy-id",
                "Copy process ID",
                &icons::COPY,
                SidebarMenuActionKind::CopyProcessId,
            );
            copy.disabled = process_id.is_empty();
            actions.push(copy);
            let mut close = sidebar_menu_action(
                target,
                "sb-ctx-close",
                "Close",
                &icons::CLOSE,
                SidebarMenuActionKind::Close,
            );
            close.danger = true;
            close.separator_before = true;
            actions.push(close);
        }
        SidebarMenuTarget::Project {
            project_id,
            host,
            personal,
            snoozed,
            ..
        } => {
            actions.push(sidebar_menu_action(
                target,
                "sb-ctx-new-conversation",
                "New conversation",
                &icons::MESSAGE_SQUARE_PLUS,
                SidebarMenuActionKind::NewConversation,
            ));
            let shown = s.project_shown_in_threads(project_id);
            actions.push(sidebar_menu_action(
                target,
                "sb-ctx-toggle-threads",
                if shown {
                    "Hide from Threads"
                } else {
                    "Show in Threads"
                },
                if shown {
                    &icons::CIRCLE_SLASH
                } else {
                    &icons::FOLDERS
                },
                SidebarMenuActionKind::ToggleThreads,
            ));
            let mut rename = sidebar_menu_action(
                target,
                "sb-ctx-project-rename",
                "Rename…",
                &icons::PENCIL,
                SidebarMenuActionKind::ProjectRename,
            );
            rename.separator_before = true;
            actions.push(rename);
            actions.push(sidebar_menu_action(
                target,
                "sb-ctx-project-logo",
                "Change logo…",
                &icons::IMAGE,
                SidebarMenuActionKind::ProjectLogo,
            ));
            if host.is_none() {
                if *snoozed {
                    actions.push(sidebar_menu_action(
                        target,
                        "sb-ctx-project-wake",
                        "Wake",
                        &icons::ROTATE_CW,
                        SidebarMenuActionKind::ProjectWake,
                    ));
                } else {
                    actions.push(sidebar_menu_action(
                        target,
                        "sb-ctx-project-snooze",
                        "Snooze…",
                        &icons::MOON,
                        SidebarMenuActionKind::ProjectSnooze,
                    ));
                }
            }
            actions.push(sidebar_menu_action(
                target,
                "sb-ctx-copy-path",
                "Copy path",
                &icons::COPY,
                SidebarMenuActionKind::CopyPath,
            ));
            if !*personal {
                let mut remove = sidebar_menu_action(
                    target,
                    "sb-ctx-project-remove",
                    "Remove…",
                    &icons::TRASH_2,
                    SidebarMenuActionKind::ProjectRemove,
                );
                remove.danger = true;
                remove.separator_before = true;
                actions.push(remove);
            }
        }
    }
    actions
}

/// Run one context action against the identity it captured. A stale or replaced record does
/// nothing, so a menu left open over a workbench update cannot act on another row.
pub(super) fn apply_sidebar_menu_action(
    st: &mut AppState,
    action: &SidebarMenuAction,
    tx: &mut rune::Tx,
) {
    if action.disabled {
        return;
    }
    st.close_sidebar_menu();
    tx.instant();
    if !st.sidebar_target_valid(&action.target) {
        return;
    }
    let target = action.target.clone();
    match action.kind {
        SidebarMenuActionKind::Rename => match &target {
            SidebarMenuTarget::Session { session_id, .. } => {
                st.open_agent_rename(session_id);
            }
            SidebarMenuTarget::Process { process_id, .. } => {
                st.open_process_rename(process_id);
            }
            SidebarMenuTarget::Project { .. } => {}
        },
        SidebarMenuActionKind::Handoff => {
            if let SidebarMenuTarget::Session { session_id, .. } = &target {
                st.open_handoff_session(session_id);
            }
        }
        SidebarMenuActionKind::Snooze => {
            st.open_sidebar_agent_snooze(target);
        }
        SidebarMenuActionKind::Wake => {
            st.wake_sidebar_session(&target);
        }
        SidebarMenuActionKind::Timer => {
            st.open_sidebar_agent_timer(target);
        }
        // Its choices show in the menu.
        SidebarMenuActionKind::Status => {}
        SidebarMenuActionKind::OpenFullPage => {
            if let SidebarMenuTarget::Process { .. } = &target
                && let Some(process) = st.sidebar_target_process(&target)
            {
                let pty = process.pty_process_id.clone();
                if !pty.is_empty() {
                    st.select_pty(&pty);
                }
            }
        }
        SidebarMenuActionKind::ToggleMembers => {
            if let SidebarMenuTarget::Session { session_id, .. } = &target {
                st.toggle_family(session_id);
            }
        }
        SidebarMenuActionKind::CopyProcessId => match &target {
            SidebarMenuTarget::Session { process_id, .. }
            | SidebarMenuTarget::Process { process_id, .. }
                if !process_id.is_empty() =>
            {
                tx.copy(process_id.clone());
            }
            _ => {}
        },
        SidebarMenuActionKind::Close => match &target {
            SidebarMenuTarget::Session { session_id, .. } => st.ask_close_session(session_id),
            SidebarMenuTarget::Process { process_id, .. } => st.ask_close_process(process_id),
            SidebarMenuTarget::Project { .. } => {}
        },
        SidebarMenuActionKind::NewConversation => {
            if let SidebarMenuTarget::Project { project_id, .. } = &target {
                if st.selected_project_id.as_deref() != Some(project_id.as_str()) {
                    st.select_project(project_id);
                }
                st.open_new_conversation();
            }
        }
        SidebarMenuActionKind::ToggleThreads => {
            if let SidebarMenuTarget::Project { project_id, .. } = &target {
                st.toggle_project_shown_in_threads(project_id);
            }
        }
        SidebarMenuActionKind::ProjectRename => {
            if let SidebarMenuTarget::Project { project_id, .. } = &target {
                st.open_project_rename(project_id);
            }
        }
        SidebarMenuActionKind::ProjectLogo => {
            if let SidebarMenuTarget::Project { project_id, .. } = &target {
                st.open_project_logo(project_id);
            }
        }
        SidebarMenuActionKind::ProjectSnooze => {
            if let SidebarMenuTarget::Project { project_id, .. } = &target
                && target.host().is_none()
            {
                st.open_project_snooze(project_id);
            }
        }
        SidebarMenuActionKind::ProjectWake => {
            if let SidebarMenuTarget::Project { project_id, .. } = &target
                && target.host().is_none()
            {
                st.wake_project(project_id);
            }
        }
        SidebarMenuActionKind::ProjectRemove => {
            if let SidebarMenuTarget::Project { project_id, .. } = &target {
                st.open_project_remove(project_id);
            }
        }
        SidebarMenuActionKind::CopyPath => {
            if let SidebarMenuTarget::Project { path, .. } = &target {
                tx.copy(path.clone());
            }
        }
    }
}

fn sidebar_menu_focus_key(target: &SidebarMenuTarget) -> String {
    match target {
        SidebarMenuTarget::Session { session_id, .. } => format!("sess-{session_id}"),
        SidebarMenuTarget::Process { process_id, .. } => format!("term-drawer-tab-{process_id}"),
        SidebarMenuTarget::Project { .. } => "sb-proj-toggle".into(),
    }
}

/// The desktop right-click menu (also opened by the Menu key and Shift+F10 on a focused row).
fn desktop_context_menu(
    s: &AppState,
    menu: &SidebarContextMenu,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let mut built = context_menu("sb-ctx", el().w(0.0).h(0.0), Some(menu.point))
        .label("Row actions")
        .min_width(208.0)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .focus_return(sidebar_menu_focus_key(&menu.target))
        .on_close(|st: &mut AppState| st.close_sidebar_menu());
    for action in sidebar_menu_actions(s, menu) {
        if action.separator_before {
            built = built.separator();
        }
        if action.kind == SidebarMenuActionKind::Status {
            let mut entries: Vec<MenuEntry> = Vec::new();
            let choices = match status_choices(s, menu) {
                Ok(choices) => choices,
                Err(message) => {
                    entries.push(MenuEntry::item(MenuItem::new(message).disabled(true).wrap(true)));
                    Vec::new()
                }
            };
            entries.extend(choices.into_iter().map(|choice| {
                let target = menu.target.clone();
                let mut item = MenuItem::new(choice.name.clone())
                    .key(choice.key.clone())
                    .disabled(choice.disabled)
                    .lead(status_choice_lead(&choice, 14.0));
                if choice.label.is_some() {
                    item = item.checked(choice.current);
                }
                MenuEntry::item(item.on_select_tx(move |st: &mut AppState, tx: &mut rune::Tx| {
                    pick_status(st, &target, choice.label.as_ref(), tx);
                }))
            }));
            built = built.item(
                MenuItem::new(action.label.clone())
                    .key(action.key)
                    .icon(action.icon)
                    .disabled(action.disabled)
                    .submenu(entries, menu.status_open)
                    .submenu_min_width(208.0)
                    .on_submenu(|st: &mut AppState, open| {
                        if let Some(menu) = &mut st.shell.sidebar_menu {
                            menu.status_open = open;
                        }
                    }),
            );
            continue;
        }
        let picked = action.clone();
        built = built.item(
            MenuItem::new(action.label.clone())
                .key(action.key)
                .icon(action.icon)
                .danger(action.danger)
                .disabled(action.disabled)
                .on_select_tx(move |st: &mut AppState, tx: &mut rune::Tx| {
                    apply_sidebar_menu_action(st, &picked, tx);
                }),
        );
    }
    built.build(k, layer)
}

/// One line of an agent menu's Status choices: a label, or Clear status without one.
struct StatusChoice {
    key: String,
    name: String,
    label: Option<StatusLabel>,
    current: bool,
    disabled: bool,
}

/// The labels an agent can have, then Clear status (`StatusLabelMenu.vue`), or why there are
/// none to show.
fn status_choices(s: &AppState, menu: &SidebarContextMenu) -> Result<Vec<StatusChoice>, String> {
    let current = s
        .sidebar_target_session(&menu.target)
        .and_then(|session| session.status_label.as_ref());
    let labels = match &menu.labels {
        StatusLabels::Loading => return Err("Loading labels…".into()),
        StatusLabels::Failed(error) => return Err(error.clone()),
        StatusLabels::Ready(labels) => labels,
    };
    if labels.is_empty() && current.is_none() {
        return Err("No labels. Add them in Settings › Status labels.".into());
    }
    let mut choices: Vec<_> = labels
        .iter()
        .map(|label| StatusChoice {
            key: format!("sb-ctx-status-{}", label.id),
            name: label.name.clone(),
            current: current.is_some_and(|current| current.name == label.name),
            label: Some(label.clone()),
            disabled: false,
        })
        .collect();
    choices.push(StatusChoice {
        key: "sb-ctx-status-clear".into(),
        name: "Clear status".into(),
        label: None,
        current: false,
        disabled: current.is_none(),
    });
    Ok(choices)
}

/// A label's coloured dot, or the cross beside Clear status, in the menu's icon column.
fn status_choice_lead(choice: &StatusChoice, size: f32) -> El {
    let lead = row().w(size).h(size).center();
    match &choice.label {
        Some(label) => lead
            .child(el().w(8.0).h(8.0).radius(4.0).fill(ds::status_label_palette(label.color).dot)),
        None => lead.child(icon(&icons::CLOSE, size).color(ds::c().text_muted)),
    }
}

fn pick_status(
    st: &mut AppState,
    target: &SidebarMenuTarget,
    label: Option<&StatusLabel>,
    tx: &mut rune::Tx,
) {
    st.close_sidebar_menu();
    tx.instant();
    st.set_sidebar_status(target, label);
}

/// The phone drawer's Status choices, under their row.
fn status_sheet_rows(s: &AppState, menu: &SidebarContextMenu) -> Vec<El> {
    let c = ds::c();
    let line = |key: String| {
        row()
            .key(key)
            .w_full()
            .min_h(sz::PHONE_ROW_H)
            .pl(42.0)
            .pr(12.0)
            .gap(12.0)
            .radius(r::LG)
            .center_y()
    };
    let label =
        |name: String| text(name).font(TextStyle::new(15.0, 400.0).lh(20.0)).grow(1.0).min_w(0.0);
    match status_choices(s, menu) {
        Err(message) => vec![
            line("sb-ctx-status-none".into())
                .child(label(message).color(c.text_muted).wrap_anywhere()),
        ],
        Ok(choices) => choices
            .into_iter()
            .map(|choice| {
                let target = menu.target.clone();
                let mut choice_row = line(choice.key.clone())
                    .role("button")
                    .label(choice.name.clone())
                    .focusable(true)
                    .fill(Color::TRANSPARENT)
                    .press_fill(c.row_active)
                    .child(status_choice_lead(&choice, 18.0))
                    .child(label(choice.name.clone()).color(c.primary).truncate())
                    .children(
                        choice.current.then(|| icon(&icons::CHECK, 16.0).color(c.text_muted)),
                    );
                if choice.label.is_some() {
                    choice_row = choice_row.checked(choice.current);
                }
                if choice.disabled {
                    choice_row.disabled(true).opacity(0.5)
                } else {
                    choice_row.on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                        pick_status(st, &target, choice.label.as_ref(), tx);
                    })
                }
            })
            .collect(),
    }
}

fn sidebar_menu_sheet_row(action: &SidebarMenuAction, status_open: bool) -> El {
    let c = ds::c();
    let tone = if action.danger { c.danger } else { c.primary };
    let status = action.kind == SidebarMenuActionKind::Status;
    let mut row_el = row()
        .key(action.key)
        .role("button")
        .label(action.label.clone())
        .focusable(true)
        .w_full()
        .min_h(sz::PHONE_ROW_H)
        .px(12.0)
        .gap(12.0)
        .radius(r::LG)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .child(icon(action.icon, 18.0).color(if action.danger {
            c.danger
        } else {
            c.text_muted
        }))
        .child(
            text(action.label.clone())
                .font(TextStyle::new(15.0, 400.0).lh(20.0))
                .color(tone)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if status {
        let glyph = if status_open {
            &icons::CHEVRON_UP
        } else {
            &icons::CHEVRON_DOWN
        };
        row_el = row_el.expanded(status_open).child(icon(glyph, 16.0).color(c.text_muted));
    }
    if action.disabled {
        row_el = row_el.disabled(true).opacity(0.5);
    } else if status {
        row_el = row_el.on_press(|st: &mut AppState| {
            if let Some(menu) = &mut st.shell.sidebar_menu {
                menu.status_open = !menu.status_open;
            }
        });
    } else {
        let picked = action.clone();
        row_el = row_el.on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            apply_sidebar_menu_action(st, &picked, tx);
        });
    }
    row_el
}

/// The phone (and touch tablet) row drawer with the same actions as the desktop context menu.
pub(super) fn sidebar_menu_sheet(s: &AppState, bottom_pad: f32) -> Option<El> {
    let menu = s.shell.sidebar_menu.as_ref()?;
    let c = ds::c();
    let mut rows = Vec::new();
    for action in sidebar_menu_actions(s, menu) {
        if action.separator_before {
            rows.push(
                el().key(format!("sb-ctx-sep-{}", action.key))
                    .w_full()
                    .my(6.0)
                    .h(1.0)
                    .fill(c.border_shell)
                    .a11y_hidden(),
            );
        }
        rows.push(sidebar_menu_sheet_row(&action, menu.status_open));
        if action.kind == SidebarMenuActionKind::Status && menu.status_open {
            rows.extend(status_sheet_rows(s, menu));
        }
    }
    Some(components::bottom_sheet(
        "sb-ctx",
        menu.target.label(),
        bottom_pad,
        |st: &mut AppState| st.close_sidebar_menu(),
        rows,
    ))
}

fn project_item(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    mobile: bool,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role(if mobile { "button" } else { "menuitem" })
        .label(label)
        .focusable(true)
        .w_full()
        .h(if mobile { 44.0 } else { 32.0 })
        .px(8.0)
        .gap(8.0)
        .radius(r::SM)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.60))
        .child(icon(glyph, 16.0).color(c.text_muted))
        .child(text(label).font(ty::ui_row()).color(c.primary).single_line())
}

pub(super) fn project_actions(s: &AppState, mobile: bool) -> El {
    let c = ds::c();
    let item = |key, glyph, label| project_item(key, glyph, label, mobile);
    let Some(project) = s.active_project() else {
        return el();
    };
    let project_id = project.id.clone();
    let personal = project.kind == ProjectKind::Personal;
    let snoozed = s.project_snoozed(&project_id);
    let remote = project.host.is_some();
    let mut body = col().w_full().gap(1.);
    let rename_id = project_id.clone();
    body = body.child(item("sb-pm-rename", &icons::PENCIL, "Rename…").on_press(
        move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_project_rename(&rename_id);
        },
    ));
    let logo_id = project_id.clone();
    body = body.child(item("sb-pm-logo", &icons::IMAGE, "Change logo…").on_press(
        move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_project_logo(&logo_id);
        },
    ));
    // A paired host's snooze routes are not relayed; only local projects offer sleep/wake.
    if !remote {
        if snoozed {
            let wake_id = project_id.clone();
            body = body.child(item("sb-pm-wake", &icons::ROTATE_CW, "Wake").on_press(
                move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.project_menu_open = false;
                    st.wake_project(&wake_id);
                },
            ));
        } else {
            let snooze_id = project_id.clone();
            body = body.child(item("sb-pm-snooze", &icons::MOON, "Snooze…").on_press(
                move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.open_project_snooze(&snooze_id);
                },
            ));
        }
    }
    let shown = s.project_shown_in_threads(&project_id);
    let threads_id = project_id.clone();
    body = body.child(
        item(
            "sb-pm-threads",
            if shown {
                &icons::CIRCLE_SLASH
            } else {
                &icons::FOLDERS
            },
            if shown {
                "Hide from Threads"
            } else {
                "Show in Threads"
            },
        )
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.project_menu_open = false;
            st.toggle_project_shown_in_threads(&threads_id);
        }),
    );
    let path = project.path.clone();
    body = body.child(item("sb-pm-copy-path", &icons::COPY, "Copy path").on_press(
        move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.project_menu_open = false;
            tx.copy(path.clone());
        },
    ));
    if !personal {
        let remove_id = project_id.clone();
        body = body
            .child(el().key("sb-pm-sep-remove").w_full().my(4.0).h(1.0).fill(c.border_shell))
            .child(item("sb-pm-remove", &icons::TRASH_2, "Remove…").on_press(
                move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.open_project_remove(&remove_id);
                },
            ));
    }
    body
}

pub(super) fn snoozed_projects(s: &AppState) -> Vec<El> {
    s.projects
        .iter()
        .filter(|p| s.project_snoozed(&p.id))
        .map(|p| {
            let id = p.id.clone();
            let label = format!("Wake {}", p.name);
            row()
                .key(format!("wake-{id}"))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .w_full()
                .h(42.)
                .center_y()
                .gap(8.)
                .px(10.)
                .hover_fill(ds::c().row_hover)
                .on_press(move |st: &mut AppState| st.wake_project(&id))
                .child(icon(&icons::MOON, 16.).color(ds::c().text_muted))
                .child(text(label).truncate().font(ty::ui_row()).color(ds::c().primary))
        })
        .collect()
}
