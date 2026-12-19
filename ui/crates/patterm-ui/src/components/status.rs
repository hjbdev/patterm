//! Status/attention primitives: OKLCH `StatusLabelPill`, `UnreadBadge`, `UnreadDot`,
//! unboxed `HostBadge`, snooze indicator and avatars.

use patterm_protocol::notifications::NotificationUrgency;
use patterm_protocol::status_labels::StatusLabelColor;
use rune::{El, el, icon, row, text};

use crate::ds::{self, icons, r, status_label_palette, ty};

/// A status label matching `StatusLabelPill.vue` (Penpot Page 02 & 04):
/// - `compact = true` (`dot` mode for sidebar rows): bare 8px circle (`h-2 w-2`) in `facePalette.acc`
/// - `compact = false` (full pill for headers/cards): `h-5` (20px), `px-2` (8px), `gap-1.5` (6px),
///   `rounded-full`, OKLCH `faceWash` fill (16%) & border (26%), 6px inner dot, 12px medium text.
pub fn status_label_pill(name: &str, color: StatusLabelColor, compact: bool) -> El {
    let pal = status_label_palette(color);
    if compact {
        return el().w(8.0).h(8.0).radius(4.0).fill(pal.dot).help(name.to_owned());
    }
    row()
        .h(20.0)
        .px(8.0)
        .gap(6.0)
        .radius(r::FULL)
        .center_y()
        .max_w(176.0)
        .help(name.to_owned())
        .fill(pal.bg)
        .border(1.0, pal.border)
        .child(el().w(6.0).h(6.0).radius(3.0).fill(pal.dot))
        .child(text(name.to_owned()).font(ty::compact()).color(pal.text).min_w(0.0).truncate())
}

/// Small unread count badge; `amber-400` (`#FBBF24`) with `#151515` ink when high urgency.
pub fn unread_badge(count: u32, high: bool) -> El {
    let c = ds::c();
    let fill = if high { c.amber_badge } else { c.primary };
    row().h(14.0).min_w(14.0).px(3.5).radius(r::FULL).center().fill(fill).child(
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
                [
                    (0.0, tone.alpha(strength)),
                    (reach, tone.alpha(0.0)),
                    (1.0, tone.alpha(0.0)),
                ],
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
        .child(text("waiting").font(ty::compact()).color(c.amber_badge).single_line())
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
