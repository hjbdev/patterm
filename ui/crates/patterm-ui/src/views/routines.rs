//! Routines list (`RoutinesPage.vue`), routine run logs (`RoutineLogPage.vue`) and the
//! Create / Edit Routine dialog (`RoutineDialog.vue`), on Penpot Dark Zinc surfaces.

use patterm_protocol::routines::{RoutineHarness, RoutineRecord, RoutineRunRecord};
use rune::{Color, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement, TextArea, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::routines::{
    RepeatKind, RoutineScope, RoutinesPage, RunTone, cron_line, day_short, describe_schedule,
    format_when, harness_id, harness_label, next_run_label, parse_iso, run_duration,
    run_status_label, run_tone,
};
use crate::state::shell::preset_models;
use crate::state::{AppState, ConnState};

const CONTENT_MAX_W: f32 = 760.0;

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let body = match s.routines.page {
        RoutinesPage::List => list_page(s, k, mobile),
        RoutinesPage::Log => log_page(s, k, mobile),
    };
    col()
        .key("routines-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(body)
}

// ---------------------------------------------------------------------------
// Shared pieces
// ---------------------------------------------------------------------------

fn title_block(title: String, subtitle: Option<String>, host: Option<String>) -> El {
    let c = ds::c();
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(title)
                        .font(ty::sidebar_title())
                        .color(c.primary)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(host.map(|h| components::host_badge(&h))),
        )
        .children(subtitle.map(|sub| {
            text(sub)
                .font(ty::caption())
                .color(c.text_muted)
                .min_w(0.0)
                .truncate()
        }))
}

fn header_bar(mobile: bool, rows: Vec<El>) -> El {
    let c = ds::c();
    col()
        .key("routines-header")
        .w_full()
        .min_w(0.0)
        .px(if mobile { 8.0 } else { 16.0 })
        .py(10.0)
        .gap(8.0)
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .children(rows)
}

fn centered(content: El) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .items_center()
        .child(content.w_full().max_w(CONTENT_MAX_W))
}

/// Outcome badge: colour only where the user should look (`RoutineLog.vue` `statusTone`).
pub fn status_badge(label: &str, tone: RunTone) -> El {
    let c = ds::c();
    let (fill, fg) = match tone {
        RunTone::Attention => (c.warning.alpha(0.12), c.warning),
        RunTone::Danger => (c.danger.alpha(0.12), c.danger),
        RunTone::Active => (c.row_active, c.primary),
        RunTone::Quiet => (Color::TRANSPARENT, c.text_faint),
        RunTone::Neutral => (c.chip_bg, c.text_muted),
    };
    let mut pill = row()
        .h(20.0)
        .px(8.0)
        .gap(6.0)
        .radius(r::FULL)
        .center_y()
        .fill(fill);
    if tone == RunTone::Active {
        pill = pill.child(el().w(6.0).h(6.0).radius(3.0).fill(c.primary));
    }
    if tone == RunTone::Quiet {
        pill = pill.border(1.0, c.border);
    }
    pill.child(text(label.to_owned()).font(ty::compact()).color(fg).single_line())
}

fn launch_label(r: &RoutineRecord) -> String {
    let mut s = harness_label(&r.harness).to_owned();
    if let Some(m) = r.model.as_deref().or(r.preset.as_deref()) {
        s.push(' ');
        s.push_str(m);
    }
    s
}

fn error_banner(err: &str) -> El {
    let c = ds::c();
    row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .radius(r::LG)
        .fill(c.danger.alpha(0.10))
        .border(1.0, c.danger.alpha(0.30))
        .child(
            text(err.to_owned())
                .font(ty::caption())
                .color(c.danger)
                .min_w(0.0)
                .wrap(),
        )
}

// ---------------------------------------------------------------------------
// Routines list
// ---------------------------------------------------------------------------

fn list_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let scope_labels = ["This project", "All"];
    let scope_idx = match s.routines.scope {
        RoutineScope::Project => 0,
        RoutineScope::All => 1,
    };
    let scope = forms::segmented(
        &scope_labels,
        None,
        Some(scope_idx),
        "Routine scope",
        |st: &mut AppState, i, _| {
            st.routines.scope = if i == 0 {
                RoutineScope::Project
            } else {
                RoutineScope::All
            };
        },
        k,
    )
    .key("routines-scope");
    let search = TextInput::new(&s.routines.query)
        .placeholder("Search routines")
        .label("Search routines")
        .width(None)
        .height(32.0)
        .on_edit(|st: &mut AppState| &mut st.routines.query)
        .build(k)
        .key("routines-search")
        .min_w(0.0);
    let new_btn = forms::compact_primary_icon_button(
        "New routine",
        &icons::PLUS,
        false,
        |st: &mut AppState| st.open_new_routine(),
        k,
    )
    .key("routines-new");
    let has_reports = !s.routines.log.is_empty();
    let reports_btn = has_reports.then(|| {
        components::icon_button(
            "routines-reports",
            &icons::SCROLL_TEXT,
            "All reports",
            32.0,
            |st: &mut AppState| st.open_routine_log(None),
        )
        .help("All reports")
    });

    let title = title_block(
        "Routines".into(),
        Some("Agents that start later, once or every week.".into()),
        None,
    );
    let header = if mobile {
        header_bar(
            true,
            vec![
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .center_y()
                    .child(super::mobile_back_btn())
                    .child(title)
                    .children(reports_btn)
                    .child(new_btn),
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(scope)
                    .child(col().grow(1.0).min_w(0.0).child(search)),
            ],
        )
    } else {
        header_bar(
            false,
            vec![
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(10.0)
                    .center_y()
                    .child(title)
                    .child(scope)
                    .child(col().w(220.0).min_w(0.0).child(search))
                    .children(reports_btn)
                    .child(new_btn),
            ],
        )
    };

    let visible = s.visible_routines();
    let mut content = col()
        .key("routines-list")
        .w_full()
        .min_w(0.0)
        .gap(20.0)
        .px(if mobile { 6.0 } else { 16.0 })
        .pt(14.0)
        .pb(32.0);
    if let Some(err) = &s.routines.error {
        content = content.child(error_banner(err));
    }

    if s.conn == ConnState::Live && !s.routines.loaded {
        content = content.child(components::empty_state(
            "routines-loading",
            "Loading routines…",
            None,
            false,
        ));
    } else if s.routines.routines.is_empty() {
        content = content.child(
            col()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(components::empty_state(
                    "routines-empty",
                    "Nothing scheduled yet",
                    Some(
                        "A routine starts an agent at the time you choose, once or every week, \
                         such as a 16:30 roundup of the day's work."
                            .into(),
                    ),
                    false,
                ))
                .child(forms::compact_secondary_icon_button(
                    "New routine",
                    &icons::PLUS,
                    false,
                    |st: &mut AppState| st.open_new_routine(),
                    k,
                )),
        );
    } else if visible.is_empty() {
        content = content.child(components::empty_state(
            "routines-no-match",
            "No routines match",
            Some("Try another search, or show every project's routines.".into()),
            false,
        ));
    } else {
        let weekly: Vec<&RoutineRecord> =
            visible.iter().copied().filter(|r| r.run_at.is_none()).collect();
        let mut once: Vec<&RoutineRecord> =
            visible.iter().copied().filter(|r| r.run_at.is_some()).collect();
        once.sort_by_key(|r| r.run_at.as_deref().and_then(parse_iso).unwrap_or(i64::MAX));
        for (label, list) in [("Every week", weekly), ("One-off", once)] {
            if list.is_empty() {
                continue;
            }
            content = content.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(components::section_label(label))
                    .child(
                        col()
                            .w_full()
                            .min_w(0.0)
                            .gap(2.0)
                            .children(list.into_iter().map(|r| routine_row(s, r, k, mobile))),
                    ),
            );
        }
    }

    col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(header)
        .child(
            col()
                .key("routines-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(centered(content)),
        )
        .fill(c.surface)
}

fn routine_row(s: &AppState, r: &RoutineRecord, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let now = s.routines.now();
    let id = r.routine_id.clone();
    let host = s.routine_host(r);
    let local = host.is_none();

    let name = text(r.name.clone())
        .font(ty::tool_row_medium())
        .color(if r.enabled { c.primary } else { c.text_muted })
        .min_w(0.0)
        .truncate();
    let mut sub = format!("{} · {}", describe_schedule(r), launch_label(r));
    sub.push_str(" · ");
    sub.push_str(r.project_name.as_deref().unwrap_or("All projects"));
    if let (Some(by), patterm_protocol::routines::RoutineCreatorType::Agent) =
        (r.created_by.name.as_deref(), r.created_by.kind)
    {
        sub.push_str(" · by ");
        sub.push_str(by);
    }
    let subline = text(sub)
        .font(ty::caption())
        .color(c.text_muted)
        .min_w(0.0)
        .truncate();
    let cron = text(cron_line(r))
        .font(ty::mono_xs())
        .color(c.text_faint)
        .single_line();
    let next = text(next_run_label(r, now))
        .font(ty::caption())
        .color(c.text_muted)
        .single_line();
    let last = r
        .last_run
        .as_ref()
        .map(|run| status_badge(run_status_label(run), run_tone(run)));

    let actions = {
        let (edit_id, del_id, run_id) = (id.clone(), id.clone(), id.clone());
        row()
            .gap(2.0)
            .center_y()
            .justify_end()
            .children(local.then(|| {
                forms::xs_ghost_icon_button(
                    "Run now",
                    &icons::PLAY,
                    move |st: &mut AppState| st.run_routine_now(&run_id),
                    k,
                )
                .key(format!("routine-run-{id}"))
            }))
            .child(components::icon_button(
                format!("routine-edit-{id}"),
                &icons::PENCIL,
                format!("Edit {}", r.name),
                28.0,
                move |st: &mut AppState| st.open_edit_routine(&edit_id),
            ))
            .child(components::icon_button(
                format!("routine-delete-{id}"),
                &icons::TRASH_2,
                format!("Delete {}", r.name),
                28.0,
                move |st: &mut AppState| st.ask_delete_routine(&del_id),
            ))
    };
    let toggle_id = id.clone();
    let enabled = r.enabled;
    let switch = forms::row_switch(
        enabled,
        format!("Run {} on schedule", r.name),
        move |st: &mut AppState| st.set_routine_enabled(&toggle_id, !enabled),
        k,
    );
    let glyph = icon(icons::harness_icon(&r.harness), 16.0).color(c.text_muted);
    let open_id = id.clone();

    let base = row()
        .key(format!("routine-row-{id}"))
        .role("button")
        .label(format!("Open {} runs", r.name))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .px(if mobile { 8.0 } else { 10.0 })
        .py(8.0)
        .gap(12.0)
        .radius(r::SM)
        .continuous_corners()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.open_routine_log(Some(&open_id));
        });

    if mobile {
        return base.items_start().child(col().pt(2.0).child(glyph)).child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(name)
                        .children(host.map(|h| components::host_badge(&h)))
                        .child(spacer())
                        .child(switch),
                )
                .child(subline)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(cron)
                        .child(spacer())
                        .children(last),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(next.min_w(0.0).truncate())
                        .child(spacer())
                        .child(actions),
                ),
        );
    }

    base.center_y()
        .child(glyph)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(name)
                        .children(host.map(|h| components::host_badge(&h))),
                )
                .child(subline)
                .child(cron),
        )
        .child(
            col()
                .w(168.0)
                .items_end()
                .gap(4.0)
                .child(next)
                .children(last),
        )
        .child(row().w(176.0).justify_end().child(actions))
        .child(switch)
}

// ---------------------------------------------------------------------------
// Run log
// ---------------------------------------------------------------------------

fn log_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let routine = s
        .routines
        .selected_routine
        .as_deref()
        .and_then(|id| s.routines.routine(id));

    let back = components::icon_button(
        "routine-log-back",
        &icons::ARROW_LEFT,
        "Back to routines",
        32.0,
        |st: &mut AppState| st.open_routines_list(),
    );
    let (title, subtitle, host) = match routine {
        Some(r) => (
            r.name.clone(),
            Some(format!(
                "{} · {}",
                describe_schedule(r),
                next_run_label(r, s.routines.now())
            )),
            s.routine_host(r),
        ),
        None => (
            "Reports".into(),
            Some("What routine runs reported.".into()),
            None,
        ),
    };
    let mut actions = row().gap(6.0).center_y();
    if let Some(r) = routine {
        let (run_id, edit_id) = (r.routine_id.clone(), r.routine_id.clone());
        if host.is_none() {
            actions = actions.child(
                forms::compact_secondary_icon_button(
                    "Run now",
                    &icons::PLAY,
                    false,
                    move |st: &mut AppState| st.run_routine_now(&run_id),
                    k,
                )
                .key("routine-log-run"),
            );
        }
        actions = actions.child(components::icon_button(
            "routine-log-edit",
            &icons::PENCIL,
            "Edit routine",
            32.0,
            move |st: &mut AppState| st.open_edit_routine(&edit_id),
        ));
    }
    let mut head_rows = vec![
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(back)
            .child(title_block(title, subtitle, host))
            .child(actions),
    ];
    if let Some(r) = routine {
        head_rows.push(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .pl(40.0)
                .center_y()
                .child(
                    text(cron_line(r))
                        .font(ty::mono_xs())
                        .color(c.text_faint)
                        .single_line(),
                )
                .child(
                    text(format!(
                        "{} · {}",
                        launch_label(r),
                        r.project_name.as_deref().unwrap_or("All projects")
                    ))
                    .font(ty::caption())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .truncate(),
                ),
        );
    }
    let header = header_bar(mobile, head_rows);

    let runs = s.routines.visible_runs();
    let body = if runs.is_empty() {
        components::empty_state(
            "routine-runs-empty",
            "No runs yet",
            Some("Each run's report and output appear here.".into()),
            false,
        )
    } else if mobile {
        col()
            .key("routine-runs-scroll")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .key("routine-runs")
                    .w_full()
                    .min_w(0.0)
                    .px(6.0)
                    .py(10.0)
                    .gap(2.0)
                    .children(runs.iter().map(|run| {
                        let selected = s.routines.selected_run.as_deref() == Some(&run.run_id);
                        let mut item = col()
                            .w_full()
                            .min_w(0.0)
                            .gap(8.0)
                            .child(run_row(s, run, selected, routine.is_none()));
                        if selected {
                            item = item.child(
                                col()
                                    .w_full()
                                    .min_w(0.0)
                                    .px(4.0)
                                    .pb(12.0)
                                    .child(run_viewer(s, run, true)),
                            );
                        }
                        item
                    })),
            )
    } else {
        let selected = s.routines.selected_run_record();
        row()
            .key("routine-log-split")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(
                col()
                    .key("routine-runs-scroll")
                    .w(340.0)
                    .h_full()
                    .min_h(0.0)
                    .border_sides([0.0, 1.0, 0.0, 0.0], c.border_shell)
                    .scroll(ScrollSpec::default())
                    .child(
                        col()
                            .key("routine-runs")
                            .w_full()
                            .min_w(0.0)
                            .padding(8.0)
                            .gap(2.0)
                            .children(runs.iter().map(|run| {
                                run_row(
                                    s,
                                    run,
                                    selected.is_some_and(|sel| sel.run_id == run.run_id),
                                    routine.is_none(),
                                )
                            })),
                    ),
            )
            .child(
                col()
                    .key("routine-run-viewer-scroll")
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .min_h(0.0)
                    .scroll(ScrollSpec::default())
                    .child(match selected {
                        Some(run) => col()
                            .w_full()
                            .min_w(0.0)
                            .padding(20.0)
                            .child(run_viewer(s, run, false)),
                        None => components::empty_state(
                            "routine-run-none",
                            "Pick a run",
                            Some("Its report and output open here.".into()),
                            false,
                        ),
                    }),
            )
    };

    col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(header)
        .children(s.routines.error.as_deref().map(|e| {
            col().w_full().px(16.0).pt(10.0).child(error_banner(e))
        }))
        .child(body)
}

fn run_row(s: &AppState, run: &RoutineRunRecord, selected: bool, show_routine: bool) -> El {
    let c = ds::c();
    let now = s.routines.now();
    let id = run.run_id.clone();
    let when = parse_iso(&run.scheduled_for)
        .map(format_when)
        .unwrap_or_else(|| run.scheduled_for.clone());
    let duration = run_duration(run, now).unwrap_or_else(|| "—".into());
    let summary = run.excerpt.clone().unwrap_or_else(|| {
        if run.live {
            "Running now.".into()
        } else {
            "No report.".into()
        }
    });
    let routine_name = show_routine.then(|| {
        s.routines
            .routine(&run.routine_id)
            .map(|r| r.name.clone())
            .unwrap_or_else(|| "Routine".into())
    });

    col()
        .key(format!("run-row-{id}"))
        .role("button")
        .label(format!("{} run, {when}", run_status_label(run)))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(9.0)
        .gap(4.0)
        .radius(r::SM)
        .continuous_corners()
        .fill(if selected { c.row_active } else { Color::TRANSPARENT })
        .hover_fill(if selected { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState| st.select_routine_run(&id))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(status_badge(run_status_label(run), run_tone(run)))
                .children(routine_name.map(|n| {
                    text(n)
                        .font(ty::tool_row_medium())
                        .color(c.text_soft)
                        .min_w(0.0)
                        .truncate()
                }))
                .child(spacer())
                .child(
                    text(duration)
                        .font(ty::mono_xs())
                        .color(c.text_faint)
                        .single_line(),
                ),
        )
        .child(
            text(when)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
        .child(
            text(summary)
                .font(ty::caption())
                .color(if run.excerpt.is_some() {
                    c.text_soft
                } else {
                    c.text_faint
                })
                .min_w(0.0)
                .truncate(),
        )
}

fn meta_cell(label: &str, value: String) -> El {
    let c = ds::c();
    col()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
        .child(
            text(value)
                .font(ty::mono_xs())
                .color(c.text_soft)
                .single_line(),
        )
}

fn run_viewer(s: &AppState, run: &RoutineRunRecord, mobile: bool) -> El {
    let c = ds::c();
    let now = s.routines.now();
    let fmt = |iso: Option<&str>| {
        iso.and_then(parse_iso)
            .map(format_when)
            .unwrap_or_else(|| "—".into())
    };
    let when = fmt(Some(&run.scheduled_for));
    let output = run
        .report
        .clone()
        .or_else(|| run.excerpt.clone())
        .unwrap_or_else(|| {
            if run.live {
                "The agent has not reported yet.".into()
            } else {
                "This run has no report.".into()
            }
        });
    let meta = [
        ("Started", fmt(run.started_at.as_deref())),
        ("Finished", fmt(run.finished_at.as_deref())),
        (
            "Duration",
            run_duration(run, now).unwrap_or_else(|| "—".into()),
        ),
    ];
    let meta_el = if mobile {
        row()
            .w_full()
            .flex_wrap()
            .gap(14.0)
            .children(meta.into_iter().map(|(l, v)| meta_cell(l, v)))
    } else {
        row()
            .w_full()
            .gap(28.0)
            .children(meta.into_iter().map(|(l, v)| meta_cell(l, v)))
    };

    col()
        .key(format!("run-viewer-{}", run.run_id))
        .w_full()
        .min_w(0.0)
        .gap(14.0)
        .children((!mobile).then(|| {
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .center_y()
                .child(
                    text(format!("Run · {when}"))
                        .font(ty::context_header())
                        .color(c.primary)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(status_badge(run_status_label(run), run_tone(run)))
        }))
        .child(meta_el)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(
                    text("Output")
                        .font(ty::compact_125())
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(
                    col()
                        .key(format!("run-output-{}", run.run_id))
                        .w_full()
                        .min_w(0.0)
                        .padding(12.0)
                        .radius(10.0)
                        .continuous_corners()
                        .fill(c.tool_block_bg)
                        .border(1.0, c.tool_border)
                        .child(
                            text(output)
                                .font(ty::mono_xs())
                                .color(c.tool_code)
                                .min_w(0.0)
                                .wrap_anywhere(),
                        ),
                ),
        )
        .children(run.live.then(|| {
            text("The agent is still running, so you can reply in its conversation.")
                .font(ty::caption())
                .color(c.text_muted)
                .wrap()
        }))
}

// ---------------------------------------------------------------------------
// Create / Edit dialog + delete confirmation
// ---------------------------------------------------------------------------

const HARNESSES: [RoutineHarness; 4] = [
    RoutineHarness::Claude,
    RoutineHarness::Codex,
    RoutineHarness::Opencode,
    RoutineHarness::Agy,
];

fn field(label: &str, control: El) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(forms::field_label(label.to_owned()))
        .child(control)
}

/// A field sized to its control, for side-by-side rows.
fn field_inline(label: &str, control: El) -> El {
    col()
        .min_w(0.0)
        .gap(6.0)
        .child(forms::field_label(label.to_owned()))
        .child(control)
}

/// Mounts the Create / Edit Routine dialog and the delete confirmation into `layer`.
pub fn mount_dialogs(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    mount_confirm_delete(s, k, mobile, layer);
    if !s.routines.dialog_open {
        return;
    }
    let c = ds::c();
    let d = &s.routines.draft;

    let repeat = forms::segmented(
        &["Every week", "Once"],
        None,
        Some(match d.repeat {
            RepeatKind::Weekly => 0,
            RepeatKind::Once => 1,
        }),
        "Repeat",
        |st: &mut AppState, i, _| {
            st.routines.draft.repeat = if i == 0 {
                RepeatKind::Weekly
            } else {
                RepeatKind::Once
            };
        },
        k,
    )
    .key("routine-repeat");

    let time_input = TextInput::new(&d.time)
        .placeholder("16:30")
        .label("Time")
        .width(Some(88.0))
        .height(32.0)
        .on_edit(|st: &mut AppState| &mut st.routines.draft.time)
        .build(k)
        .key("routine-time");

    let when = match d.repeat {
        RepeatKind::Weekly => {
            let days = components::diff_seg_groove((0..7).map(|day| {
                // Monday first, as the week reads in en-GB.
                let day = (day + 1) % 7;
                let active = d.days.contains(&day);
                components::seg_button(day_short(day), active, move |st: &mut AppState| {
                    st.toggle_draft_day(day)
                })
                .key(format!("routine-day-{day}"))
            }))
            .key("routine-days");
            if mobile {
                col()
                    .w_full()
                    .gap(12.0)
                    .child(field("Days", days))
                    .child(field("Time", time_input))
            } else {
                row()
                    .w_full()
                    .gap(16.0)
                    .items_end()
                    .child(field_inline("Days", days))
                    .child(field_inline("Time", time_input))
            }
        }
        RepeatKind::Once => {
            let date = TextInput::new(&d.date)
                .placeholder("2026-12-11")
                .label("Date")
                .width(Some(132.0))
                .height(32.0)
                .on_edit(|st: &mut AppState| &mut st.routines.draft.date)
                .build(k)
                .key("routine-date");
            row()
                .w_full()
                .gap(16.0)
                .items_end()
                .child(field_inline("Date", date))
                .child(field_inline("Time", time_input))
        }
    };

    let harness_labels: Vec<&str> = HARNESSES
        .iter()
        .map(|h| match h {
            RoutineHarness::Agy => "Agy",
            other => harness_label(other.as_str()),
        })
        .collect();
    let harness_icons: Vec<Option<&'static rune::Icon>> = HARNESSES
        .iter()
        .map(|h| Some(icons::harness_icon(h.as_str())))
        .collect();
    let pick_harness = |st: &mut AppState, i: usize, _: &mut rune::Tx| {
        if let Some(h) = HARNESSES.get(i) {
            st.set_draft_harness(*h);
        }
    };
    let harness_idx = HARNESSES.iter().position(|h| *h == d.harness);
    // Phone widths show glyphs only; the field label names the chosen harness.
    let harness = if mobile {
        let items: Vec<(&str, &'static rune::Icon)> = HARNESSES
            .iter()
            .zip(&harness_labels)
            .map(|(h, l)| (*l, icons::harness_icon(h.as_str())))
            .collect();
        forms::segmented_icons(&items, harness_idx, "Agent", pick_harness, k)
    } else {
        forms::segmented(
            &harness_labels,
            Some(&harness_icons),
            harness_idx,
            "Agent",
            pick_harness,
            k,
        )
    }
    .key("routine-harness");

    let mut presets: Vec<(String, Option<String>)> = preset_models(harness_id(d.harness))
        .iter()
        .map(|(label, model)| ((*label).to_owned(), model.map(str::to_owned)))
        .collect();
    if let Some(m) = &d.model {
        if !presets.iter().any(|(_, pm)| pm.as_ref() == Some(m)) {
            presets.push((m.clone(), Some(m.clone())));
        }
    }
    let preset_labels: Vec<&str> = presets.iter().map(|(l, _)| l.as_str()).collect();
    let preset_idx = presets.iter().position(|(_, m)| *m == d.model);
    let preset_models_list: Vec<Option<String>> = presets.iter().map(|(_, m)| m.clone()).collect();
    let preset = forms::segmented(
        &preset_labels,
        None,
        preset_idx,
        "Model",
        move |st: &mut AppState, i, _| {
            if let Some(m) = preset_models_list.get(i) {
                st.routines.draft.model = m.clone();
            }
        },
        k,
    )
    .key("routine-model");

    let mut project_options =
        vec![ComboboxOption::new("", "All projects").detail("Workspace routine")];
    project_options.extend(s.projects.iter().map(|p| {
        ComboboxOption::new(p.id.clone(), p.name.clone())
            .detail(p.host.clone().unwrap_or_else(|| p.path.clone()))
    }));
    let current_project = d.project_id.as_deref().unwrap_or("");
    let target_host = d
        .project_id
        .as_deref()
        .and_then(|pid| s.projects.iter().find(|p| p.id == pid))
        .and_then(|p| p.host.clone());
    let mut picker_layer = Vec::new();
    let project_picker = components::searchable_select(
        "routine-project-picker",
        &s.routines.project_combo,
        &project_options,
        |st: &mut AppState| &mut st.routines.project_combo,
        Some(current_project),
        "Project",
        "Search projects…",
        if mobile { 300.0 } else { 420.0 },
        Placement::BottomStart,
        None,
        None,
        |st: &mut AppState, val, _| {
            st.routines.draft.project_id = (!val.is_empty()).then(|| val.to_owned());
        },
        k,
        &mut picker_layer,
    );
    let project_row = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(project_picker)
        .children(target_host.map(|h| components::host_badge(&h)));

    let name_input = TextInput::new(&d.name)
        .placeholder("Daily PR roundup")
        .label("Name")
        .width(None)
        .height(32.0)
        .autofocus()
        .on_edit(|st: &mut AppState| &mut st.routines.draft.name)
        .on_submit(|st: &mut AppState, _| st.save_routine())
        .build(k)
        .key("routine-name");

    let prompt = TextArea::new(&d.prompt)
        .placeholder("What should the agent do each time?")
        .label("Prompt")
        .width(None)
        .auto_grow(3, 8)
        .on_edit(|st: &mut AppState| &mut st.routines.draft.prompt)
        .build(k)
        .key("routine-prompt");

    let body = col()
        .key("routine-form")
        .w_full()
        .min_w(0.0)
        .gap(14.0)
        .child(field("Name", name_input))
        .child(field("Repeat", repeat))
        .child(when)
        .child(field(
            &if mobile {
                format!("Agent · {}", harness_label(d.harness.as_str()))
            } else {
                "Agent".to_owned()
            },
            harness,
        ))
        .child(field("Model", preset))
        .child(field("Project", project_row))
        .child(field("Prompt", prompt))
        .child(
            text("Runs keep the agent's own permission prompts.")
                .font(ty::caption())
                .color(c.text_faint)
                .wrap(),
        )
        .children(d.error.clone().map(|err| {
            text(err)
                .font(ty::caption())
                .color(c.danger)
                .wrap()
        }));

    let editing = d.editing.is_some();
    let footer = row()
        .gap(8.0)
        .center_y()
        .child(forms::secondary_button(
            "Cancel",
            false,
            |st: &mut AppState| st.close_routine_dialog(),
            k,
        ))
        .child(
            forms::primary_button(
                if d.pending {
                    "Saving…"
                } else if editing {
                    "Save"
                } else {
                    "Create routine"
                },
                d.pending,
                |st: &mut AppState| st.save_routine(),
                k,
            )
            .key("routine-save"),
        );

    let desc = if s.conn == ConnState::Demo {
        Some("Demo mode saves the routine locally, no network.".into())
    } else {
        Some("Starts an agent at the time you choose, once or every week.".into())
    };
    components::modal_dialog(
        "routine-dialog",
        if editing { "Edit routine" } else { "New routine" },
        desc,
        true,
        if mobile { 366.0 } else { 560.0 },
        body,
        Some(footer),
        |st: &mut AppState| st.close_routine_dialog(),
        k,
        layer,
    );
    layer.extend(picker_layer);
}

fn mount_confirm_delete(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(id) = s.routines.confirm_delete.as_deref() else {
        return;
    };
    let name = s
        .routines
        .routine(id)
        .map(|r| r.name.clone())
        .unwrap_or_else(|| "this routine".into());
    components::confirm_dialog(
        "routine-delete-confirm",
        "Delete routine?",
        format!("Delete {name} and its run history? Running agents keep running."),
        None,
        "Delete",
        true,
        true,
        mobile,
        |st: &mut AppState| st.cancel_delete_routine(),
        |st: &mut AppState| st.confirm_delete_routine(),
        k,
        layer,
    );
}
