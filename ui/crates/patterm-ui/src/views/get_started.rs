//! The Get started checklist: a card docked above the sidebar's footer, or at the top of a
//! phone's lists.

use rune::{
    Color, El, IntoTextStr, LoopSpec, Span, TextStyle, Tx, col, el, icon, row, spacer, text,
};
use rune_kit::Kit;

use crate::components::forms::xs_secondary_button;
use crate::components::icon_button;
use crate::ds::{self, icons, r, ty};
use crate::motion;
use crate::state::AppState;
use crate::state::onboarding::{GetStartedPlacement, Step, sign_in_lines};

use super::message_text::open_link;

fn body() -> TextStyle {
    TextStyle::new(12.5, 400.0).lh(18.0)
}

fn note(words: impl IntoTextStr) -> El {
    text(words).font(body()).color(ds::c().text_muted).w_full().min_w(0.0).wrap()
}

/// A sentence with one part set apart: a button's name, or a command.
fn note_with(before: &str, part: &str, after: &str, command: bool) -> El {
    let c = ds::c();
    let start = before.len();
    let mut span = Span::new(start, start + part.len()).color(c.primary);
    span = if command {
        span.mono().size(11.5).bg(c.chip_bg, 2.0)
    } else {
        span.weight(500.0)
    };
    note(format!("{before}{part}{after}")).spans([span])
}

fn card() -> El {
    let c = ds::c();
    col().w_full().radius(r::XL).border(1.0, c.border_shell).fill(c.surface)
}

fn tick(done: bool) -> El {
    let c = ds::c();
    row()
        .w(18.0)
        .h(18.0)
        .radius(r::FULL)
        .center()
        .border(
            1.0,
            if done {
                c.success
            } else {
                c.primary.alpha(0.20)
            },
        )
        .fill(if done { c.success } else { Color::TRANSPARENT })
        .children(done.then(|| icon(&icons::CHECK, 12.0).color(c.primary_fg)))
}

/// The checklist, or its closing words, while there's something to show.
pub fn get_started(s: &AppState, k: &Kit, placement: GetStartedPlacement) -> Option<El> {
    let c = ds::c();
    let ui = &s.onboarding;
    if ui.finished() {
        return Some(
            card().key("get-started-done").child(
                row()
                    .role("status")
                    .label("Setup complete")
                    .padding(12.0)
                    .gap(10.0)
                    .center_y()
                    .child(tick(true))
                    .child(
                        text("Setup complete")
                            .font(ty::tool_row_medium())
                            .color(c.primary)
                            .single_line(),
                    ),
            ),
        );
    }
    let status = ui.status.as_ref().filter(|status| status.show)?;
    let done = Step::ALL.into_iter().filter(|step| step.done(status)).count();
    let total = Step::ALL.len();
    let open = !ui.collapsed;

    let header = row()
        .w_full()
        .h(40.0)
        .pl(12.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .child(
            row()
                .key("get-started-toggle")
                .role("button")
                .label(format!("Get started, {done} of {total} done"))
                .expanded(open)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .gap(8.0)
                .center_y()
                .on_press(|st: &mut AppState, tx: &mut Tx| {
                    tx.instant();
                    st.toggle_get_started();
                })
                .child(
                    text("Get started")
                        .font(TextStyle::new(13.0, 600.0).lh(18.0))
                        .color(c.primary)
                        .single_line(),
                )
                .child(spacer())
                .child(
                    text(format!("{done} of {total}"))
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                )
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
                ),
        )
        .child(icon_button(
            "get-started-hide",
            &icons::CLOSE,
            "Hide Get started",
            28.0,
            move |st: &mut AppState| st.hide_get_started(placement),
        ));
    let progress = row()
        .mx(12.0)
        .mb(if open { 0.0 } else { 10.0 })
        .h(2.0)
        .radius(r::FULL)
        .fill(c.chip_bg)
        .a11y_hidden()
        .children((done > 0).then(|| {
            el().key("get-started-progress")
                .h_full()
                .grow(done as f32)
                .radius(r::FULL)
                .fill(c.success)
        }))
        .children((done < total).then(|| el().grow((total - done) as f32)));

    let mut shown = card()
        .key("get-started")
        .role("group")
        .label("Get started")
        .child(header)
        .child(progress);
    if open {
        shown = shown.child(
            col()
                .w_full()
                .padding(6.0)
                .pt(8.0)
                .children((done <= 1).then(|| {
                    note("Patterm runs coding agents that you install separately.").px(6.0).pb(6.0)
                }))
                .children(Step::ALL.map(|step| step_row(s, k, step, placement))),
        );
    }
    Some(motion::reveal(shown, 6.0))
}

fn step_row(s: &AppState, k: &Kit, step: Step, placement: GetStartedPlacement) -> El {
    let c = ds::c();
    let ui = &s.onboarding;
    let done = ui.status.as_ref().is_some_and(|status| step.done(status));
    let open = ui.open_step == Some(step);
    let phone = placement != GetStartedPlacement::Docked;
    let slug = format!("get-started-{step:?}").to_lowercase();
    col()
        .w_full()
        .radius(r::LG)
        .fill(if open {
            c.primary.alpha(0.04)
        } else {
            Color::TRANSPARENT
        })
        .child(
            row()
                .key(slug.clone())
                .role("button")
                .label(format!("{}{}", step.label(), if done { ", done" } else { "" }))
                .expanded(open)
                .focusable(true)
                .w_full()
                .min_h(if phone { 44.0 } else { 32.0 })
                .px(6.0)
                .gap(10.0)
                .radius(r::LG)
                .center_y()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.primary.alpha(0.04))
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    tx.instant();
                    st.toggle_get_started_step(step);
                })
                .child(tick(done))
                .child(
                    text(step.label())
                        .font(TextStyle::new(if phone { 14.0 } else { 13.0 }, 400.0).lh(18.0))
                        .color(if done { c.text_muted } else { c.primary })
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .children(open.then(|| {
            col()
                .key(format!("{slug}-body"))
                .w_full()
                .pl(34.0)
                .pr(8.0)
                .pb(10.0)
                .gap(8.0)
                .children(step_body(s, k, step, done, placement))
        }))
}

fn step_body(
    s: &AppState,
    k: &Kit,
    step: Step,
    done: bool,
    placement: GetStartedPlacement,
) -> Vec<El> {
    let Some(status) = &s.onboarding.status else {
        return Vec::new();
    };
    let installed = status.harnesses.iter().any(|h| h.installed);
    let button = |key: &'static str, label, disabled, on_press: fn(&mut AppState)| {
        row().w_full().child(xs_secondary_button(label, disabled, on_press, k).key(key))
    };
    match step {
        Step::Install => {
            let mut lines = vec![col().w_full().children(status.harnesses.iter().map(harness_row))];
            if status.harnesses.iter().any(|h| !h.installed) {
                lines.push(note("Not showing up? Restart Patterm."));
            }
            lines
        }
        Step::SignIn | Step::Start if !installed => vec![note("Install an agent first.")],
        Step::SignIn => {
            let mut lines: Vec<El> = sign_in_lines(status)
                .iter()
                .map(|line| match &line.command {
                    Some(command) => note_with(&line.before, command, line.after, true),
                    None => note(line.before.clone()),
                })
                .collect();
            if !done {
                let checking = s.onboarding.checking;
                lines.push(button(
                    "get-started-check",
                    if checking { "Checking" } else { "Check again" },
                    checking,
                    AppState::check_sign_in_again,
                ));
            }
            lines
        }
        Step::Project => match s.onboarding_project() {
            Some(name) => vec![note(format!("{name} is added."))],
            None => vec![
                note("Add a folder that holds your code."),
                button("get-started-add", "Add project", false, AppState::open_new_project),
            ],
        },
        Step::Start => match placement {
            GetStartedPlacement::Projects => {
                vec![note_with(
                    "Open a project and press ",
                    "New conversation",
                    ".",
                    false,
                )]
            }
            GetStartedPlacement::Phone | GetStartedPlacement::Docked => vec![
                if placement == GetStartedPlacement::Phone {
                    note_with("Press ", "New conversation", " at the top of the list.", false)
                } else {
                    note_with("Press ", "+", " next to Threads.", false)
                },
                button("get-started-show", "Show", false, AppState::point_at_launch),
            ],
        },
    }
}

fn harness_row(harness: &patterm_protocol::onboarding::OnboardingHarness) -> El {
    let c = ds::c();
    let id = harness.harness.as_str();
    let line = row()
        .w_full()
        .h(32.0)
        .gap(8.0)
        .center_y()
        .child(icon(icons::harness_icon(id), 14.0).color(c.text_soft))
        .child(
            text(harness.name.clone())
                .font(body())
                .color(c.text_soft)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if harness.installed {
        return line
            .child(el().w(6.0).h(6.0).radius(r::FULL).fill(c.success).a11y_hidden())
            .child(
                text(harness.version.clone().unwrap_or_else(|| "Installed".into()))
                    .font(TextStyle::new(11.5, 400.0).mono().lh(16.0))
                    .color(c.text_muted)
                    .single_line(),
            );
    }
    let Some(url) = harness.install_url.clone() else {
        return line;
    };
    line.child(
        row()
            .key(format!("get-started-install-{id}"))
            .role("link")
            .label(format!("Install {} (opens its website)", harness.name))
            .focusable(true)
            .h(28.0)
            .px(8.0)
            .mr(-8.0)
            .gap(4.0)
            .radius(r::MD)
            .center_y()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.chip_bg)
            .on_press(move |st: &mut AppState, tx: &mut Tx| open_link(st, &url, tx))
            .child(text("Install").font(ty::compact()).color(c.text_muted).single_line())
            .child(icon(&icons::ARROW_UP_RIGHT, 12.0).color(c.text_muted)),
    )
}

/// Pulses a button that starts an agent after the checklist's Show.
pub fn pointed_at(s: &AppState, button: El) -> El {
    button.children(s.onboarding.pointing().then(|| {
        el().key("launch-pulse")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(r::LG)
            .border(1.5, ds::c().primary)
            .fill(ds::c().primary.alpha(0.12))
            .looping(LoopSpec::opacity(0.9, 0.0, 0.2, 1.0))
            .a11y_hidden()
    }))
}
