//! Automations (`RoutinesPage.vue`), their run reports (`RoutineLogPage.vue`) and the
//! Create / Edit Automation dialog (`AutomationDialog.vue`), on Penpot Dark Zinc surfaces.
//!
//! On desktop the standalone shell already draws `←` and the page title, so the page
//! opens on Vue's toolbar: the subtitle, the Reports toggle and `+ New`.

use patterm_protocol::routines::{RoutineCreatorType, RoutineDelivery, RoutineHarness};
use rune::{Color, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, ComboboxOption, ControlSize, Kit, Placement, TextArea, TextInput,
};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::routines::{
    ActionKind, AutomationAction, AutomationRecord, AutomationRunRecord, AutomationStatus,
    ROUTINE_HOSTS, RoutinesPage, RunTone, TargetKind, TriggerKind, day_short, describe_trigger, format_when,
    harness_id, harness_label, next_run_label, outcome_label, outcome_tone, parse_iso,
    run_duration, run_text, run_time, status_tone, trigger_code,
};
use crate::state::{AppState, ConnState};

/// `max-w-[44rem]`.
const CONTENT_MAX_W: f32 = 704.0;
const SUBTITLE: &str = "Psychoscript checks & scheduled prompts.";
const EMPTY_BODY: &str = "Create a Psychoscript check that runs for zero tokens until it has \
                          something to report, or schedule a prompt.";

const REPORTS_SUBTITLE: &str = "What automation runs reported.";

/// The 44px standalone header's title (`RoutinesPage.vue` / `RoutineLogPage.vue`).
pub fn header_title(s: &AppState) -> &'static str {
    match s.routines.page {
        RoutinesPage::Log => "Reports",
        RoutinesPage::List => "Automations",
    }
}

pub fn header_subtitle(s: &AppState) -> Option<&'static str> {
    Some(match s.routines.page {
        RoutinesPage::Log => REPORTS_SUBTITLE,
        RoutinesPage::List => SUBTITLE,
    })
}

/// The Host select when a paired host shares its agents, then `Reports` (ghost, `h-7`)
/// and `+ New` (primary, `h-7`) at the header's right edge (`RoutinesPage.vue`).
pub fn header_actions(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> Vec<El> {
    let mut actions: Vec<El> = host_picker(s, k, layer, false).into_iter().collect();
    actions.push(reports_button(s, k, false));
    actions.push(new_button(k));
    actions
}

/// This host or a connected paired host; choosing one shows its automations and reports.
fn host_picker(s: &AppState, k: &Kit, layer: &mut Vec<El>, mobile: bool) -> Option<El> {
    let choose = |st: &mut AppState, host, tx: &mut rune::Tx| {
        tx.instant();
        st.select_routines_host(host);
    };
    if mobile {
        components::host_picker_mobile(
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
        components::host_picker(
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

fn reports_button(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let reports = s.routines.page == RoutinesPage::Log;
    let btn = if mobile {
        components::icon_button(
            "routines-reports",
            &icons::SCROLL_TEXT,
            if reports {
                "Back to automations"
            } else {
                "Reports"
            },
            32.0,
            |st: &mut AppState| st.toggle_routine_reports(),
        )
    } else {
        forms::xs_ghost_icon_button(
            "Reports",
            &icons::SCROLL_TEXT,
            |st: &mut AppState| st.toggle_routine_reports(),
            k,
        )
        .key("routines-reports")
    };
    // The toggle reads as pressed while Reports is showing.
    row()
        .radius(r::MD)
        .fill(if reports {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .child(btn)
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
    let body = match s.routines.page {
        RoutinesPage::List => list_page(s, k, mobile),
        RoutinesPage::Log => log_page(s, mobile),
    };
    // Desktop puts the title, subtitle and actions in the standalone shell's header.
    col()
        .key("routines-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .children(mobile.then(|| mobile_toolbar(s, k, layer)))
        .child(body)
}

// ---------------------------------------------------------------------------
// Phone toolbar
// ---------------------------------------------------------------------------

fn mobile_toolbar(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let reports = s.routines.page == RoutinesPage::Log;
    let lead = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(super::mobile_back_btn())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(header_title(s))
                        .font(ty::sidebar_title())
                        .color(c.primary)
                        .single_line(),
                )
                .child(
                    text(if reports { REPORTS_SUBTITLE } else { SUBTITLE })
                        .font(ty::caption())
                        .color(c.text_muted)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    row()
        .key("routines-toolbar")
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(lead)
        .children(host_picker(s, k, layer, true))
        .child(reports_button(s, k, true))
        .child(new_button(k))
}

// ---------------------------------------------------------------------------
// Shared pieces
// ---------------------------------------------------------------------------

fn centered(content: El) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .items_center()
        .child(content.w_full().max_w(CONTENT_MAX_W))
}

/// Outline badge (`Badge variant="outline"`): colour only where the user should look.
pub fn status_badge(label: &str, tone: RunTone) -> El {
    let c = ds::c();
    let (fill, border, fg) = match tone {
        RunTone::Danger => (c.danger.alpha(0.12), c.danger.alpha(0.35), c.danger),
        RunTone::Attention => (c.warning.alpha(0.10), c.warning.alpha(0.30), c.warning),
        RunTone::Fired => (
            c.accent_blue.alpha(0.10),
            c.accent_blue.alpha(0.30),
            c.accent_blue,
        ),
        RunTone::Success => (c.success.alpha(0.10), c.success.alpha(0.30), c.success),
        RunTone::Active => (c.row_active, c.border, c.primary),
        RunTone::Quiet => (Color::TRANSPARENT, c.border, c.text_faint),
        RunTone::Neutral => (c.chip_bg, c.border, c.text_muted),
    };
    // `Badge.vue`: `rounded-full border px-2.5 py-0.5 text-[10px] font-semibold`.
    let mut pill = row()
        .h(20.0)
        .px(10.0)
        .gap(5.0)
        .radius(r::FULL)
        .center_y()
        .fill(fill)
        .border(1.0, border);
    if tone == RunTone::Active {
        pill = pill.child(el().w(6.0).h(6.0).radius(3.0).fill(c.primary));
    }
    pill.child(text(label.to_owned()).font(badge_font()).color(fg).single_line())
}

/// `text-[10px] font-semibold`.
fn badge_font() -> TextStyle {
    TextStyle::new(10.0, 600.0).lh(14.0)
}

/// `text-xs font-medium uppercase tracking-wider text-muted-foreground`.
fn section_heading(label: &str) -> El {
    text(label.to_uppercase())
        .font(TextStyle::new(12.0, 500.0).lh(16.0).tracking(0.6))
        .color(ds::c().text_muted)
        .single_line()
}

fn kind_badge(a: &AutomationRecord) -> El {
    status_badge(
        if crate::state::routines::is_code(&a.action) {
            "Script"
        } else {
            "Prompt"
        },
        RunTone::Quiet,
    )
}

fn last_badge(a: &AutomationRecord) -> Option<El> {
    (a.last_outcome.is_some() || a.last_run.is_some()).then(|| {
        status_badge(
            outcome_label(a.last_outcome, a.last_run.as_ref()),
            outcome_tone(a.last_outcome, a.last_run.as_ref()),
        )
    })
}

fn run_badge(run: &AutomationRunRecord) -> El {
    status_badge(
        outcome_label(run.outcome, Some(run)),
        outcome_tone(run.outcome, Some(run)),
    )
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

fn section(label: &str, key: &str, rows: Vec<El>) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(section_heading(label))
        // `ul.-mx-2 space-y-0.5`: rows bleed 8px so their text aligns with the heading.
        .child(col().min_w(0.0).mx(-8.0).gap(2.0).children(rows))
}

fn chip(label: &str) -> El {
    let c = ds::c();
    row()
        .h(18.0)
        .px(6.0)
        .radius(r::SM)
        .center_y()
        .fill(c.chip_bg)
        .border(1.0, c.border_subtle)
        .child(
            text(label.to_owned())
                .font(ty::mono_xs())
                .color(c.text_muted)
                .single_line(),
        )
}

// ---------------------------------------------------------------------------
// Automations list
// ---------------------------------------------------------------------------

fn list_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    let mut content = col()
        .key("routines-list")
        .w_full()
        .min_w(0.0)
        .gap(26.0)
        .px(if mobile { 8.0 } else { 20.0 })
        .pt(20.0)
        .pb(40.0);
    if let Some(err) = &s.routines.error {
        content = content.child(error_banner(err));
    }

    if s.conn == ConnState::Live && !s.routines.loaded {
        content = content.child(components::empty_state(
            "routines-loading",
            "Loading automations…",
            None,
            false,
        ));
    } else {
        let attention = s.routines.attention();
        if !attention.is_empty() {
            content = content.child(section(
                "Needs attention",
                "routines-attention",
                attention
                    .into_iter()
                    .map(|(a, run)| attention_row(a, run))
                    .collect(),
            ));
        }
        let visible = s.visible_routines();
        if s.routines.routines.is_empty() {
            content = content.child(empty_card(k));
        } else {
            let recurring: Vec<&crate::state::routines::Routine> = visible
                .iter()
                .copied()
                .filter(|a| {
                    !matches!(
                        a.trigger,
                        crate::state::routines::AutomationTrigger::At { .. }
                    )
                })
                .collect();
            let mut once: Vec<&crate::state::routines::Routine> = visible
                .iter()
                .copied()
                .filter(|a| {
                    matches!(
                        a.trigger,
                        crate::state::routines::AutomationTrigger::At { .. }
                    )
                })
                .collect();
            once.sort_by_key(|a| match &a.trigger {
                crate::state::routines::AutomationTrigger::At { at, .. } => {
                    parse_iso(at).unwrap_or(i64::MAX)
                }
                _ => i64::MAX,
            });
            for (label, key, list) in [
                ("Scheduled", "routines-scheduled", recurring),
                ("One-time", "routines-once", once),
            ] {
                if list.is_empty() {
                    continue;
                }
                content = content.child(section(
                    label,
                    key,
                    list.into_iter()
                        .map(|a| routine_row(s, a, k, mobile))
                        .collect(),
                ));
            }
        }
    }

    col()
        .key("routines-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(centered(content))
}

/// Vue's empty state: a quiet bordered card with one call to action.
fn empty_card(k: &Kit) -> El {
    let c = ds::c();
    col()
        .key("routines-empty")
        .w_full()
        .min_w(0.0)
        .px(20.0)
        .py(48.0)
        .gap(6.0)
        .items_center()
        .radius(r::LG)
        .border(1.0, Color::WHITE.alpha(0.08))
        .border_dash(4.0, 3.0)
        .child(
            text("No automations yet")
                .font(ty::ui_control())
                .color(c.primary)
                .single_line(),
        )
        .child(
            text(EMPTY_BODY)
                .font(ty::caption())
                .color(c.text_muted)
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
}

fn attention_row(a: &AutomationRecord, run: Option<&AutomationRunRecord>) -> El {
    let c = ds::c();
    let detail = if a.consecutive_failures > 0 {
        let mut d = format!(
            "{} consecutive {}",
            a.consecutive_failures,
            if a.consecutive_failures == 1 {
                "failure"
            } else {
                "failures"
            }
        );
        if let Some(out) = &a.last_output {
            d.push_str(" · ");
            d.push_str(out);
        }
        d
    } else if let Some(run) = run {
        let mut d = format_when(run_time(run));
        if let Some(t) = run_text(run) {
            d.push_str(" · ");
            d.push_str(t.lines().next().unwrap_or_default());
        }
        d
    } else {
        String::new()
    };
    let (aid, run_id) = (a.id.clone(), run.map(|r| r.id.clone()));
    row()
        .key(format!("routine-attention-{}", a.id))
        .role("button")
        .label(format!("Inspect {}", a.name))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .radius(r::LG)
        .fill(c.danger.alpha(0.06))
        .border(1.0, c.danger.alpha(0.25))
        .on_press(move |st: &mut AppState| match &run_id {
            Some(rid) => st.open_routine_run(&aid, rid),
            None => st.open_edit_routine(&aid),
        })
        .child(components::unread_dot(run.is_some_and(|r| r.needs_you)))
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
                        .child(
                            text(a.name.clone())
                                .font(ty::tool_row_medium())
                                .color(c.primary)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(run.map(run_badge)),
                )
                .children((!detail.is_empty()).then(|| {
                    text(detail)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .min_w(0.0)
                        .truncate()
                })),
        )
}

fn routine_row(s: &AppState, a: &AutomationRecord, k: &Kit, mobile: bool) -> El {
    let c = ds::c();
    let id = a.id.clone();
    let host = s.routine_host(a);
    let can_run = s.can_run_routine_now(a);
    let active = a.status == AutomationStatus::Active;

    // `text-[13px]`, `font-medium` only while active.
    let name = text(a.name.clone())
        .font(if active {
            ty::tool_row_medium()
        } else {
            ty::tool_row()
        })
        .color(if active { c.primary } else { c.text_muted })
        .min_w(0.0)
        .truncate();
    let mut sub = format!(
        "{} · {} · {}",
        describe_trigger(&a.trigger),
        s.describe_target(&a.target),
        a.project_name.as_deref().unwrap_or("all projects")
    );
    if !mobile {
        sub.push_str(" · ");
        sub.push_str(&next_run_label(a));
    }
    if let Some(by) = Some(&a.created_by)
        .filter(|cb| cb.kind == RoutineCreatorType::Agent)
        .and_then(|cb| cb.name.as_deref())
    {
        sub.push_str(" · by ");
        sub.push_str(by);
    }
    let subline = text(sub)
        .font(ty::caption())
        .color(c.text_muted)
        .min_w(0.0)
        .truncate();
    let caps = (!a.approved_capabilities.is_empty()).then(|| {
        row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(4.0)
            .children(a.approved_capabilities.iter().map(|cap| chip(cap)))
    });

    // Vue's row is a button that opens Edit, with only the switch at the right; Edit, Delete
    // and Reports live in the dialog and the header. A local automation keeps a quiet Run now
    // that shows only while the row is hovered or focused, so the row at rest matches Vue.
    let run_now = can_run.then(|| {
        let run_id = id.clone();
        components::icon_button(
            format!("routine-run-{id}"),
            &icons::PLAY,
            format!("Run {} now", a.name),
            28.0,
            move |st: &mut AppState| st.run_routine_now(&run_id),
        )
        .group_opacity(0.0, 1.0)
    });
    let switch = (a.status != AutomationStatus::Done).then(|| {
        let toggle_id = id.clone();
        forms::row_switch(
            active,
            format!("Toggle {}", a.name),
            move |st: &mut AppState| st.set_routine_enabled(&toggle_id, !active),
            k,
        )
    });
    let status = status_badge(
        crate::state::routines::status_label(a.status),
        status_tone(a.status),
    );
    let open_id = id.clone();

    let base = row()
        .key(format!("routine-row-{id}"))
        .role("button")
        .label(format!("Edit {}", a.name))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(12.0)
        .radius(r::MD)
        .hover_group()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_edit_routine(&open_id);
        });

    if mobile {
        return base.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(kind_badge(a))
                        .child(name)
                        .children(host.map(|h| components::host_badge(&h)))
                        .child(spacer())
                        .children(switch),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(status)
                        .children(last_badge(a)),
                )
                .child(subline)
                .children(caps)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(next_run_label(a))
                                .font(ty::caption())
                                .color(c.text_muted)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(spacer())
                        .children(run_now),
                ),
        );
    }

    base.center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(kind_badge(a))
                        .child(name)
                        .children(host.map(|h| components::host_badge(&h)))
                        .child(status)
                        .children(last_badge(a)),
                )
                .child(subline)
                .children(caps),
        )
        .children(run_now)
        .children(switch)
}

// ---------------------------------------------------------------------------
// Reports
// ---------------------------------------------------------------------------

fn filter_chip(label: &str, key: String, active: bool, id: Option<String>) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("radio")
        .label(label.to_owned())
        .focusable(true)
        .h(24.0)
        .px(10.0)
        .radius(r::FULL)
        .center_y()
        .fill(if active {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState| st.open_routine_log(id.as_deref()))
        .child(
            text(label.to_owned())
                .font(ty::compact())
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        )
}

fn log_page(s: &AppState, mobile: bool) -> El {
    let c = ds::c();
    let selected_automation = s.routines.selected_routine.as_deref();
    let filters = (s.routines.routines.len() > 1).then(|| {
        row()
            .key("routine-log-filters")
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(4.0)
            .px(if mobile { 8.0 } else { 16.0 })
            .pt(12.0)
            .child(filter_chip(
                "All",
                "routine-filter-all".into(),
                selected_automation.is_none(),
                None,
            ))
            .children(s.routines.routines.iter().map(|a| {
                filter_chip(
                    &a.name,
                    format!("routine-filter-{}", a.id),
                    selected_automation == Some(a.id.as_str()),
                    Some(a.id.clone()),
                )
            }))
    });

    let runs = s.routines.visible_runs();
    let show_name = selected_automation.is_none();
    let body = if runs.is_empty() {
        components::empty_state(
            "routine-runs-empty",
            "No reports yet",
            Some("Each run's output appears here.".into()),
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
                        let selected = s.routines.selected_run.as_deref() == Some(&run.id);
                        let mut item = col()
                            .w_full()
                            .min_w(0.0)
                            .gap(8.0)
                            .child(run_row(s, run, selected, show_name));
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
                                    selected.is_some_and(|sel| sel.id == run.id),
                                    show_name,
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
                            Some("Its output and report open here.".into()),
                            false,
                        ),
                    }),
            )
    };

    col()
        .key("routine-log")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .children(
            s.routines
                .error
                .as_deref()
                .map(|e| col().w_full().px(16.0).pt(10.0).child(error_banner(e))),
        )
        .children(filters)
        .child(body)
}

fn automation_name(s: &AppState, id: &str) -> String {
    s.routines
        .routine(id)
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "Automation run".into())
}

fn run_row(s: &AppState, run: &AutomationRunRecord, selected: bool, show_name: bool) -> El {
    let c = ds::c();
    let now = s.routines.now();
    let id = run.id.clone();
    let when = format_when(run_time(run));
    let duration = run_duration(run, now).unwrap_or_else(|| "—".into());
    let summary = run_text(run)
        .map(|t| t.lines().next().unwrap_or_default().to_owned())
        .unwrap_or_else(|| {
            if run.live {
                "Running now.".into()
            } else {
                "No output.".into()
            }
        });
    let has_text = run_text(run).is_some();

    col()
        .key(format!("run-row-{id}"))
        .role("button")
        .label(format!(
            "{} run, {when}",
            outcome_label(run.outcome, Some(run))
        ))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(9.0)
        .gap(4.0)
        .radius(r::MD)
        .fill(if selected {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState| st.select_routine_run(&id))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(run_badge(run))
                .children(show_name.then(|| {
                    text(automation_name(s, &run.automation_id))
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
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(when)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                )
                .children(run.state_changed.then(|| chip("state updated"))),
        )
        .child(
            text(summary)
                .font(if run.output.is_some() {
                    ty::mono_xs()
                } else {
                    ty::caption()
                })
                .color(if has_text { c.text_soft } else { c.text_faint })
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
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

fn run_viewer(s: &AppState, run: &AutomationRunRecord, mobile: bool) -> El {
    let c = ds::c();
    let now = s.routines.now();
    let fmt = |iso: Option<&str>| {
        iso.and_then(parse_iso)
            .map(format_when)
            .unwrap_or_else(|| "—".into())
    };
    let when = fmt(Some(&run.scheduled_for));
    let output = run_text(run).map(str::to_owned).unwrap_or_else(|| {
        if run.live {
            "The target has not reported yet.".into()
        } else {
            "This run has no output.".into()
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
    let meta_el = row()
        .w_full()
        .flex_wrap()
        .gap(if mobile { 14.0 } else { 28.0 })
        .children(meta.into_iter().map(|(l, v)| meta_cell(l, v)));
    // A script's output and an agent's report can both exist; show the report too.
    let report = run
        .output
        .as_ref()
        .and(run.report.clone())
        .map(|rep| output_block(format!("run-report-{}", run.id), rep));

    col()
        .key(format!("run-viewer-{}", run.id))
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
                    text(format!(
                        "{} · {when}",
                        automation_name(s, &run.automation_id)
                    ))
                    .font(ty::context_header())
                    .color(c.primary)
                    .min_w(0.0)
                    .truncate(),
                )
                .child(run_badge(run))
        }))
        .child(meta_el)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(
                    text(if run.output.is_some() {
                        "Output"
                    } else {
                        "Report"
                    })
                    .font(ty::compact_125())
                    .color(c.text_muted)
                    .single_line(),
                )
                .child(output_block(format!("run-output-{}", run.id), output)),
        )
        .children(report)
        .children(run.live.then(|| {
            text("Still running, so you can reply in its conversation.")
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
const TRIGGERS: [TriggerKind; 4] = [
    TriggerKind::Weekly,
    TriggerKind::Every,
    TriggerKind::Cron,
    TriggerKind::Once,
];
const TARGETS: [TargetKind; 3] = [TargetKind::Bot, TargetKind::Session, TargetKind::Spawn];
const DELIVERIES: [RoutineDelivery; 3] = [
    RoutineDelivery::Notification,
    RoutineDelivery::Assistant,
    RoutineDelivery::None,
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

/// Two controls side by side on desktop, stacked on phones.
fn pair(mobile: bool, a: El, b: El) -> El {
    if mobile {
        col().w_full().min_w(0.0).gap(12.0).child(a).child(b)
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .items_start()
            .child(col().grow(1.0).min_w(0.0).child(a))
            .child(col().grow(1.0).min_w(0.0).child(b))
    }
}

/// `rounded-lg border border-white/[0.06] bg-white/[0.015] p-3`.
fn panel(key: &str, children: Vec<El>) -> El {
    let c = ds::c();
    col()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(12.0)
        .radius(r::LG)
        .border(1.0, c.border_subtle)
        .children(children)
}

fn hint(body: &str) -> El {
    let c = ds::c();
    text(body.to_owned())
        .font(ty::caption())
        .color(c.text_muted)
        .min_w(0.0)
        .wrap()
}

/// A single choice: Kit's segmented control on desktop, compact wrapping segments on
/// phones so long labels never truncate.
fn choice<L: AsRef<str>>(
    labels: &[L],
    selected: Option<usize>,
    aria: &str,
    on_pick: impl Fn(&mut AppState, usize) + Clone + 'static,
    k: &Kit,
    mobile: bool,
) -> El {
    if !mobile {
        return forms::segmented(
            labels,
            None,
            selected,
            aria.to_owned(),
            move |st: &mut AppState, i, _| on_pick(st, i),
            k,
        );
    }
    let c = ds::c();
    row()
        .role("radiogroup")
        .label(aria.to_owned())
        .flex_wrap()
        .padding(2.0)
        .gap(2.0)
        .radius(r::TAB)
        .fill(c.muted.alpha(0.40))
        .children(labels.iter().enumerate().map(|(i, l)| {
            let pick = on_pick.clone();
            components::seg_button(l.as_ref(), selected == Some(i), move |st: &mut AppState| {
                pick(st, i)
            })
        }))
}

fn trigger_editor(s: &AppState, k: &Kit, mobile: bool) -> El {
    let d = &s.routines.draft;
    let labels = ["Weekly", "Interval", "Cron", "Once"];
    let kind = choice(
        &labels,
        TRIGGERS.iter().position(|t| *t == d.trigger),
        "Trigger",
        |st: &mut AppState, i| {
            if let Some(t) = TRIGGERS.get(i) {
                st.set_draft_trigger(*t);
            }
        },
        k,
        mobile,
    )
    .key("routine-trigger");

    let time_input = || {
        TextInput::new(&d.time)
            .placeholder("16:30")
            .label("Time")
            .width(Some(88.0))
            .height(32.0)
            .on_edit(|st: &mut AppState| &mut st.routines.draft.time)
            .build(k)
            .key("routine-time")
    };
    let detail = match d.trigger {
        TriggerKind::Weekly => {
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
                    .child(field("Time", time_input()))
            } else {
                row()
                    .w_full()
                    .gap(16.0)
                    .items_end()
                    .child(field_inline("Days", days))
                    .child(field_inline("Time", time_input()))
            }
        }
        TriggerKind::Once => {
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
                .child(field_inline("Time", time_input()))
        }
        TriggerKind::Every => field(
            "Interval (e.g. 5m, 1h, 30s)",
            TextInput::new(&d.every)
                .placeholder("5m")
                .label("Interval")
                .width(None)
                .height(32.0)
                .spellcheck(false)
                .on_edit(|st: &mut AppState| &mut st.routines.draft.every)
                .build(k)
                .key("routine-every"),
        ),
        TriggerKind::Cron => field(
            "5-field cron (e.g. */15 * * * *)",
            TextInput::new(&d.cron)
                .placeholder("*/15 * * * *")
                .label("Cron expression")
                .width(None)
                .height(32.0)
                .spellcheck(false)
                .on_edit(|st: &mut AppState| &mut st.routines.draft.cron)
                .build(k)
                .key("routine-cron"),
        ),
    };

    let timezone = TextInput::new(&d.timezone)
        .placeholder("UTC")
        .label("Timezone")
        .width(None)
        .height(32.0)
        .spellcheck(false)
        .on_edit(|st: &mut AppState| &mut st.routines.draft.timezone)
        .build(k)
        .key("routine-timezone");
    let expires = TextInput::new(&d.expires)
        .placeholder("Never")
        .label("Expires at")
        .width(None)
        .height(32.0)
        .spellcheck(false)
        .on_edit(|st: &mut AppState| &mut st.routines.draft.expires)
        .build(k)
        .key("routine-expires");

    let advanced = d.advanced;
    let tz_label = Some(d.timezone.text.trim())
        .filter(|t| !t.is_empty())
        .unwrap_or("UTC");
    let expiry = d.expires.text.trim();
    let summary = if expiry.is_empty() {
        format!("{tz_label} · never expires")
    } else {
        format!("{tz_label} · expires {expiry}")
    };
    let c = ds::c();
    let disclosure = row()
        .key("routine-advanced")
        .role("button")
        .label(if advanced {
            "Hide timezone and expiry"
        } else {
            "Timezone and expiry"
        })
        .focusable(true)
        .min_w(0.0)
        .h(22.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(r::SM)
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(|st: &mut AppState| st.routines.draft.advanced = !st.routines.draft.advanced)
        .child(icon(&icons::CLOCK, 12.0).color(c.text_faint))
        .child(
            text(summary)
                .font(ty::caption())
                .color(c.text_muted)
                .min_w(0.0)
                .truncate(),
        );
    let mut rows = vec![kind, detail, disclosure];
    if advanced {
        rows.push(pair(
            mobile,
            field("Timezone", timezone),
            field("Expires (optional ISO timestamp)", expires),
        ));
    }
    panel("routine-trigger-panel", rows)
}

fn target_editor(s: &AppState, k: &Kit, mobile: bool) -> El {
    let d = &s.routines.draft;
    let kind = choice(
        &["Wake bot", "Wake session", "New agent"],
        TARGETS.iter().position(|t| *t == d.target),
        "When triggered, wake",
        |st: &mut AppState, i| {
            if let Some(t) = TARGETS.get(i) {
                st.routines.draft.target = *t;
            }
        },
        k,
        mobile,
    )
    .key("routine-target");

    let mut rows = vec![kind];
    match d.target {
        TargetKind::Bot => {
            let mut bots = s.routine_bots();
            if bots.is_empty() {
                bots.push(("assistant".into(), "Assistant".into()));
            }
            if !bots.iter().any(|(id, _)| *id == d.bot_id) {
                bots.push((d.bot_id.clone(), d.bot_id.clone()));
            }
            let labels: Vec<&str> = bots.iter().map(|(_, n)| n.as_str()).collect();
            let idx = bots.iter().position(|(id, _)| *id == d.bot_id);
            let ids: Vec<String> = bots.iter().map(|(id, _)| id.clone()).collect();
            rows.push(field(
                "Bot to wake",
                choice(
                    &labels,
                    idx,
                    "Target bot",
                    move |st: &mut AppState, i| {
                        if let Some(id) = ids.get(i) {
                            st.routines.draft.bot_id = id.clone();
                        }
                    },
                    k,
                    mobile,
                )
                .key("routine-bot"),
            ));
        }
        TargetKind::Session => {
            rows.push(field(
                "Process ID",
                TextInput::new(&d.process_id)
                    .placeholder("process_…")
                    .label("Target process ID")
                    .width(None)
                    .height(32.0)
                    .spellcheck(false)
                    .on_edit(|st: &mut AppState| &mut st.routines.draft.process_id)
                    .build(k)
                    .key("routine-process"),
            ));
            let running: Vec<String> = s
                .sessions
                .iter()
                .filter(|x| x.status == "running" && x.host.as_deref() == s.routines.host.selected())
                .take(4)
                .map(|x| format!("{} ({})", x.process_id, x.title))
                .collect();
            if !running.is_empty() {
                rows.push(hint(&format!("Running: {}", running.join(", "))));
            }
        }
        TargetKind::Spawn => {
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
                forms::segmented_icons(&items, harness_idx, "Harness", pick_harness, k)
            } else {
                forms::segmented(
                    &harness_labels,
                    Some(&harness_icons),
                    harness_idx,
                    "Harness",
                    pick_harness,
                    k,
                )
            }
            .key("routine-harness");

            let mut presets = vec![("Default".to_owned(), None)];
            presets.extend(
                s.routine_models(harness_id(d.harness))
                    .iter()
                    .map(|model| (model.label.clone(), Some(model.id.clone()))),
            );
            if let Some(m) = &d.model {
                if !presets.iter().any(|(_, pm)| pm.as_ref() == Some(m)) {
                    presets.push((m.clone(), Some(m.clone())));
                }
            }
            let preset_labels: Vec<&str> = presets.iter().map(|(l, _)| l.as_str()).collect();
            let preset_idx = presets.iter().position(|(_, m)| *m == d.model);
            let models: Vec<Option<String>> = presets.iter().map(|(_, m)| m.clone()).collect();
            let preset = choice(
                &preset_labels,
                preset_idx,
                "Model",
                move |st: &mut AppState, i| {
                    if let Some(m) = models.get(i) {
                        st.routines.draft.model = m.clone();
                    }
                },
                k,
                mobile,
            )
            .key("routine-model");
            let delivery = choice(
                &["Notification", "Assistant", "Silent"],
                DELIVERIES.iter().position(|x| *x == d.delivery),
                "Report delivery",
                |st: &mut AppState, i| {
                    if let Some(x) = DELIVERIES.get(i) {
                        st.routines.draft.delivery = *x;
                    }
                },
                k,
                mobile,
            )
            .key("routine-delivery");
            rows.push(field(
                &if mobile {
                    format!("Harness · {}", harness_label(d.harness.as_str()))
                } else {
                    "Harness".to_owned()
                },
                harness,
            ));
            rows.push(field("Model", preset));
            rows.push(field("Report delivery", delivery));
        }
    }
    panel("routine-target-panel", rows)
}

fn action_editor(s: &AppState, k: &Kit, mobile: bool) -> Vec<El> {
    let c = ds::c();
    let d = &s.routines.draft;
    let existing = d.editing.as_deref().and_then(|id| s.routines.routine(id));
    match (d.action, existing) {
        (ActionKind::Code, Some(a)) => {
            let code = match &a.action {
                AutomationAction::Code { code, .. } => code.clone(),
                AutomationAction::Prompt { .. } => String::new(),
            };
            let label = row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(forms::field_label("Psychoscript (immutable)"))
                .child(spacer())
                .children(a.script_hash.as_deref().map(|h| {
                    text(format!("sha256:{}", &h[..h.len().min(12)]))
                        .font(ty::mono_xs())
                        .color(c.text_faint)
                        .single_line()
                }));
            let caps = if a.approved_capabilities.is_empty() {
                hint("None (pure sandbox)")
            } else {
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(6.0)
                    .children(a.approved_capabilities.iter().map(|cap| chip(cap)))
            };
            let state = a
                .state
                .as_ref()
                .and_then(|v| serde_json::to_string_pretty(v).ok())
                .unwrap_or_else(|| "Empty (null)".into());
            vec![
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .child(label)
                    .child(output_block("routine-code-view".into(), code))
                    .child(hint(
                        "Automation scripts are immutable after creation so capability approvals \
                         stay pinned. Delete and recreate to change code.",
                    )),
                pair(
                    mobile,
                    panel(
                        "routine-caps",
                        vec![forms::field_label("Approved capabilities"), caps],
                    ),
                    panel(
                        "routine-state",
                        vec![
                            forms::field_label("Persisted state"),
                            text(state)
                                .font(ty::mono_xs())
                                .color(c.text_soft)
                                .min_w(0.0)
                                .wrap_anywhere(),
                        ],
                    ),
                ),
            ]
        }
        (ActionKind::Code, None) => vec![field(
            "Psychoscript",
            col()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(
                    TextArea::new(&d.code)
                        .placeholder(
                            "// Return null to stay quiet, or a string / { prompt } to wake the target.\n\
                             state.checks = (state.checks ?? 0) + 1;\nreturn null;",
                        )
                        .label("Psychoscript code")
                        .width(None)
                        .spellcheck(false)
                        .auto_grow(5, 14)
                        .on_edit(|st: &mut AppState| &mut st.routines.draft.code)
                        .build(k)
                        .key("routine-code"),
                )
                .child(hint(
                    "Return null for a zero-token quiet run, or a string / { prompt, state } \
                     object to wake the target. Calls to shell, fetch or Ask-policy tools \
                     request approval at creation.",
                )),
        )],
        (ActionKind::Prompt, _) => vec![field(
            "Prompt",
            TextArea::new(&d.prompt)
                .placeholder(
                    "What should the target do when triggered? Supports {{date}}, {{weekday}}, \
                     {{since}}, {{last_run_at}}.",
                )
                .label("Prompt")
                .width(None)
                .auto_grow(3, 10)
                .on_edit(|st: &mut AppState| &mut st.routines.draft.prompt)
                .build(k)
                .key("routine-prompt"),
        )],
    }
}

fn recent_runs(s: &AppState, a: &AutomationRecord) -> El {
    let c = ds::c();
    let runs = s.routines.runs.get(&a.id).map(Vec::as_slice).unwrap_or(&[]);
    let mut list = col().w_full().min_w(0.0).gap(4.0);
    if runs.is_empty() {
        list = list.child(hint("No runs recorded yet."));
    }
    for run in runs.iter().take(5) {
        let (aid, rid) = (a.id.clone(), run.id.clone());
        let mut meta = format_when(run_time(run));
        if let Some(d) = run_duration(run, s.routines.now()) {
            meta.push_str(" · ");
            meta.push_str(&d);
        }
        list = list.child(
            row()
                .key(format!("routine-dialog-run-{}", run.id))
                .role("button")
                .label(format!("Open run {meta}"))
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(10.0)
                .items_start()
                .radius(r::MD)
                .fill(Color::TRANSPARENT)
                .border(1.0, c.border_subtle)
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press(move |st: &mut AppState| {
                    st.close_routine_dialog();
                    st.open_routine_run(&aid, &rid);
                })
                .child(run_badge(run))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(meta)
                                .font(ty::caption())
                                .color(c.text_soft)
                                .single_line(),
                        )
                        .children(run_text(run).map(|t| {
                            text(t.lines().next().unwrap_or_default().to_owned())
                                .font(ty::mono_xs())
                                .color(c.text_muted)
                                .min_w(0.0)
                                .truncate()
                        })),
                ),
        );
    }
    col()
        .key("routine-dialog-runs")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(4.0)
        .child(forms::field_label(format!(
            "Recent runs ({} total)",
            a.run_count
        )))
        .child(list)
}

/// Mounts the Create / Edit Automation dialog and the delete confirmation into `layer`.
pub fn mount_dialogs(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    mount_confirm_delete(s, k, mobile, layer);
    if !s.routines.dialog_open {
        return;
    }
    let c = ds::c();
    let d = &s.routines.draft;
    let existing = d.editing.as_deref().and_then(|id| s.routines.routine(id));

    let name_input = TextInput::new(&d.name)
        .placeholder("e.g. Watch CI failures")
        .label("Name")
        .width(None)
        .height(32.0)
        .autofocus()
        .on_edit(|st: &mut AppState| &mut st.routines.draft.name)
        .on_submit(|st: &mut AppState, _| st.save_routine())
        .build(k)
        .key("routine-name");

    let mut project_options =
        vec![ComboboxOption::new("", "All projects").detail("Workspace automation")];
    // Only projects on the automation's host; an edited automation keeps its own scope,
    // such as a project linked to this one.
    let mut projects = s.routine_projects();
    if let Some(current) = d
        .project_id
        .as_deref()
        .filter(|pid| projects.iter().all(|p| p.id != *pid))
        .and_then(|pid| s.projects.iter().find(|p| p.id == pid))
    {
        projects.push(current);
    }
    project_options.extend(projects.into_iter().map(|p| {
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
    let choose_project = |st: &mut AppState, val: &str, _: &mut rune::Tx| {
        st.routines.draft.project_id = (!val.is_empty()).then(|| val.to_owned());
    };
    let project_picker = if mobile {
        components::searchable_select_mobile(
            "routine-project-picker",
            &s.routines.project_combo,
            &project_options,
            |st: &mut AppState| &mut st.routines.project_combo,
            Some(current_project),
            "Project scope",
            "Search projects…",
            300.0,
            Placement::BottomStart,
            None,
            None,
            choose_project,
            k,
            &mut picker_layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::searchable_select(
            "routine-project-picker",
            &s.routines.project_combo,
            &project_options,
            |st: &mut AppState| &mut st.routines.project_combo,
            Some(current_project),
            "Project scope",
            "Search projects…",
            420.0,
            Placement::BottomStart,
            None,
            None,
            choose_project,
            k,
            &mut picker_layer,
        )
    };
    let project_row = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(project_picker)
        .children(target_host.map(|h| components::host_badge(&h)));

    let done = existing.is_some_and(|a| a.status == AutomationStatus::Done);
    let active = d.active;
    let state_row = row()
        .key("routine-active")
        .min_w(0.0)
        .h(32.0)
        .gap(8.0)
        .center_y()
        .children((!done).then(|| {
            forms::row_switch(
                active,
                "Automation active",
                move |st: &mut AppState| match st.routines.draft.editing.clone() {
                    Some(id) => st.set_routine_enabled(&id, !active),
                    None => st.routines.draft.active = !active,
                },
                k,
            )
        }))
        .child(
            text(if done {
                "Completed"
            } else if active {
                "Active"
            } else {
                "Paused"
            })
            .font(ty::caption())
            .color(c.text_muted)
            .single_line(),
        );

    let mut body = col()
        .key("routine-form")
        .w_full()
        .min_w(0.0)
        .gap(14.0)
        .children(d.error.clone().map(|err| error_banner(&err)))
        .children(existing.filter(|a| a.consecutive_failures > 0).map(|a| {
            let mut msg = format!(
                "{} consecutive {}",
                a.consecutive_failures,
                if a.consecutive_failures == 1 {
                    "failure"
                } else {
                    "failures"
                }
            );
            if let Some(out) = &a.last_output {
                msg.push_str(" — ");
                msg.push_str(out);
            }
            error_banner(&msg)
        }));
    let type_picker = existing.is_none().then(|| {
        field_inline(
            "Type",
            forms::segmented(
                &["Script", "Prompt"],
                None,
                Some(match d.action {
                    ActionKind::Code => 0,
                    ActionKind::Prompt => 1,
                }),
                "Automation type",
                |st: &mut AppState, i, _| {
                    st.routines.draft.action = if i == 0 {
                        ActionKind::Code
                    } else {
                        ActionKind::Prompt
                    };
                },
                k,
            )
            .key("routine-type"),
        )
    });
    // Desktop: Name beside the create-only Type, scope beside the State switch.
    // Phones: Name beside State, then Type, then scope.
    let head = if mobile {
        col()
            .w_full()
            .min_w(0.0)
            .gap(14.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(12.0)
                    .items_end()
                    .child(col().grow(1.0).min_w(0.0).child(field("Name", name_input)))
                    .child(field_inline("State", state_row)),
            )
            .children(type_picker)
            .child(field("Project scope", project_row))
    } else {
        col()
            .w_full()
            .min_w(0.0)
            .gap(14.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(12.0)
                    .items_end()
                    .child(col().grow(1.0).min_w(0.0).child(field("Name", name_input)))
                    .children(type_picker),
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(12.0)
                    .items_end()
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(field("Project scope", project_row)),
                    )
                    .child(field_inline("State", state_row)),
            )
    };
    body = body
        .child(head)
        .child(trigger_editor(s, k, mobile))
        .child(target_editor(s, k, mobile))
        .children(action_editor(s, k, mobile))
        .children(existing.map(|a| recent_runs(s, a)));

    let footer = match existing {
        Some(a) => {
            let (del_id, run_id) = (a.id.clone(), a.id.clone());
            row()
                .gap(8.0)
                .center_y()
                .child(forms::xs_ghost_danger_button(
                    "Delete",
                    move |st: &mut AppState| st.ask_delete_routine(&del_id),
                ))
                .children(s.can_run_routine_now(a).then(|| {
                    let running = s.routines.running_now.is_some();
                    forms::compact_secondary_icon_button(
                        if running { "Running…" } else { "Run now" },
                        &icons::PLAY,
                        running,
                        move |st: &mut AppState| st.run_routine_now(&run_id),
                        k,
                    )
                    .key("routine-dialog-run")
                }))
                .child(
                    forms::primary_button(
                        if d.pending { "Saving…" } else { "Save" },
                        d.pending,
                        |st: &mut AppState| st.save_routine(),
                        k,
                    )
                    .key("routine-save"),
                )
        }
        None => row()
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
                        "Creating…"
                    } else {
                        "Create automation"
                    },
                    d.pending,
                    |st: &mut AppState| st.save_routine(),
                    k,
                )
                .key("routine-save"),
            ),
    };

    let desc = match (s.conn == ConnState::Demo, existing) {
        (true, _) => "Demo mode saves the automation locally, no network.".to_owned(),
        (false, Some(a)) => format!(
            "{} · {} · {}",
            next_run_label(a),
            trigger_code(&a.trigger),
            if a.timezone.is_empty() {
                "UTC"
            } else {
                &a.timezone
            }
        ),
        (false, None) => {
            "Create a Psychoscript or prompt automation. Runs keep the agent's own permission \
             prompts."
                .to_owned()
        }
    };
    // The host the dialog saves to stays in view while editing (`hostLabel`).
    let title = if existing.is_some() {
        "Edit automation"
    } else {
        "New automation"
    };
    let title = match &d.pin.host {
        Some(host) => format!("{title} on {host}"),
        None => title.to_owned(),
    };
    components::modal_dialog(
        "routine-dialog",
        title,
        Some(desc),
        true,
        if mobile { 366.0 } else { 640.0 },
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
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "this automation".into());
    components::confirm_dialog(
        "routine-delete-confirm",
        "Delete automation?",
        match s.routines.host.selected() {
            Some(host) => format!("Delete {name} and its run history on {host}? Running agents keep running."),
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
        rt.elements()
            .into_iter()
            .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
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
            state.routines.log.clear();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Routines);
            let mut rt = Runtime::new(state, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            assert!(has_key(&rt, "routines-empty"), "empty card at {vw}");
            assert!(shows(&rt, "No automations yet"));
            assert!(shows(&rt, super::EMPTY_BODY));
            assert!(shows(&rt, "Create automation"));
            assert!(shows(&rt, super::SUBTITLE), "toolbar subtitle at {vw}");
            assert!(has_key(&rt, "routines-reports"));
            assert!(has_key(&rt, "routines-new"));

            rt.update(|s, _| s.open_new_routine());
            settle(&mut rt);
            assert!(has_key(&rt, "routine-form"));
            assert!(
                has_key(&rt, "routine-type"),
                "create offers Script or Prompt"
            );
        }
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    /// The Host select shows only once a connected host shares its agents, in the header
    /// on a desktop and the toolbar on a phone, and a dialog names the host it saves to.
    #[test]
    fn host_select_appears_with_a_sharing_host_and_dialogs_name_it() {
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
            assert!(!has_key(&rt, "routines-host-trigger"), "a host hiding its agents offers nothing at {vw}");
            rt.update(|s, _| s.settings.hosts = peers(true));
            settle(&mut rt);
            let picker = find(&rt, "routines-host-trigger").unwrap_or_else(|| panic!("host select at {vw}"));
            assert!(picker.target[0] + picker.target[2] <= vw + 0.5, "{:?}", picker.target);
            if vw > 600.0 {
                let header = find(&rt, "standalone-header").expect("shell header");
                assert!(picker.target[1] >= header.target[1] - 0.5
                    && picker.target[1] + picker.target[3] <= header.target[1] + header.target[3] + 0.5);
            }
            rt.update(|s, _| {
                s.select_routines_host(Some("work".into()));
                s.open_new_routine();
            });
            settle(&mut rt);
            assert!(shows(&rt, "New automation on work"), "the dialog names its host at {vw}");
            rt.update(|s, _| {
                s.close_routine_dialog();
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
            let [x, y, w, h] = find(rt, key)
                .unwrap_or_else(|| panic!("{key} not mounted"))
                .target;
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
                assert!(sheet.target[0] >= -0.5 && sheet.target[0] + sheet.target[2] <= vw + 0.5
                    && sheet.target[1] + sheet.target[3] <= vh + 0.5);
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
                assert!(sheet.target[0] >= -0.5 && sheet.target[0] + sheet.target[2] <= vw + 0.5
                    && sheet.target[1] + sheet.target[3] <= vh + 0.5);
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
            let project_id = option_key
                .trim_start_matches("routine-project-picker-option-")
                .to_owned();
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
    fn desktop_header_carries_actions_and_rows_stay_clean() {
        let mut state = AppState::demo();
        state.open_tab(Tab::Routines);
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        // Title, subtitle, Reports and `+ New` live in the 44px shell header.
        let header = find(&rt, "standalone-header").expect("shell header");
        assert!((header.target[3] - 44.0).abs() < 0.5);
        let bottom = header.target[1] + header.target[3];
        for key in ["routines-reports", "routines-new", "standalone-subtitle"] {
            let el = find(&rt, key).unwrap_or_else(|| panic!("{key} missing"));
            assert!(el.target[1] >= header.target[1] - 0.5 && el.target[1] + el.target[3] <= bottom + 0.5,
                "{key} sits in the header: {:?}", el.target);
        }
        let new = find(&rt, "routines-new").unwrap();
        assert!((new.target[3] - 28.0).abs() < 0.5, "New is h-7: {:?}", new.target);
        assert_eq!(super::header_title(&rt.state), "Automations");
        assert!(!has_key(&rt, "routines-toolbar"), "no duplicate desktop toolbar");

        // Rows: no Edit / Delete / Reports icons; Run now waits for hover.
        for id in ["routine_roundup", "routine_audit"] {
            for action in ["edit", "delete", "log"] {
                assert!(!has_key(&rt, &format!("routine-{action}-{id}")), "{action} icon on {id}");
            }
        }
        let run = find(&rt, "routine-run-routine_roundup").expect("local run now");
        assert!(run.opacity < 0.01, "run now hidden at rest: {}", run.opacity);
        assert!(shows(&rt, "SCHEDULED"));
        assert!(shows(&rt, "ONE-TIME"));

        rt.update(|s, _| s.toggle_routine_reports());
        settle(&mut rt);
        assert_eq!(super::header_title(&rt.state), "Reports");
        assert_eq!(
            find(&rt, "standalone-subtitle").and_then(|e| e.text).as_deref(),
            Some(super::REPORTS_SUBTITLE)
        );
    }

    #[test]
    fn rows_show_script_and_prompt_kinds_and_reports_toggle() {
        let mut state = AppState::demo();
        state.open_tab(Tab::Routines);
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        assert!(shows(&rt, "Script"));
        assert!(shows(&rt, "Prompt"));
        assert!(
            has_key(&rt, "routines-attention"),
            "failing checks need attention"
        );
        assert!(has_key(&rt, "routines-scheduled"));
        assert!(has_key(&rt, "routines-once"));

        rt.update(|s, _| s.toggle_routine_reports());
        settle(&mut rt);
        assert!(has_key(&rt, "routine-log"));
        assert!(has_key(&rt, "routine-filter-all"));
        let first = rt
            .state
            .routines
            .selected_run
            .clone()
            .expect("newest run selected");
        assert!(has_key(&rt, &format!("run-output-{first}")));

        rt.update(|s, _| s.toggle_routine_reports());
        settle(&mut rt);
        assert!(has_key(&rt, "routines-list"));

        // Editing a script shows its pinned code instead of an editor.
        rt.update(|s, _| s.open_edit_routine("routine_audit"));
        settle(&mut rt);
        assert!(has_key(&rt, "routine-code-view"));
        assert!(!has_key(&rt, "routine-code"));
        assert!(!has_key(&rt, "routine-type"), "type is fixed once created");
    }
}
