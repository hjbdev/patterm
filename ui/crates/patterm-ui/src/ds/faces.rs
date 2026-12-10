//! 15-colour OKLCH face palette for `StatusLabelPill` & `StatusLabelSettings`,
//! ported 1:1 from `resources/js/lib/faces.ts` & `resources/js/lib/statusLabels.ts`
//! (matching Penpot Page 02 & Page 05's 15-swatch picker).

use patterm_protocol::status_labels::StatusLabelColor;
use rune::Color;

use super::tokens::{c, c_hex};

/// All 15 status label colours in picker order (`STATUS_LABEL_COLORS` in `statusLabels.ts`):
/// red, orange, amber, yellow, lime, green, teal, cyan, sky, blue, indigo, violet, purple,
/// pink, graphite.
pub const STATUS_COLORS: [StatusLabelColor; 15] = StatusLabelColor::ALL;

/// Resolved colours for a single `StatusLabelPill`.
#[derive(Clone, Copy, Debug)]
pub struct StatusLabelPalette {
    /// 6px inner dot / 8px sidebar-row dot colour (`statusLabelDot`).
    pub dot: Color,
    /// Pill label text colour (`acc2`, or `muted-foreground` for graphite).
    pub text: Color,
    /// Soft pill wash fill (`faceWash.background` — ~16% alpha).
    pub bg: Color,
    /// Subtle pill border (`faceWash.border` — ~26% alpha).
    pub border: Color,
}

/// Exact OKLCH-resolved `facePalette` + `faceWash` values matching Vue's `faces.ts`.
pub fn status_label_palette(color: StatusLabelColor) -> StatusLabelPalette {
    let p = c();
    if matches!(color, StatusLabelColor::Graphite) {
        let wash = c_hex("#8e8e98");
        return StatusLabelPalette {
            dot: c_hex("#8e8e98"),
            text: p.text_muted,
            bg: wash.alpha(0.16),
            border: wash.alpha(0.26),
        };
    }

    let (dot_hex, text_hex, wash_hex) = match color {
        StatusLabelColor::Red => ("#ff8079", "#ffd7d0", "#ff8079"),
        StatusLabelColor::Orange => ("#f7944d", "#ffdfc2", "#f7944d"),
        StatusLabelColor::Amber => ("#eba000", "#ffe3b4", "#eba000"),
        StatusLabelColor::Yellow => ("#d8b82e", "#f9edc0", "#d8b82e"),
        StatusLabelColor::Lime => ("#89c944", "#dff4c4", "#89c944"),
        StatusLabelColor::Green => ("#4fce74", "#c8f6d0", "#4fce74"),
        StatusLabelColor::Teal => ("#3bc9ab", "#c6f4ea", "#3bc9ab"),
        StatusLabelColor::Cyan => ("#3ec2d9", "#c8f1f9", "#3ec2d9"),
        StatusLabelColor::Sky => ("#5eb3f4", "#d0e9fd", "#5eb3f4"),
        StatusLabelColor::Blue => ("#759df9", "#d8e4fe", "#759df9"),
        StatusLabelColor::Indigo => ("#948ef9", "#e0dffe", "#948ef9"),
        StatusLabelColor::Violet => ("#b485f7", "#eadcfe", "#b485f7"),
        StatusLabelColor::Purple => ("#cf7ef0", "#f2d9fc", "#cf7ef0"),
        StatusLabelColor::Pink => ("#f079b8", "#fcd8eb", "#f079b8"),
        StatusLabelColor::Graphite => unreachable!(),
    };

    let wash = c_hex(wash_hex);
    StatusLabelPalette {
        dot: c_hex(dot_hex),
        text: c_hex(text_hex),
        bg: wash.alpha(0.16),
        border: wash.alpha(0.26),
    }
}
