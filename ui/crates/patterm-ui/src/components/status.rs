//! Status/attention primitives: status label pills, unread badges,
//! host badges, avatars, and the sidebar's "Next waiting" pill.

use patterm_protocol::status_labels::StatusLabelColor;
use rune::color::hex;
use rune::{Color, El, TextStyle, el, icon, row, text};

use crate::state::{AppState, StatusLabelEntry};
use crate::theme::{self, icons};

use super::chips::status_dot;

fn label_color(color: StatusLabelColor) -> Color {
    let value = match color {
        StatusLabelColor::Red => "#f87171",
        StatusLabelColor::Orange => "#fb923c",
        StatusLabelColor::Amber => "#fbbf24",
        StatusLabelColor::Yellow => "#facc15",
        StatusLabelColor::Lime => "#a3e635",
        StatusLabelColor::Green => "#4ade80",
        StatusLabelColor::Teal => "#2dd4bf",
        StatusLabelColor::Cyan => "#22d3ee",
        StatusLabelColor::Sky => "#38bdf8",
        StatusLabelColor::Blue => "#60a5fa",
        StatusLabelColor::Indigo => "#818cf8",
        StatusLabelColor::Violet => "#a78bfa",
        StatusLabelColor::Purple => "#c084fc",
        StatusLabelColor::Pink => "#f472b6",
        StatusLabelColor::Graphite => "#a1a1aa",
    };
    hex(value).expect("valid label colour")
}

/// A status label as a washed pill with a dot, matching `StatusLabelPill.vue`.
pub fn status_label_pill(label: &StatusLabelEntry, compact: bool) -> El {
    let color = label_color(label.color);
    let mut pill = row()
        .h(if compact { 17.0 } else { 19.0 })
        .px(if compact { 6.0 } else { 7.0 })
        .gap(4.0)
        .radius(9.0)
        .continuous_corners()
        .center_y()
        .max_w(if compact { 26.0 } else { 132.0 })
        .help(label.name.clone())
        .fill(color.alpha(0.14))
        .border(1.0, color.alpha(0.35))
        .child(el().w(5.0).h(5.0).radius(2.5).fill(color));
    if !compact {
        pill = pill.child(
            text(label.name.clone())
                .font(TextStyle::new(11.0, 540.0).lh(13.0))
                .color(color)
                .min_w(0.0)
                .truncate(),
        );
    }
    pill
}

/// A small count badge for unread notifications; amber when high urgency.
pub fn unread_badge(count: u32, high: bool) -> El {
    let c = theme::c();
    let fill = if high { c.warning } else { c.primary };
    row()
        .h(16.0)
        .min_w(16.0)
        .px(4.0)
        .radius(8.0)
        .center()
        .fill(fill)
        .child(
            text(if count > 99 {
                "99+".to_owned()
            } else {
                count.to_string()
            })
            .font(TextStyle::new(9.5, 640.0).lh(11.0))
            .color(c.primary_fg)
            .single_line(),
        )
}

/// A plain unread dot for rows with no room for a count.
pub fn unread_dot(high: bool) -> El {
    let c = theme::c();
    el().w(7.0)
        .h(7.0)
        .radius(3.5)
        .fill(if high { c.warning } else { c.primary })
        .help("Unread")
}

/// A paired host's name in muted text, matching `HostBadge.vue`.
pub fn host_badge(host: &str) -> El {
    let c = theme::c();
    text(host.to_owned())
        .font(TextStyle::new(11.5, 400.0).lh(14.0))
        .color(c.text_faint)
        .single_line()
        .help(format!("On {host}"))
}

/// The muted clock beside a snoozed agent.
pub fn snooze_indicator() -> El {
    let c = theme::c();
    icon(&icons::CLOCK, 12.0)
        .color(c.text_faint)
        .help("Snoozed until its next message")
}

/// A short amber "waiting" chip beside an agent that needs the user.
pub fn waiting_chip() -> El {
    let c = theme::c();
    row()
        .h(16.0)
        .px(6.0)
        .gap(4.0)
        .radius(8.0)
        .center_y()
        .fill(c.warning.alpha(0.14))
        .child(el().w(5.0).h(5.0).radius(2.5).fill(c.warning))
        .child(
            text("waiting")
                .font(TextStyle::new(10.0, 560.0).lh(12.0))
                .color(c.warning)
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

/// A rounded initial tile standing in for a project logo or bot face.
pub fn avatar_tile(name: &str, size: f32) -> El {
    let c = theme::c();
    row()
        .w(size)
        .h(size)
        .radius(size * 0.3)
        .continuous_corners()
        .center()
        .fill(c.chip_bg)
        .border(1.0, c.border_subtle)
        .help(name.to_owned())
        .child(
            text(initials(name))
                .font(TextStyle::new(size * 0.4, 640.0).lh(size * 0.5))
                .color(c.text_soft)
                .single_line(),
        )
}

/// The sidebar/top "Next waiting" pill. Jumps straight to the first agent
/// waiting on a permission, question, or close request.
pub fn next_waiting_pill(s: &AppState) -> Option<El> {
    let c = theme::c();
    let waiting = s.next_waiting_session()?;
    let title = waiting.title.clone();
    Some(
        row()
            .key("next-waiting-pill")
            .role("button")
            .label(format!("Next waiting: {title}"))
            .w_full()
            .h(38.0)
            .px(10.0)
            .gap(8.0)
            .radius(11.0)
            .continuous_corners()
            .center_y()
            .fill(Color::WHITE.alpha(0.08))
            .hover_fill(Color::WHITE.alpha(0.12))
            .press_fill(c.row_active)
            .press_scale(0.98)
            .on_press_tx(|st: &mut AppState, tx| {
                tx.instant();
                st.jump_to_next_waiting();
            })
            .child(status_dot(&waiting.activity))
            .child(
                text("Next waiting")
                    .font(TextStyle::new(12.5, 440.0).lh(16.0))
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(
                text(title)
                    .font(TextStyle::new(13.0, 520.0).lh(16.0))
                    .color(c.primary)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(c.text_muted)),
    )
}
