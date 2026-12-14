//! Status/attention primitives: OKLCH `StatusLabelPill`, `UnreadBadge`, `UnreadDot`,
//! unboxed `HostBadge`, snooze indicator, avatars, and the "Next waiting" pill.

use patterm_protocol::notifications::NotificationUrgency;
use patterm_protocol::projects::ProjectKind;
use rune::color::srgb_decode;
use rune::{Color, El, SurfaceFit, el, icon, row, text};

use crate::ds::{self, icons, r, status_label_palette, ty};
use crate::state::{AppState, ProjectEntry, StatusLabelEntry};

use super::chips::status_dot;

/// A status label matching `StatusLabelPill.vue` (Penpot Page 02 & 04):
/// - `compact = true` (`dot` mode for sidebar rows): bare 8px circle (`h-2 w-2`) in `facePalette.acc`
/// - `compact = false` (full pill for headers/cards): `h-5` (20px), `px-2` (8px), `gap-1.5` (6px),
///   `rounded-full`, OKLCH `faceWash` fill (16%) & border (26%), 6px inner dot, 12px medium text.
pub fn status_label_pill(label: &StatusLabelEntry, compact: bool) -> El {
    let pal = status_label_palette(label.color);
    if compact {
        return el()
            .w(8.0)
            .h(8.0)
            .radius(4.0)
            .fill(pal.dot)
            .help(label.name.clone());
    }
    row()
        .h(20.0)
        .px(8.0)
        .gap(6.0)
        .radius(r::FULL)
        .center_y()
        .max_w(176.0)
        .help(label.name.clone())
        .fill(pal.bg)
        .border(1.0, pal.border)
        .child(el().w(6.0).h(6.0).radius(3.0).fill(pal.dot))
        .child(
            text(label.name.clone())
                .font(ty::compact())
                .color(pal.text)
                .min_w(0.0)
                .truncate(),
        )
}

/// Small unread count badge; `amber-400` (`#FBBF24`) with `#151515` ink when high urgency.
pub fn unread_badge(count: u32, high: bool) -> El {
    let c = ds::c();
    let fill = if high { c.amber_badge } else { c.primary };
    row()
        .h(14.0)
        .min_w(14.0)
        .px(3.5)
        .radius(r::FULL)
        .center()
        .fill(fill)
        .child(
            text(if count > 99 {
                "99+".to_owned()
            } else {
                count.to_string()
            })
            .font(ty::badge_9())
            .color(c.surface)
            .single_line(),
        )
}

/// Plain unread dot (`UnreadDot.vue`: `amber-400` high, `primary` normal).
pub fn unread_dot(high: bool) -> El {
    urgency_dot(Some(if high {
        NotificationUrgency::High
    } else {
        NotificationUrgency::Normal
    }))
    .unwrap_or_else(el)
}

/// `UnreadDot.vue`: a 6px (`h-1.5 w-1.5`) dot, `amber-400` for high urgency, `primary` for a
/// normal unread and `muted-foreground/70` for a low one; nothing without an unread.
pub fn urgency_dot(urgency: Option<NotificationUrgency>) -> Option<El> {
    let c = ds::c();
    let urgency = urgency?;
    let (fill, label) = match urgency {
        NotificationUrgency::High => (c.amber_badge, "Needs your attention"),
        NotificationUrgency::Normal => (c.primary, "Unread notification"),
        NotificationUrgency::Low => (c.text_muted.alpha(0.70), "Unread notification"),
    };
    Some(
        el().w(6.0)
            .h(6.0)
            .radius(3.0)
            .fill(fill)
            .role("status")
            .label(label)
            .help(label),
    )
}

/// Which way a [`tab_wash`] runs: from the leading icon for the agent itself, or from the far
/// end for a subagent waiting below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WashSide {
    Start,
    End,
}

/// `TabWash.vue`: the amber (permission/question) or red (error) gradient wash a row needing
/// the user carries under its content: `warning/20 → transparent 70%` from the start, or
/// `warning/18 → transparent 60%` from the end. Pin it behind the row's children.
pub fn tab_wash(activity: &str, side: WashSide) -> Option<El> {
    let c = ds::c();
    let tone = match activity {
        "permission" | "question" => c.warning,
        "error" => c.danger,
        _ => return None,
    };
    let (angle, strength, reach) = match side {
        WashSide::Start => (std::f32::consts::FRAC_PI_2, 0.20, 0.70),
        WashSide::End => (-std::f32::consts::FRAC_PI_2, 0.18, 0.60),
    };
    Some(
        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(r::TAB)
            .linear_gradient(
                angle,
                [(0.0, tone.alpha(strength)), (reach, tone.alpha(0.0)), (1.0, tone.alpha(0.0))],
            )
            .a11y_hidden(),
    )
}

/// Paired host's name as bare `11.5px` muted text (`text-muted-foreground/80`), NEVER boxed.
pub fn host_badge(host: &str) -> El {
    let c = ds::c();
    text(host.to_owned())
        .font(ty::host_badge())
        .color(c.text_muted_80)
        .single_line()
        .help(format!("On {host}"))
}

/// Muted timer icon beside a snoozed agent.
pub fn snooze_indicator() -> El {
    let c = ds::c();
    icon(&icons::CLOCK, 12.0)
        .color(c.text_muted)
        .help("Snoozed until its next message")
}

/// Compact amber attention indicator for cards/lists.
pub fn waiting_chip() -> El {
    let c = ds::c();
    row()
        .h(20.0)
        .px(7.0)
        .gap(5.0)
        .radius(r::FULL)
        .center_y()
        .fill(c.amber_badge.alpha(0.15))
        .child(el().w(6.0).h(6.0).radius(3.0).fill(c.amber_badge))
        .child(
            text("waiting")
                .font(ty::compact())
                .color(c.amber_badge)
                .single_line(),
        )
}

/// Up to two initials for a project or bot tile.
pub fn initials(name: &str) -> String {
    let mut out = String::new();
    for word in name.split(|ch: char| !ch.is_alphanumeric()) {
        if let Some(ch) = word.chars().next() {
            out.extend(ch.to_uppercase());
            if out.chars().count() == 2 {
                break;
            }
        }
    }
    if out.is_empty() { "?".to_owned() } else { out }
}

/// Circular/rounded initial avatar tile (`BotAvatar` / fallback avatar).
pub fn avatar_tile(name: &str, size: f32) -> El {
    let c = ds::c();
    row()
        .w(size)
        .h(size)
        .radius(size * 0.5)
        .center()
        .fill(c.chip_bg)
        .border(1.0, c.border_strong)
        .help(name.to_owned())
        .child(
            text(initials(name))
                .font(rune::TextStyle::new((size * 0.42).max(10.0), 600.0).lh(size * 0.55))
                .color(c.primary)
                .single_line(),
        )
}

fn hsl_color(hue_deg: u32, sat: f32, light: f32) -> Color {
    let h = (hue_deg % 360) as f32 / 60.0;
    let c = (1.0 - (2.0 * light - 1.0).abs()) * sat;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let (r1, g1, b1) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = light - c * 0.5;
    Color {
        r: srgb_decode((r1 + m).clamp(0.0, 1.0)),
        g: srgb_decode((g1 + m).clamp(0.0, 1.0)),
        b: srgb_decode((b1 + m).clamp(0.0, 1.0)),
        a: 1.0,
    }
}

/// Deterministic project monogram hue matching `monogramHue` in `lib/projectLogo.ts`.
fn monogram_hue(seed: &str) -> u32 {
    let mut hash: u32 = 0;
    for ch in seed.chars() {
        hash = hash.wrapping_mul(31).wrapping_add(ch as u32);
    }
    hash % 360
}

/// Single-character project monogram matching `monogram` in `lib/projectLogo.ts`.
fn monogram(name: &str) -> String {
    name.trim()
        .chars()
        .find(|ch| ch.is_alphanumeric())
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned())
}

/// `ProjectLogo.vue`: the project's own logo (`rounded-[22%] object-contain`), else
/// `UserRound` for the Personal project or a single-letter muted HSL monogram
/// (`hsl(h 18% 24%)` / `hsl(h 28% 76%)`).
pub fn project_logo(s: &AppState, project: &ProjectEntry, size: f32) -> El {
    let c = ds::c();
    let radius = size * 0.22;
    let name = project.name.as_str();
    if let Some(img) = project
        .logo
        .as_deref()
        .and_then(|url| s.decode_data_url(url, size.max(32.0)))
    {
        return el()
            .w(size)
            .h(size)
            .radius(radius)
            .clip_rounded(radius)
            .pixels_fit(img.pixels(), SurfaceFit::Fit)
            .help(name.to_owned());
    }
    if project.kind == ProjectKind::Personal {
        return row()
            .w(size)
            .h(size)
            .radius(radius)
            .center()
            .fill(c.muted)
            .help(name.to_owned())
            .child(icon(&icons::USER_ROUND, (size * 0.7).round().max(9.0)).color(c.text_muted));
    }
    let hue = monogram_hue(&project.id);
    let bg = hsl_color(hue, 0.18, 0.24);
    let fg = hsl_color(hue, 0.28, 0.76);
    let font_sz = (size * 0.6).round().max(8.0);
    row()
        .w(size)
        .h(size)
        .radius(radius)
        .center()
        .fill(bg)
        .help(name.to_owned())
        .child(
            text(monogram(name))
                .font(rune::TextStyle::new(font_sz, 600.0).lh(font_sz))
                .color(fg)
                .single_line(),
        )
}

/// The state of a project's live agents, as `ProjectStatusLogo.vue` folds them: waiting
/// outranks working; an idle project has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectAgentState {
    Waiting,
    Working,
}

/// `ProjectStatusLogo.vue:45-54`: the project's logo with a 2px bar 5px under it, solid amber
/// while an agent waits on you, or a faint track with a comet sweeping along it while agents
/// work. `key` names the bar (`{key}-waiting` / `{key}-working`) so tests and motion can find it.
pub fn project_status_logo(
    s: &AppState,
    project: &ProjectEntry,
    size: f32,
    state: Option<ProjectAgentState>,
    key: &str,
) -> El {
    let c = ds::c();
    let wrap = el().w(size).h(size).child(project_logo(s, project, size));
    let Some(state) = state else {
        return wrap;
    };
    let bar = el()
        .pin(Some(0.0), None, Some(0.0), Some(-5.0))
        .h(2.0)
        .radius(1.0)
        .clip_rounded(1.0)
        .a11y_hidden();
    let bar = match state {
        ProjectAgentState::Waiting => bar.key(format!("{key}-waiting")).fill(c.warning),
        ProjectAgentState::Working => {
            // `rgb(212 212 216)`, the status ring's own colour, at the track's 18%.
            let ring = c.status_ring_idle.alpha(1.0);
            bar.key(format!("{key}-working")).fill(ring.alpha(0.18)).child(
                el().w_frac(0.6)
                    .h(2.0)
                    .radius(1.0)
                    .linear_gradient(
                        std::f32::consts::FRAC_PI_2,
                        [(0.0, ring.alpha(0.0)), (1.0, ring)],
                    )
                    // `translateX(-100%)` to `translateX(170%)` over 1.4s, eased in and out.
                    .looping(rune::LoopSpec::slide(1.4, [-1.0, 0.0], [1.7, 0.0])),
            )
        }
    };
    wrap.child(bar)
}

/// On phones, move from a completed answer to another waiting family.
pub fn next_waiting_pill(s: &AppState) -> Option<El> {
    let c = ds::c();
    let waiting = s.next_waiting_session()?;
    let root = s.family_root_id(&waiting.id);
    let title = s
        .sessions
        .iter()
        .find(|entry| entry.id == root)
        .unwrap_or(waiting)
        .title
        .clone();
    Some(
        row()
            .key("next-waiting-pill")
            .role("button")
            .focusable(true)
            .label(format!("Next waiting: {title}"))
            .w_full()
            .h(36.0)
            .px(10.0)
            .gap(8.0)
            .radius(r::MD)
            .center_y()
            .fill(c.warning.alpha(0.12))
            .border(1.0, c.warning.alpha(0.28))
            .hover_fill(c.warning.alpha(0.18))
            .press_scale(0.98)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.jump_to_next_waiting();
            })
            .child(status_dot(&waiting.activity))
            .child(
                text(format!("Next waiting · {title}"))
                    .font(ty::compact_125())
                    .color(c.amber_badge)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(c.amber_badge)),
    )
}
