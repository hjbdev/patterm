//! Automations: the list beside the open automation, whose newest run shows first. Creating
//! or editing one takes the open automation's place. A phone shows one of the three at a time.

use patterm_protocol::routines::{RoutineCreatorType, RoutineDelivery, RoutineHarness};
use rune::{Color, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, ComboboxOption, ComboboxState, ControlSize, Kit, Placement,
    SelectOption, SelectState, TextArea, TextInput,
};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, sz, ty};
use crate::state::routines::{
    ActionKind, AutomationAction, AutomationRecord, AutomationRunRecord, AutomationStatus,
    AutomationTrigger, DaySet, DraftLaunch, DraftTarget, IntervalUnit, ROUTINE_HOSTS, RoutineGroup,
    RunTone, STRIP_RUNS, TriggerKind, ago, day_and_time, day_short, harness_id, is_code, next_line,
    parse_iso, routine_line, run_heading, run_result, run_time, running, until, zone_note,
};
use crate::state::{AppState, ConnState};
use crate::views::{host_picker, message_text};

const LIST_W: f32 = 320.0;
/// Reading width for the open automation and the form.
const DETAIL_MAX_W: f32 = 720.0;
const EMPTY_BODY: &str = "Ask an agent or a bot to do something on a schedule, or run a script \
                          that stays quiet until it has something to report.";

/// The Host select when a paired host shares its agents, then `+ New`, at the header's right
/// edge.
pub fn header_actions(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> Vec<El> {
    let mut actions: Vec<El> = host_picker(s, k, layer, false).into_iter().collect();
    actions.push(new_button(k));
    actions
}

/// This host or a connected paired host; choosing one shows its automations.
fn host_picker(s: &AppState, k: &Kit, layer: &mut Vec<El>, mobile: bool) -> Option<El> {
    let choose = |st: &mut AppState, host, tx: &mut rune::Tx| {
        tx.instant();
        st.select_routines_host(host);
    };
    if mobile {
        host_picker::host_picker_mobile(
            "routines-host",
            s,
            ROUTINE_HOSTS,
            &s.routines.host,
            |st: &mut AppState| &mut st.routines.host,
            choose,
            k,
            layer,
            s.sheet_bottom_inset(),
        )
    } else {
        host_picker::host_picker(
            "routines-host",
            s,
            ROUTINE_HOSTS,
            &s.routines.host,
            |st: &mut AppState| &mut st.routines.host,
            choose,
            k,
            layer,
        )
    }
}

/// `Button size="sm" class="h-7 gap-1 px-2.5 text-xs"` with a leading plus.
fn new_button(k: &Kit) -> El {
    Button::new("New")
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Small)
        .icon(&icons::PLUS)
        .on_press(|st: &mut AppState| st.open_new_routine())
        .build(k)
        .key("routines-new")
}

pub fn view(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let r = &s.routines;
    let page = col()
        .key("routines-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface);
    let loading = s.conn == ConnState::Live && !r.loaded && r.routines.is_empty();
    let reading = r.awaiting_run.is_some() || r.report_missing || r.selected_run.is_some();
    let bare = r.routines.is_empty() && !reading && !r.editor_open;

    if mobile {
        let opened = r.editor_open || r.selected_routine.is_some() || reading;
        if !opened {
            return page.child(list_toolbar(s, k, layer)).child(if bare {
                blank(s, k, loading)
            } else {
                list_pane(s, None, true)
            });
        }
        return page.child(opened_toolbar(s, k)).child(if r.editor_open {
            editor(s, k, true, layer)
        } else {
            detail_pane(s, k, true)
        });
    }
    if bare {
        return page.child(blank(s, k, loading));
    }
    let shown = s.shown_routine(false).map(|a| a.id.as_str());
    let creating = r.editor_open && r.draft.editing.is_none();
    page.child(
        row()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .items_stretch()
            .children((!r.routines.is_empty()).then(|| {
                col()
                    .w(LIST_W)
                    .h_full()
                    .min_h(0.0)
                    .border_sides([0.0, 1.0, 0.0, 0.0], c.border_shell)
                    .child(list_pane(s, shown.filter(|_| !creating), false))
            }))
            .child(if r.editor_open {
                editor(s, k, false, layer)
            } else {
                detail_pane(s, k, false)
            }),
    )
}

// ---------------------------------------------------------------------------
// Phone toolbars
// ---------------------------------------------------------------------------

fn toolbar(children: Vec<El>) -> El {
    row()
        .key("routines-toolbar")
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], ds::c().border_shell)
        .children(children)
}

fn toolbar_title(title: &str) -> El {
    text(title.to_owned())
        .font(ty::sidebar_title())
        .color(ds::c().primary)
        .grow(1.0)
        .min_w(0.0)
        .truncate()
}

fn list_toolbar(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let mut children = vec![super::mobile_back_btn(), toolbar_title("Automations")];
    children.extend(host_picker(s, k, layer, true));
    children.push(new_button(k));
    toolbar(children)
}

/// The open automation's or the form's toolbar: back goes one step, to the list or out of
/// the form.
fn opened_toolbar(s: &AppState, k: &Kit) -> El {
    let c = ds::c();
    let back = row()
        .key("routines-back")
        .role("button")
        .focusable(true)
        .label(if s.routines.editor_open {
            "Close without saving"
        } else {
            "Back to automations"
        })
        .w(sz::TOUCH_MIN_H)
        .h(sz::TOUCH_MIN_H)
        .radius(r::LG)
        .center()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.95)
        .on_press(|st: &mut AppState| {
            st.routines_step_back();
        })
        .child(icon(&icons::ARROW_LEFT, 18.0).color(c.primary));
    let mut children = vec![back];
    if s.routines.editor_open {
        children.push(toolbar_title(&editor_title(s)));
    } else {
        children.push(spacer());
        children
            .extend(s.shown_routine(true).map(|a| routine_actions(s, a, k)).unwrap_or_default());
    }
    toolbar(children)
}

// ---------------------------------------------------------------------------
// List
// ---------------------------------------------------------------------------

fn error_banner(err: &str) -> El {
    let c = ds::c();
    row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .radius(r::LG)
        .fill(c.danger.alpha(0.10))
        .border(1.0, c.danger.alpha(0.30))
        .child(text(err.to_owned()).font(ty::caption()).color(c.danger).min_w(0.0).wrap())
}

fn heading(label: &str) -> El {
    text(label.to_owned())
        .font(ty::compact())
        .color(ds::c().text_muted)
        .single_line()
}

/// The page before any automation exists, or while the first read is on its way.
fn blank(s: &AppState, k: &Kit, loading: bool) -> El {
    let c = ds::c();
    let body = if loading {
        components::empty_state("routines-loading", "Loading automations…", None, false)
    } else {
        col()
            .key("routines-empty")
            .w_full()
            .max_w(420.0)
            .min_w(0.0)
            .gap(6.0)
            .items_center()
            .child(text("No automations yet").font(ty::ui_control()).color(c.primary).single_line())
            .child(
                text(EMPTY_BODY)
                    .font(ty::caption())
                    .color(c.text_muted)
                    .align(rune::Align::Center)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(
                col().pt(10.0).child(
                    forms::compact_primary_icon_button(
                        "Create automation",
                        &icons::PLUS,
                        false,
                        |st: &mut AppState| st.open_new_routine(),
                        k,
                    )
                    .key("routines-empty-create"),
                ),
            )
    };
    col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .center()
        .children(s.routines.error.as_deref().map(error_banner))
        .child(body)
}

fn list_pane(s: &AppState, selected: Option<&str>, mobile: bool) -> El {
    let now = s.routines.now();
    let groups =
        s.routines.groups().into_iter().map(|(group, list)| {
            col()
                .key(format!("routines-group-{group:?}"))
                .w_full()
                .min_w(0.0)
                .gap(1.0)
                .child(row().px(10.0).pb(4.0).child(heading(group.label())))
                .children(list.into_iter().map(|a| {
                    routine_row(s, a, group, now, selected == Some(a.id.as_str()), mobile)
                }))
        });
    col()
        .key("routines-list")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .pt(14.0)
                .pb(if mobile {
                    24.0 + s.sheet_bottom_inset()
                } else {
                    24.0
                })
                .gap(16.0)
                .children(page_error(s).filter(|_| mobile))
                .children(groups),
        )
}

/// A failed read or write, except the one the missing report's own message covers.
fn page_error(s: &AppState) -> Option<El> {
    s.routines
        .error
        .as_deref()
        .filter(|_| !s.routines.report_missing)
        .map(error_banner)
}

fn routine_row(
    s: &AppState,
    a: &AutomationRecord,
    group: RoutineGroup,
    now: i64,
    selected: bool,
    mobile: bool,
) -> El {
    let c = ds::c();
    let line = routine_line(a, group, now);
    let live = a.last_run.as_ref().is_some_and(running);
    let line_color = match group {
        RoutineGroup::NeedsYou
            if a.consecutive_failures > 0
                || a.last_run.as_ref().is_some_and(|r| run_result(r).1 == RunTone::Danger) =>
        {
            c.danger
        }
        RoutineGroup::NeedsYou => c.warning,
        _ if live => c.warning,
        _ => c.text_muted,
    };
    let quiet = matches!(group, RoutineGroup::Paused | RoutineGroup::Finished);
    let id = a.id.clone();
    row()
        .key(format!("routine-row-{}", a.id))
        .role("button")
        .label(format!("{}, {line}", a.name))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { sz::PHONE_ROW_H } else { 0.0 })
        .px(10.0)
        .py(7.0)
        .gap(12.0)
        .center_y()
        .radius(r::SM)
        .fill(if selected {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_routine(&id);
        })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(a.name.clone())
                        .font(if selected {
                            ty::ui_control()
                        } else {
                            ty::ui_row()
                        })
                        .color(match (selected, quiet) {
                            (true, _) => c.primary,
                            (_, true) => c.text_muted,
                            _ => c.text_soft,
                        })
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(line)
                                .font(ty::caption())
                                .color(line_color)
                                .shrink()
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(
                            s.routine_host(a)
                                .filter(|_| s.routines.host.selected().is_none())
                                .map(|h| components::host_badge(&h)),
                        ),
                ),
        )
        .children(run_strip(&a.id, s.routines.runs_of(&a.id), false))
}

/// An automation's last runs, oldest first, as bars: short when quiet, tall when one had
/// something to say.
fn run_strip(id: &str, runs: &[AutomationRunRecord], large: bool) -> Option<El> {
    let c = ds::c();
    let runs: Vec<&AutomationRunRecord> = runs.iter().take(STRIP_RUNS).collect();
    if runs.is_empty() {
        return None;
    }
    let (width, short, tall, gap) = if large {
        (6.0, 8.0, 18.0, 3.0)
    } else {
        (3.0, 5.0, 12.0, 2.0)
    };
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for run in &runs {
        let (result, _) = run_result(run);
        match counts.iter_mut().find(|(r, _)| *r == result) {
            Some((_, n)) => *n += 1,
            None => counts.push((result, 1)),
        }
    }
    let summary = counts
        .iter()
        .map(|(result, n)| format!("{n} {}", result.to_lowercase()))
        .collect::<Vec<_>>()
        .join(", ");
    let label = match runs.len() {
        1 => format!("Last run: {}", counts[0].0.to_lowercase()),
        n => format!("Last {n} runs: {summary}"),
    };
    Some(
        row()
            .key(format!("routine-strip-{}{id}", if large { "open-" } else { "" }))
            .role("img")
            .label(label.clone())
            .help(label)
            .h(tall)
            .gap(gap)
            .items_end()
            .children(runs.into_iter().rev().map(|run| {
                let (fill, height) = match run_result(run).1 {
                    RunTone::Quiet => (c.primary.alpha(0.18), short),
                    RunTone::Reported => (c.text_soft, tall),
                    RunTone::Active => (c.warning, tall),
                    RunTone::Danger => (c.danger, tall),
                };
                el().w(width).h(height).radius(1.5).fill(fill)
            })),
    )
}

// ---------------------------------------------------------------------------
// The open automation
// ---------------------------------------------------------------------------

/// The scrolling pane the open automation and the form share.
fn pane(key: &str, mobile: bool, bottom: f32, content: El) -> El {
    col()
        .key(key.to_owned())
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(
            content
                .w_full()
                .max_w(DETAIL_MAX_W + 56.0)
                .min_w(0.0)
                .px(if mobile { 16.0 } else { 28.0 })
                .pt(if mobile { 16.0 } else { 22.0 })
                .pb(bottom),
        )
}

fn detail_pane(s: &AppState, k: &Kit, mobile: bool) -> El {
    let r = &s.routines;
    let bottom = if mobile {
        32.0 + s.sheet_bottom_inset()
    } else {
        40.0
    };
    let body = col().gap(18.0).children(page_error(s));
    let body = if r.awaiting_run.is_some() {
        body.child(components::empty_state(
            "routine-report-loading",
            "Loading the report…",
            None,
            false,
        ))
    } else if r.report_missing {
        body.child(components::empty_state(
            "routine-report-missing",
            "The report could not be loaded",
            Some("It may have been deleted, or its host is offline.".into()),
            false,
        ))
    } else if let Some(a) = s.shown_routine(mobile) {
        body.children(routine_detail(s, a, k, mobile))
    } else if let Some(run) = held_run(s) {
        // A report whose automation is gone from the list can still be read.
        body.children(run_detail(s, None, run, k, mobile))
    } else if r.loaded {
        body.child(components::empty_state(
            "routine-gone",
            "This automation no longer exists",
            None,
            false,
        ))
    } else {
        body.child(components::empty_state(
            "routines-loading",
            "Loading automations…",
            None,
            false,
        ))
    };
    pane("routine-detail", mobile, bottom, body)
}

fn held_run(s: &AppState) -> Option<&AutomationRunRecord> {
    let picked = s.routines.selected_run.as_deref()?;
    let runs = s.routines.runs_of(s.routines.selected_routine.as_deref()?);
    runs.iter().find(|run| run.id == picked)
}

/// Run now, Edit, and Pause or Resume.
fn routine_actions(s: &AppState, a: &AutomationRecord, k: &Kit) -> Vec<El> {
    let (run_id, edit_id, toggle_id) = (a.id.clone(), a.id.clone(), a.id.clone());
    let mut actions = Vec::new();
    if s.can_run_routine_now(a) {
        let starting = s.routines.running_now.is_some();
        let label = if s.routines.running_now.as_deref() == Some(a.id.as_str()) {
            "Starting…"
        } else {
            "Run now"
        };
        actions.push(
            forms::xs_secondary_button(
                label,
                starting,
                move |st: &mut AppState| st.run_routine_now(&run_id),
                k,
            )
            .key("routine-run"),
        );
    }
    actions.push(
        forms::xs_secondary_button(
            "Edit",
            false,
            move |st: &mut AppState| st.open_edit_routine(&edit_id),
            k,
        )
        .key("routine-edit"),
    );
    if a.status != AutomationStatus::Done {
        let active = a.status == AutomationStatus::Active;
        actions.push(
            forms::xs_secondary_button(
                if active { "Pause" } else { "Resume" },
                false,
                move |st: &mut AppState| st.set_routine_enabled(&toggle_id, !active),
                k,
            )
            .key("routine-toggle"),
        );
    }
    actions
}

fn routine_detail(s: &AppState, a: &AutomationRecord, k: &Kit, mobile: bool) -> Vec<El> {
    let c = ds::c();
    let title = text(a.name.clone())
        .key("routine-title")
        .font(ty::context_header())
        .color(c.primary)
        .grow(1.0)
        .min_w(0.0)
        .pt(3.0)
        .wrap();
    let head = if mobile {
        title
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .items_start()
            .child(title)
            .children(routine_actions(s, a, k))
    };
    let prompt = match &a.action {
        AutomationAction::Prompt { prompt } if !prompt.trim().is_empty() => Some(
            col()
                .key("routine-prompt-text")
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(10.0)
                .radius(r::MD)
                .fill(c.row_hover)
                .child(
                    text(prompt.trim().to_owned())
                        .font(ty::tool_row())
                        .color(c.text_soft)
                        .min_w(0.0)
                        .wrap()
                        .max_lines(6),
                ),
        ),
        _ => None,
    };
    let mut out = vec![
        col()
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .child(head)
            .child(
                text(s.describe_routine(a))
                    .key("routine-sentence")
                    .font(ty::body())
                    .color(c.text_soft)
                    .min_w(0.0)
                    .wrap(),
            )
            .children(prompt)
            .child(facts(s, a)),
        el().w_full().h(1.0).fill(c.border_shell).a11y_hidden(),
    ];
    match s.routines.shown_run(a) {
        Some(run) => out.extend(run_detail(s, Some(a), run, k, mobile)),
        None => out.push(
            text(if a.run_count > 0 && s.routines.selected_run.is_none() {
                "Loading its runs…"
            } else if a.status == AutomationStatus::Paused {
                "It has not run yet. Resume it to schedule the first run."
            } else {
                "It has not run yet."
            })
            .key("routine-no-runs")
            .font(ty::tool_row())
            .color(c.text_muted)
            .min_w(0.0)
            .wrap(),
        ),
    }
    out
}

/// Where it runs, what it may use, and when it runs next.
fn facts(s: &AppState, a: &AutomationRecord) -> El {
    let c = ds::c();
    let now = s.routines.now();
    let mut parts = vec![a.project_name.clone().unwrap_or_else(|| "All projects".into())];
    parts.extend(s.routine_launch(&a.target));
    if !a.approved_capabilities.is_empty() {
        let names: Vec<&str> = a
            .approved_capabilities
            .iter()
            .map(|cap| cap.strip_prefix("patterm.").unwrap_or(cap))
            .collect();
        parts.push(format!("can use {}", names.join(", ")));
    }
    if let Some(by) = Some(&a.created_by)
        .filter(|by| by.kind == RoutineCreatorType::Agent)
        .and_then(|by| by.name.as_deref())
    {
        parts.push(format!("created by {by}"));
    }
    let ends = a.expires_at.as_deref().and_then(parse_iso);
    if let Some(at) = ends {
        parts.push(format!("ends {}", day_and_time(at, now)));
    }
    let next = (a.status == AutomationStatus::Active).then(|| {
        let first = a.next_run_at.as_deref().and_then(parse_iso);
        let mut line = match (&a.trigger, first) {
            (AutomationTrigger::Every { .. }, Some(at)) => format!("Next run {}", until(at, now)),
            (_, first) => next_line(&a.trigger, &a.timezone, now, ends)
                .or_else(|| first.map(|at| format!("Next run {}", until(at, now))))
                .unwrap_or_else(|| "Not scheduled".into()),
        };
        if let Some(note) = zone_note(&a.trigger, &a.timezone, now) {
            line.push_str(" · ");
            line.push_str(&note);
        }
        line
    });
    let fact = |line: String| text(line).font(ty::caption()).color(c.text_muted).min_w(0.0).wrap();
    col()
        .key("routine-facts")
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(fact(parts.join(" · ")).shrink())
                .children(s.routine_host(a).map(|h| components::host_badge(&h))),
        )
        .children(next.map(fact))
}

/// A run: how it went, what it said, its conversation, and the runs around it.
fn run_detail(
    s: &AppState,
    a: Option<&AutomationRecord>,
    run: &AutomationRunRecord,
    k: &Kit,
    mobile: bool,
) -> Vec<El> {
    let c = ds::c();
    let runs = s.routines.runs_of(&run.automation_id);
    let (_, tone) = run_result(run);
    let head = row()
        .key("routine-run-heading")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .center_y()
        .child(
            text(run_heading(run, s.routines.now()))
                .font(ty::tool_row_medium())
                .color(if tone == RunTone::Danger {
                    c.danger
                } else {
                    c.primary
                })
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .children(run_strip(&run.automation_id, runs, true));
    let open = s.can_open_run_conversation(run).then(|| {
        let id = run.id.clone();
        row().child(
            forms::xs_secondary_button(
                "Open conversation",
                false,
                move |st: &mut AppState| st.open_run_conversation(&id),
                k,
            )
            .key("routine-open-conversation"),
        )
    });
    let mut out = vec![
        col()
            .key(format!("run-{}", run.id))
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(head)
            .children(run_body(a, run, open.is_some(), k, mobile))
            .children(open),
    ];
    if runs.len() > 1 {
        out.push(
            col()
                .key("routine-runs")
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(heading("Recent runs"))
                .child(
                    col()
                        .min_w(0.0)
                        .mx(-8.0)
                        .children(runs.iter().map(|r| run_row(s, r, r.id == run.id, mobile))),
                ),
        );
    }
    out
}

/// What a run returned or reported. An agent's report is Markdown; a script's output is not.
fn run_body(
    a: Option<&AutomationRecord>,
    run: &AutomationRunRecord,
    talks: bool,
    k: &Kit,
    mobile: bool,
) -> Vec<El> {
    let c = ds::c();
    let script = a.is_some_and(|a| is_code(&a.action));
    let report = run.report.as_deref().or(run.excerpt.as_deref()).map(str::trim);
    let output = run.output.as_deref().map(str::trim).filter(|o| Some(*o) != report);
    let (output, report) = match (output, report) {
        // A prompt's only text is the agent's, whichever field holds it.
        (Some(output), None) if !script && a.is_some() => (None, Some(output)),
        pair => pair,
    };
    // A run that ended early keeps its reason in both, ahead of its output.
    let report = report.filter(|report| !output.is_some_and(|output| output.starts_with(report)));
    let mut out = Vec::new();
    if let Some(output) = output.map(script_output).filter(|o| !o.is_empty()) {
        out.push(output_block(format!("run-output-{}", run.id), output));
    }
    if let Some(report) = report.filter(|r| !r.is_empty()) {
        out.push(
            col().key(format!("run-report-{}", run.id)).w_full().min_w(0.0).child(
                message_text::markdown(report, mobile)
                    .selectable(true)
                    .scroll_wide(true)
                    .wrap_anywhere(true)
                    .render(&ds::patterm_markdown_style(k)),
            ),
        );
    }
    if out.is_empty() {
        let note = match run_result(run) {
            _ if running(run) && talks => {
                "The agent has not reported yet. Open its conversation to watch or reply."
            }
            _ if running(run) => "It has not reported yet.",
            ("Quiet", _) => "Nothing to report.",
            ("Sent", _) => "Sent. This run has no report of its own.",
            _ => "This run left no report.",
        };
        out.push(
            text(note)
                .key("run-note")
                .font(ty::tool_row())
                .color(c.text_muted)
                .min_w(0.0)
                .wrap(),
        );
    }
    out
}

/// A script's output without the wrapping it is stored in: a returned string loses its
/// quotes, and `null` says nothing.
fn script_output(output: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(output) {
        Ok(serde_json::Value::String(text)) => text,
        Ok(serde_json::Value::Null) => String::new(),
        _ => output.to_owned(),
    }
}

fn output_block(key: String, body: String) -> El {
    let c = ds::c();
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .radius(r::MD)
        .fill(c.tool_block_bg)
        .border(1.0, c.tool_border)
        .child(
            text(body)
                .font(ty::mono_xs())
                .color(c.tool_code)
                .selectable(true)
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

fn run_row(s: &AppState, run: &AutomationRunRecord, selected: bool, mobile: bool) -> El {
    let c = ds::c();
    let now = s.routines.now();
    let when = ago(run_time(run), now);
    let (result, tone) = run_result(run);
    let summary = run
        .excerpt
        .as_deref()
        .or(run.report.as_deref())
        .map(str::to_owned)
        .or_else(|| run.output.as_deref().map(script_output))
        .and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned));
    let (automation, id) = (run.automation_id.clone(), run.id.clone());
    row()
        .key(format!("run-row-{}", run.id))
        .role("button")
        .label(format!("{result} {when}"))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { sz::TOUCH_MIN_H } else { 30.0 })
        .px(8.0)
        .gap(12.0)
        .center_y()
        .radius(r::TAB)
        .fill(if selected {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.select_routine_run(&automation, &id);
            tx.scroll_into_view("routine-run-heading");
        })
        .child(text(when).font(ty::compact()).color(c.text_muted).w(104.0).single_line())
        .child(
            text(result)
                .font(ty::compact())
                .color(match tone {
                    RunTone::Danger => c.danger,
                    RunTone::Active => c.warning,
                    RunTone::Reported => c.text_soft,
                    RunTone::Quiet => c.text_muted,
                })
                .w(66.0)
                .single_line(),
        )
        .child(
            text(summary.unwrap_or_default())
                .font(ty::compact())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

// ---------------------------------------------------------------------------
// Create and edit
// ---------------------------------------------------------------------------

const TRIGGERS: [TriggerKind; 4] = [
    TriggerKind::Weekly,
    TriggerKind::Every,
    TriggerKind::Once,
    TriggerKind::Cron,
];
const TRIGGER_LABELS: [&str; 4] = ["Repeat", "Interval", "Once", "Cron"];
/// Height of the words, fields and choices that make up the form's sentence.
const WORD_H: f32 = 30.0;

fn editor_title(s: &AppState) -> String {
    let d = &s.routines.draft;
    let title = if d.editing.is_some() {
        "Edit automation"
    } else {
        "New automation"
    };
    // The host the form saves to stays in view while editing.
    match &d.pin.host {
        Some(host) => format!("{title} on {host}"),
        None => title.to_owned(),
    }
}

fn field(label: &str, control: El) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(forms::field_label(label.to_owned()))
        .child(control)
}

fn hint(body: &str) -> El {
    text(body.to_owned())
        .font(ty::caption())
        .color(ds::c().text_muted)
        .min_w(0.0)
        .wrap()
}

/// A plain word of the sentence.
fn word(body: &str) -> El {
    row()
        .h(WORD_H)
        .center_y()
        .child(text(body.to_owned()).font(ty::ui_row()).color(ds::c().text_muted).single_line())
}

/// A choice within the sentence: its value, in a chip that opens the list.
fn slot(value: &str, name: &str, open: bool) -> El {
    let c = ds::c();
    row()
        .role("button")
        .focusable(true)
        .label(format!("{name}: {value}"))
        .h(WORD_H)
        .min_w(0.0)
        .max_w(300.0)
        .px(10.0)
        .gap(5.0)
        .radius(r::SM)
        .center_y()
        .fill(if open { c.chip_active } else { c.chip_bg })
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .child(
            text(value.to_owned())
                .font(ty::ui_control())
                .color(c.primary)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(c.text_muted))
}

/// The form's shared pieces for one frame.
struct Form<'a, 'l> {
    s: &'a AppState,
    k: &'a Kit,
    mobile: bool,
    layer: &'l mut Vec<El>,
}

impl Form<'_, '_> {
    /// A searchable choice in the sentence.
    #[allow(clippy::too_many_arguments)]
    fn search(
        &mut self,
        key: &str,
        name: &str,
        placeholder: &str,
        value: &str,
        options: &[ComboboxOption],
        current: &str,
        access: fn(&mut AppState) -> &mut ComboboxState,
        state: &ComboboxState,
        choose: fn(&mut AppState, &str),
    ) -> El {
        let trigger = slot(value, name, state.is_open());
        let choose = move |st: &mut AppState, value: &str, _: &mut rune::Tx| choose(st, value);
        if self.mobile {
            components::searchable_select_mobile(
                key,
                state,
                options,
                access,
                Some(current),
                name,
                placeholder,
                300.0,
                Placement::BottomStart,
                Some(trigger),
                None,
                choose,
                self.k,
                self.layer,
                self.s.sheet_bottom_inset(),
            )
        } else {
            components::searchable_select(
                key,
                state,
                options,
                access,
                Some(current),
                name,
                placeholder,
                340.0,
                Placement::BottomStart,
                Some(trigger),
                None,
                choose,
                self.k,
                self.layer,
            )
        }
    }

    /// A short choice in the sentence.
    fn pick(
        &mut self,
        key: &str,
        name: &str,
        options: &[SelectOption],
        current: &str,
        access: fn(&mut AppState) -> &mut SelectState,
        state: &SelectState,
        choose: fn(&mut AppState, &str),
    ) -> El {
        let c = ds::c();
        let choose = move |st: &mut AppState, value: &str, _: &mut rune::Tx| choose(st, value);
        let trigger = if self.mobile {
            components::inline_select_mobile(
                key,
                state,
                options,
                access,
                Some(current),
                name,
                Placement::BottomStart,
                choose,
                self.k,
                self.layer,
                self.s.sheet_bottom_inset(),
            )
        } else {
            components::inline_select(
                key,
                state,
                options,
                access,
                Some(current),
                name,
                Placement::BottomStart,
                choose,
                self.k,
                self.layer,
            )
        };
        trigger
            .h(WORD_H)
            .px(10.0)
            .radius(r::SM)
            .fill(if state.is_open() {
                c.chip_active
            } else {
                c.chip_bg
            })
            .hover_fill(c.chip_hover)
            .press_fill(c.chip_active)
    }

    fn input(
        &self,
        key: &str,
        name: &str,
        value: &rune::TextEdit,
        placeholder: &str,
        width: Option<f32>,
        edit: fn(&mut AppState) -> &mut rune::TextEdit,
    ) -> El {
        TextInput::new(value)
            .placeholder(placeholder)
            .label(name)
            .width(width)
            .height(WORD_H)
            .spellcheck(false)
            .on_edit(edit)
            .build(self.k)
            .key(key.to_owned())
    }

    fn schedule(&mut self) -> Vec<El> {
        let d = &self.s.routines.draft;
        let pickers = &self.s.routines.pickers;
        let time = self.input("routine-time", "Time", &d.time, "16:30", Some(76.0), |st| {
            &mut st.routines.draft.time
        });
        match d.trigger {
            TriggerKind::Weekly => {
                let options: Vec<SelectOption> = DaySet::ALL
                    .iter()
                    .map(|set| SelectOption::new(set.label(), set.label()))
                    .collect();
                let days = self.pick(
                    "routine-day-set",
                    "Days",
                    &options,
                    d.day_set.label(),
                    |st| &mut st.routines.pickers.days,
                    &pickers.days,
                    |st, value| {
                        if let Some(set) = DaySet::ALL.into_iter().find(|s| s.label() == value) {
                            st.set_draft_days(set);
                        }
                    },
                );
                let mut parts = Vec::new();
                if d.day_set != DaySet::Every {
                    parts.push(word("On"));
                }
                parts.push(days);
                if d.day_set == DaySet::Chosen {
                    parts.push(
                        components::diff_seg_groove((0..7).map(|day| {
                            // Monday first, as the week reads in en-GB.
                            let day = (day + 1) % 7;
                            components::seg_button(
                                day_short(day),
                                d.days.contains(&day),
                                move |st: &mut AppState| st.toggle_draft_day(day),
                            )
                            .key(format!("routine-day-{day}"))
                        }))
                        .key("routine-days"),
                    );
                }
                parts.extend([word("at"), time]);
                parts
            }
            TriggerKind::Every => {
                let count =
                    self.input("routine-every", "Interval", &d.every, "15", Some(64.0), |st| {
                        &mut st.routines.draft.every
                    });
                let options: Vec<SelectOption> = IntervalUnit::ALL
                    .iter()
                    .map(|u| SelectOption::new(u.label(), u.label()))
                    .collect();
                let unit = self.pick(
                    "routine-unit",
                    "Interval unit",
                    &options,
                    d.every_unit.label(),
                    |st| &mut st.routines.pickers.unit,
                    &pickers.unit,
                    |st, value| {
                        if let Some(u) = IntervalUnit::ALL.into_iter().find(|u| u.label() == value)
                        {
                            st.routines.draft.every_unit = u;
                        }
                    },
                );
                vec![word("Every"), count, unit]
            }
            TriggerKind::Once => {
                let date =
                    self.input("routine-date", "Date", &d.date, "2026-12-18", Some(116.0), |st| {
                        &mut st.routines.draft.date
                    });
                vec![word("Once, on"), date, word("at"), time]
            }
            TriggerKind::Cron => {
                let cron = self.input(
                    "routine-cron",
                    "Cron line",
                    &d.cron,
                    "*/15 * * * *",
                    Some(170.0),
                    |st| &mut st.routines.draft.cron,
                );
                vec![word("On the cron schedule"), cron]
            }
        }
    }

    /// Whom it starts: a new agent, a bot, or an agent already running.
    fn target(&mut self) -> El {
        let d = &self.s.routines.draft;
        let mut options: Vec<ComboboxOption> = RoutineHarness::ALL
            .into_iter()
            .map(|h| {
                let label = format!("New {} agent", harness_id(h).short_label());
                ComboboxOption::new(DraftTarget::Spawn(h).key(), label)
            })
            .collect();
        options.extend(
            self.s.routine_bots().into_iter().map(|(id, name)| {
                ComboboxOption::new(DraftTarget::Bot(id).key(), name).detail("Bot")
            }),
        );
        options.extend(self.s.routine_sessions().into_iter().map(|x| {
            let project = self.s.projects.iter().find(|p| p.id == x.project_id);
            ComboboxOption::new(DraftTarget::Session(x.process_id.clone()).key(), x.title.clone())
                .detail(
                    project.map_or("Running agent".into(), |p| format!("Running in {}", p.name)),
                )
        }));
        let current = d.target.key();
        // A bot that is gone, or an agent that has closed, still shows as what is saved.
        let value = self.s.target_name(&self.s.draft_target());
        self.search(
            "routine-target",
            "Agent or bot",
            "Search agents and bots…",
            &value,
            &options,
            &current,
            |st| &mut st.routines.pickers.target,
            &self.s.routines.pickers.target,
            |st, value| {
                if let Some(target) = DraftTarget::from_key(value) {
                    st.set_draft_target(target);
                }
            },
        )
    }

    /// The project it belongs to, or every project.
    fn project(&mut self) -> El {
        let d = &self.s.routines.draft;
        let mut projects = self.s.routine_projects();
        // An edited automation keeps its own scope, such as a project linked to this one.
        if let Some(current) = d
            .project_id
            .as_deref()
            .filter(|id| projects.iter().all(|p| p.id != *id))
            .and_then(|id| self.s.projects.iter().find(|p| p.id == id))
        {
            projects.push(current);
        }
        let mut options =
            vec![ComboboxOption::new("", "all projects").detail("Workspace automation")];
        options.extend(projects.into_iter().map(|p| {
            ComboboxOption::new(p.id.clone(), p.name.clone())
                .detail(p.host.clone().unwrap_or_else(|| p.path.clone()))
        }));
        let current = d.project_id.as_deref().unwrap_or("");
        let value = options
            .iter()
            .find(|o| o.id == current)
            .map_or(current, |o| &o.label)
            .to_owned();
        if self.s.draft_scope_fixed() {
            return word(&value);
        }
        self.search(
            "routine-project-picker",
            "Project",
            "Search projects…",
            &value,
            &options,
            current,
            |st| &mut st.routines.pickers.project,
            &self.s.routines.pickers.project,
            |st, value| {
                st.routines.draft.project_id = (!value.is_empty()).then(|| value.to_owned());
            },
        )
    }

    /// What a new agent starts with: the CLI's default, a saved preset or a model.
    fn launch(&mut self, harness: RoutineHarness) -> El {
        let d = &self.s.routines.draft;
        let mut options = vec![ComboboxOption::new(
            DraftLaunch::Default.key(),
            "its default model",
        )];
        let mut presets = self.s.routine_presets(harness);
        if let DraftLaunch::Preset(name) = &d.launch
            && !presets.contains(name)
        {
            presets.push(name.clone());
        }
        options.extend(presets.into_iter().map(|name| {
            ComboboxOption::new(DraftLaunch::Preset(name.clone()).key(), name).detail("Preset")
        }));
        options.extend(
            self.s.routine_models(harness_id(harness)).iter().map(|m| {
                ComboboxOption::new(DraftLaunch::Model(m.id.clone()).key(), m.label.clone())
            }),
        );
        let current = d.launch.key();
        if let DraftLaunch::Model(id) = &d.launch
            && options.iter().all(|o| o.id != current)
        {
            options.push(ComboboxOption::new(current.clone(), id.clone()));
        }
        let value = options
            .iter()
            .find(|o| o.id == current)
            .map_or_else(String::new, |o| o.label.clone());
        self.search(
            "routine-launch",
            "Model",
            "Search presets and models…",
            &value,
            &options,
            &current,
            |st| &mut st.routines.pickers.launch,
            &self.s.routines.pickers.launch,
            |st, value| st.routines.draft.launch = DraftLaunch::from_key(value),
        )
    }

    /// Where a new agent's report goes.
    fn delivery(&mut self) -> El {
        let d = &self.s.routines.draft;
        let mut options = vec![
            SelectOption::new("notification", "a notification"),
            SelectOption::new("assistant", "Assistant"),
        ];
        let mut bots = self.s.routine_report_bots();
        bots.retain(|(id, _)| id != "assistant");
        if let Some(id) = d.delivery_bot.as_ref().filter(|id| bots.iter().all(|(b, _)| b != *id)) {
            bots.push((id.clone(), id.clone()));
        }
        options.extend(
            bots.into_iter().map(|(id, name)| SelectOption::new(format!("bot:{id}"), name)),
        );
        options.push(SelectOption::new("none", "this page only"));
        let current = match (d.delivery, &d.delivery_bot) {
            (RoutineDelivery::Bot, Some(id)) => format!("bot:{id}"),
            (delivery, _) => delivery.as_str().to_owned(),
        };
        self.pick(
            "routine-delivery",
            "Report goes to",
            &options,
            &current,
            |st| &mut st.routines.pickers.delivery,
            &self.s.routines.pickers.delivery,
            |st, value| {
                let d = &mut st.routines.draft;
                d.delivery_bot = value.strip_prefix("bot:").map(str::to_owned);
                d.delivery = match value {
                    "notification" => RoutineDelivery::Notification,
                    "assistant" => RoutineDelivery::Assistant,
                    "none" => RoutineDelivery::None,
                    _ => RoutineDelivery::Bot,
                };
            },
        )
    }

    /// The whole automation as one sentence of words and choices.
    fn sentence(&mut self) -> El {
        let d = &self.s.routines.draft;
        let spawn = match &d.target {
            DraftTarget::Spawn(harness) => Some(*harness),
            _ => None,
        };
        let mut parts = self.schedule();
        if d.action == ActionKind::Code {
            parts.extend([
                word("run a script in"),
                self.project(),
                word("and if it returns something,"),
            ]);
            parts.push(word(if spawn.is_some() { "start" } else { "tell" }));
            parts.push(self.target());
            if let Some(harness) = spawn {
                parts.extend([word("with"), self.launch(harness)]);
            }
        } else {
            parts.extend([word("ask"), self.target()]);
            if let Some(harness) = spawn {
                parts.extend([word("with"), self.launch(harness)]);
            }
            parts.extend([word("in"), self.project(), word("to:")]);
        }
        row()
            .key("routine-sentence-form")
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(7.0)
            .center_y()
            .children(parts)
    }

    fn more(&mut self) -> El {
        let c = ds::c();
        let d = &self.s.routines.draft;
        let spawn = matches!(d.target, DraftTarget::Spawn(_));
        let advanced = d.advanced;
        let toggle = row()
            .key("routine-advanced")
            .role("button")
            .label(if advanced {
                "Hide options"
            } else {
                "More options"
            })
            .expanded(advanced)
            .focusable(true)
            .h(26.0)
            .px(8.0)
            .ml(-8.0)
            .gap(5.0)
            .center_y()
            .radius(r::TAB)
            .fill(Color::TRANSPARENT)
            .hover_fill(c.row_hover)
            .press_fill(c.row_active)
            .on_press(|st: &mut AppState| st.routines.draft.advanced = !st.routines.draft.advanced)
            .child(
                text(if advanced {
                    "Hide options"
                } else {
                    "More options"
                })
                .font(ty::compact())
                .color(c.text_muted)
                .single_line(),
            )
            .child(
                icon(
                    if advanced {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    12.0,
                )
                .color(c.text_muted),
            );
        let mut out = col().w_full().min_w(0.0).gap(12.0).child(row().child(toggle));
        if !advanced {
            return out;
        }
        if spawn {
            let delivery = self.delivery();
            out = out.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(7.0)
                    .center_y()
                    .child(word("Send its report to"))
                    .child(delivery),
            );
        }
        let zone = self.input("routine-timezone", "Time zone", &d.timezone, "UTC", None, |st| {
            &mut st.routines.draft.timezone
        });
        let expires = self.input("routine-expires", "Ends", &d.expires, "Never", None, |st| {
            &mut st.routines.draft.expires
        });
        let (zone, expires) = (
            field("Time zone", zone),
            field("Ends (a date such as 2027-01-31)", expires),
        );
        out.child(if self.mobile {
            col().w_full().min_w(0.0).gap(12.0).child(zone).child(expires)
        } else {
            row()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .items_start()
                .child(col().grow(1.0).flex_basis(0.0).min_w(0.0).child(zone))
                .child(col().grow(1.0).flex_basis(0.0).min_w(0.0).child(expires))
        })
    }

    /// The prompt or script. A saved script is shown as it is, with what it may use.
    fn action(&self) -> Vec<El> {
        let (s, k) = (self.s, self.k);
        let d = &s.routines.draft;
        let saved = d.editing.as_deref().and_then(|id| s.routines.routine(id));
        if d.action == ActionKind::Prompt {
            return vec![
                TextArea::new(&d.prompt)
                    .placeholder("Summarise today's merged PRs and anything waiting on review.")
                    .label("Prompt")
                    .width(None)
                    .auto_grow(4, 14)
                    .on_edit(|st: &mut AppState| &mut st.routines.draft.prompt)
                    .build(k)
                    .key("routine-prompt"),
                hint(
                    "{{date}}, {{weekday}}, {{since}} and {{last_run_at}} are filled in on each run.",
                ),
            ];
        }
        let Some(a) = saved else {
            return vec![
                TextArea::new(&d.code)
                    .placeholder(
                        "// Return null to stay quiet, or a string or { prompt } to pass on.\n\
                         state.checks = (state.checks ?? 0) + 1;\nreturn null;",
                    )
                    .label("Script")
                    .width(None)
                    .spellcheck(false)
                    .auto_grow(6, 18)
                    .on_edit(|st: &mut AppState| &mut st.routines.draft.code)
                    .build(k)
                    .key("routine-code"),
                hint(
                    "A quiet run costs no tokens. Using the shell, the network or tools that ask \
                     first needs your approval once, when you create it. The script cannot be \
                     changed afterwards.",
                ),
            ];
        };
        let code = match &a.action {
            AutomationAction::Code { code, .. } => code.clone(),
            AutomationAction::Prompt { .. } => String::new(),
        };
        let mut out = vec![
            output_block("routine-code-view".into(), code),
            hint(
                "A saved script cannot be changed, so what you approved stays what runs. To \
                 change it, delete this automation and create another.",
            ),
        ];
        if let Some(state) = a.state.as_ref().and_then(|v| serde_json::to_string_pretty(v).ok()) {
            out.push(field(
                "What it remembers between runs",
                output_block("routine-state".into(), state),
            ));
        }
        out
    }
}

/// The form, in the open automation's place, with its buttons fixed below it.
fn editor(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let d = &s.routines.draft;
    let now = s.routines.now();
    let saved = d.editing.as_deref().and_then(|id| s.routines.routine(id));
    let kinds = forms::segmented(
        &TRIGGER_LABELS,
        None,
        TRIGGERS.iter().position(|t| *t == d.trigger),
        "How it repeats",
        |st: &mut AppState, i, _| {
            if let Some(kind) = TRIGGERS.get(i) {
                st.set_draft_trigger(*kind);
            }
        },
        k,
    )
    .key("routine-trigger");
    let name = TextInput::new(&d.name)
        .placeholder("Daily PR roundup")
        .label("Name")
        .width(None)
        .height(34.0)
        .autofocus()
        .on_edit(|st: &mut AppState| &mut st.routines.draft.name)
        .on_submit(|st: &mut AppState, _| st.save_routine())
        .build(k)
        .key("routine-name");

    let mut form = Form {
        s,
        k,
        mobile,
        layer,
    };
    let sentence = form.sentence();
    let action = form.action();
    let more = form.more();
    let next = match s.draft_schedule() {
        Ok(trigger) => {
            let ends = s.draft_ends();
            let none = if ends.is_some() {
                "It ends before its next run."
            } else {
                "That time has passed."
            };
            let mut line =
                next_line(&trigger, &d.timezone.text, now, ends).unwrap_or_else(|| none.into());
            if let Some(note) = zone_note(&trigger, &d.timezone.text, now) {
                line.push_str(" · ");
                line.push_str(&note);
            }
            line
        }
        Err(problem) => problem,
    };
    let title = (!mobile).then(|| {
        text(editor_title(s))
            .font(ty::context_header())
            .color(c.primary)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
    });
    let body = col()
        .key("routine-form")
        .gap(16.0)
        .child(row().w_full().min_w(0.0).gap(12.0).center_y().children(title).child(kinds))
        .children(d.error.as_deref().map(error_banner))
        .child(field("Name", name))
        .child(sentence)
        .child(col().w_full().min_w(0.0).gap(8.0).children(action))
        .child(
            text(next)
                .key("routine-next")
                .font(ty::caption())
                .color(c.text_muted)
                .min_w(0.0)
                .wrap(),
        )
        .child(more);

    let script = d.action == ActionKind::Code;
    let aside = match saved {
        Some(a) => {
            let id = a.id.clone();
            forms::xs_ghost_danger_button("Delete", move |st: &mut AppState| {
                st.ask_delete_routine(&id)
            })
            .key("routine-delete")
            .ml(-6.0)
        }
        None => forms::xs_ghost_button(
            if script {
                "Use a prompt instead"
            } else {
                "Use a script instead"
            },
            move |st: &mut AppState| {
                st.routines.draft.action = if script {
                    ActionKind::Prompt
                } else {
                    ActionKind::Code
                };
            },
            k,
        )
        .key("routine-type")
        .ml(-8.0),
    };
    let save = match (saved.is_some(), d.pending) {
        (true, false) => "Save",
        (true, true) => "Saving…",
        (false, false) => "Create",
        (false, true) => "Creating…",
    };
    let footer = row()
        .key("routine-form-footer")
        .w_full()
        .min_w(0.0)
        .max_w(DETAIL_MAX_W + 56.0)
        .px(if mobile { 12.0 } else { 28.0 })
        .pt(10.0)
        .pb(if mobile {
            10.0 + s.sheet_bottom_inset()
        } else {
            12.0
        })
        .gap(8.0)
        .center_y()
        .child(aside)
        .child(spacer())
        .child(forms::compact_secondary_button(
            "Cancel",
            false,
            |st: &mut AppState| st.close_routine_editor(),
            k,
        ))
        .child(
            forms::compact_primary_button(
                save,
                d.pending,
                |st: &mut AppState| st.save_routine(),
                k,
            )
            .key("routine-save"),
        );
    col()
        .key("routine-editor")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(pane("routine-form-scroll", mobile, 24.0, body))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
                .child(footer),
        )
}

/// Mounts the delete confirmation into `layer`.
pub fn mount_dialogs(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(id) = s.routines.confirm_delete.as_deref() else {
        return;
    };
    let name = s
        .routines
        .routine(id)
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "this automation".into());
    components::confirm_dialog(
        "routine-delete-confirm",
        "Delete automation?",
        match s.routines.host.selected() {
            Some(host) => {
                format!("Delete {name} and its run history on {host}? Running agents keep running.")
            }
            None => format!("Delete {name} and its run history? Running agents keep running."),
        },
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

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::state::{AppState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn has_key(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn shows(rt: &Runtime<AppState>, needle: &str) -> bool {
        rt.elements().into_iter().any(|e| {
            !e.exiting && (e.text.as_deref() == Some(needle) || e.label.as_deref() == Some(needle))
        })
    }

    #[test]
    fn empty_state_offers_create_automation_in_both_viewports() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.routines.routines.clear();
            state.routines.runs.clear();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Routines);
            let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            assert!(has_key(&rt, "routines-empty"), "empty card at {vw}");
            assert!(shows(&rt, "No automations yet"));
            assert!(shows(&rt, super::EMPTY_BODY));
            assert!(shows(&rt, "Create automation"));
            assert!(has_key(&rt, "routines-new"));

            rt.update(|s, _| s.open_new_routine());
            settle(&mut rt);
            assert!(has_key(&rt, "routine-form"));
            assert!(has_key(&rt, "routine-type"), "create offers Script or Prompt");
        }
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    /// The Host select shows only once a connected host shares its agents, in the header
    /// on a desktop and the toolbar on a phone, and a form names the host it saves to.
    #[test]
    fn host_select_appears_with_a_sharing_host_and_forms_name_it() {
        let peers = |show: bool| {
            serde_json::from_value(serde_json::json!({
                "self": { "host_id": "h_me", "name": "desk" },
                "accepts_pairing": false, "pairing_blocked": null, "password_set": false,
                "peers": [{
                    "host_id": "h_work", "name": "work", "direction": "outbound", "url": null,
                    "grant_id": null, "show_agents": show, "created_at": "2026-12-01T00:00:00Z",
                    "last_connected_at": null, "last_error": null,
                    "link": { "state": "connected", "error": null, "since": "2026-12-01T00:00:00Z" },
                    "projects": [],
                }],
            }))
            .ok()
        };
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.settings.hosts = peers(false);
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Routines);
            let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            assert!(
                !has_key(&rt, "routines-host-trigger"),
                "a host hiding its agents offers nothing at {vw}"
            );
            rt.update(|s, _| s.settings.hosts = peers(true));
            settle(&mut rt);
            let picker =
                find(&rt, "routines-host-trigger").unwrap_or_else(|| panic!("host select at {vw}"));
            assert!(picker.target[0] + picker.target[2] <= vw + 0.5, "{:?}", picker.target);
            if vw > 600.0 {
                let header = find(&rt, "standalone-header").expect("shell header");
                assert!(
                    picker.target[1] >= header.target[1] - 0.5
                        && picker.target[1] + picker.target[3]
                            <= header.target[1] + header.target[3] + 0.5
                );
            }
            rt.update(|s, _| {
                s.select_routines_host(Some("work".into()));
                s.open_new_routine();
            });
            settle(&mut rt);
            assert!(
                shows(&rt, "New automation on work"),
                "the form names its host at {vw}"
            );
            rt.update(|s, _| {
                s.close_routine_editor();
                s.select_routines_host(None);
                s.open_new_routine();
            });
            settle(&mut rt);
            assert!(shows(&rt, "New automation"));
        }
    }

    #[test]
    fn mobile_host_and_project_pickers_open_bottom_sheets() {
        fn tap(rt: &mut Runtime<AppState>, key: &str) {
            let [x, y, w, h] = find(rt, key).unwrap_or_else(|| panic!("{key} not mounted")).target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            settle(rt);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(rt);
        }
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mobile = vw < 640.0;
            let mut state = AppState::demo();
            state.settings.hosts = serde_json::from_value(serde_json::json!({
                "self": { "host_id": "h_me", "name": "desk" },
                "accepts_pairing": false, "pairing_blocked": null, "password_set": false,
                "peers": [{
                    "host_id": "h_work", "name": "work", "direction": "outbound", "url": null,
                    "grant_id": null, "show_agents": true, "created_at": "2026-12-01T00:00:00Z",
                    "last_connected_at": null, "last_error": null,
                    "link": { "state": "connected", "error": null, "since": "2026-12-01T00:00:00Z" },
                    "projects": [],
                }],
            }))
            .ok();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Routines);
            let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            tap(&mut rt, "routines-host-trigger");
            if mobile {
                let sheet = find(&rt, "routines-host-sheet").expect("host sheet");
                assert!(
                    sheet.target[0] >= -0.5
                        && sheet.target[0] + sheet.target[2] <= vw + 0.5
                        && sheet.target[1] + sheet.target[3] <= vh + 0.5
                );
                assert!(find(&rt, "routines-host-content").is_none());
            } else {
                assert!(find(&rt, "routines-host-content").is_some());
                assert!(find(&rt, "routines-host-sheet").is_none());
            }
            tap(&mut rt, "routines-host-option-work");
            assert_eq!(rt.state.routines.host.selected(), Some("work"));
            assert!(find(&rt, "routines-host-sheet").is_none());
            assert!(find(&rt, "routines-host-content").is_none());

            let mut state = AppState::demo();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Routines);
            state.open_new_routine();
            let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            tap(&mut rt, "routine-project-picker-trigger");
            if mobile {
                let sheet = find(&rt, "routine-project-picker-sheet").expect("project sheet");
                assert!(
                    sheet.target[0] >= -0.5
                        && sheet.target[0] + sheet.target[2] <= vw + 0.5
                        && sheet.target[1] + sheet.target[3] <= vh + 0.5
                );
                assert!(find(&rt, "routine-project-picker-content").is_none());
            } else {
                assert!(find(&rt, "routine-project-picker-content").is_some());
                assert!(find(&rt, "routine-project-picker-sheet").is_none());
            }
            let option_key = rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && e.key
                            .as_deref()
                            .is_some_and(|k| k.starts_with("routine-project-picker-option-"))
                })
                .and_then(|e| e.key)
                .expect("project option");
            let project_id =
                option_key.trim_start_matches("routine-project-picker-option-").to_owned();
            tap(&mut rt, &option_key);
            assert_eq!(
                rt.state.routines.draft.project_id.as_deref(),
                (!project_id.is_empty()).then_some(project_id.as_str())
            );
            assert!(find(&rt, "routine-project-picker-sheet").is_none());
            assert!(find(&rt, "routine-project-picker-content").is_none());
        }
    }

    #[test]
    fn desktop_shows_the_list_beside_the_open_automation() {
        let mut state = AppState::demo();
        state.open_tab(Tab::Routines);
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        // The title and `+ New` live in the 44px shell header.
        let header = find(&rt, "standalone-header").expect("shell header");
        assert!((header.target[3] - 44.0).abs() < 0.5);
        let new = find(&rt, "routines-new").expect("New");
        assert!((new.target[3] - 28.0).abs() < 0.5, "New is h-7: {:?}", new.target);
        assert!(
            new.target[1] >= header.target[1] - 0.5
                && new.target[1] + new.target[3] <= header.target[1] + header.target[3] + 0.5
        );
        assert!(!has_key(&rt, "routines-toolbar"), "no duplicate desktop toolbar");

        for group in ["Needs you", "Coming up", "Paused"] {
            assert!(shows(&rt, group), "{group}");
        }
        assert!(
            shows(&rt, "Last 10 runs: 2 failed, 8 quiet"),
            "the strip says what it shows"
        );

        // The first one listed opens by itself, on its newest run.
        let (list, detail) = (
            find(&rt, "routines-list").expect("list"),
            find(&rt, "routine-detail").expect("detail"),
        );
        assert!((list.target[2] - super::LIST_W).abs() < 2.0, "{:?}", list.target);
        assert!(detail.target[0] >= list.target[0] + list.target[2] - 1.0);
        assert!(shows(
            &rt,
            "Every 15 minutes, run a script. If it returns something, send it to Patterm Assistant."
        ));
        assert!(
            has_key(&rt, "run-output-run_ci_2"),
            "a script's output shows as it is"
        );

        // Another opens beside the list, and its earlier runs open in place.
        rt.update(|s, _| s.open_routine("routine_roundup"));
        settle(&mut rt);
        assert!(has_key(&rt, "routines-list") && has_key(&rt, "routine-prompt-text"));
        let runs = rt.state.routines.runs_of("routine_roundup");
        let (newest, older) = (runs[0].id.clone(), runs[2].id.clone());
        assert!(
            has_key(&rt, &format!("run-report-{newest}")),
            "an agent's report is Markdown"
        );
        rt.update(|s, _| s.select_routine_run("routine_roundup", &older));
        settle(&mut rt);
        assert!(has_key(&rt, &format!("run-{older}")) && !has_key(&rt, &format!("run-{newest}")));
    }

    #[test]
    fn a_saved_script_is_shown_rather_than_edited() {
        let mut state = AppState::demo();
        state.open_tab(Tab::Routines);
        state.open_edit_routine("routine_audit");
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(has_key(&rt, "routine-code-view"));
        assert!(!has_key(&rt, "routine-code"));
        assert!(
            !has_key(&rt, "routine-project-picker-trigger"),
            "its project is fixed"
        );
        assert!(!has_key(&rt, "routine-type"), "type is fixed once created");
        assert!(has_key(&rt, "routine-delete"));

        // A bot needs no model; a new agent offers one, and where its report goes.
        assert!(!has_key(&rt, "routine-launch-trigger"));
        rt.update(|s, _| {
            s.set_draft_target(super::DraftTarget::Spawn(super::RoutineHarness::Codex));
            s.routines.draft.advanced = true;
        });
        settle(&mut rt);
        assert!(has_key(&rt, "routine-launch-trigger"));
        assert!(has_key(&rt, "routine-delivery-trigger"));
    }

    /// A phone steps from the list to an automation to its form, and back the same way.
    #[test]
    fn phone_back_steps_from_the_form_to_the_automation_to_the_list() {
        let mut state = AppState::demo();
        state.mobile_screen = MobileScreen::Detail;
        state.open_tab(Tab::Routines);
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(has_key(&rt, "routines-list") && !has_key(&rt, "routine-detail"));
        rt.update(|s, _| s.open_routine("routine_roundup"));
        settle(&mut rt);
        assert!(has_key(&rt, "routine-detail") && !has_key(&rt, "routines-list"));
        rt.update(|s, _| s.open_edit_routine("routine_roundup"));
        settle(&mut rt);
        assert!(has_key(&rt, "routine-form") && !has_key(&rt, "routine-detail"));
        for shown in ["routine-detail", "routines-list"] {
            rt.update(|s, _| assert!(s.routines_step_back()));
            settle(&mut rt);
            assert!(has_key(&rt, shown), "{shown}");
        }
        rt.update(|s, _| assert!(!s.routines_step_back(), "the list leaves the page"));
    }
}
