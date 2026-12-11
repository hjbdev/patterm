//! 15-colour OKLCH face palette for `StatusLabelPill` & `StatusLabelSettings`,
//! ported 1:1 from `resources/js/lib/faces.ts` & `resources/js/lib/statusLabels.ts`
//! (matching Penpot Page 02 & Page 05's 15-swatch picker).

use patterm_protocol::status_labels::StatusLabelColor;
use rune::{Color, oklcha};

use super::tokens::c;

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
    /// Muted pill wash fill (`faceWash.background` — `oklch(.6 .08 H / .16)`).
    pub bg: Color,
    /// Muted pill border (`faceWash.border` — `oklch(.7 .09 H / .26)`).
    pub border: Color,
}

/// `facePalette` + `faceWash` from Vue's `faces.ts`, authored in OKLCH as Vue does.
pub fn status_label_palette(color: StatusLabelColor) -> StatusLabelPalette {
    let p = c();
    if matches!(color, StatusLabelColor::Graphite) {
        return StatusLabelPalette {
            // `facePalette('graphite').top`.
            dot: oklcha(0.6, 0.0, 0.0, 1.0),
            text: p.text_muted,
            bg: oklcha(0.5, 0.0, 0.0, 0.18),
            border: oklcha(0.6, 0.0, 0.0, 0.24),
        };
    }

    // `faceWash` deliberately uses a low-chroma tint of the hue, not the vibrant dot colour,
    // so the pill sits quietly beside other text (`faces.ts:37-42`).
    let h = hue_angle(color);
    StatusLabelPalette {
        // `statusLabelDot` is `facePalette(color).acc`; the text is `acc2`.
        dot: oklcha(0.76, 0.17, h, 1.0),
        text: oklcha(0.93, 0.07, h, 1.0),
        bg: oklcha(0.6, 0.08, h, 0.16),
        border: oklcha(0.7, 0.09, h, 0.26),
    }
}

/// `HUE_ANGLES` from `faces.ts:26`.
fn hue_angle(color: StatusLabelColor) -> f32 {
    match color {
        StatusLabelColor::Red => 25.0,
        StatusLabelColor::Orange => 50.0,
        StatusLabelColor::Amber => 78.0,
        StatusLabelColor::Yellow => 102.0,
        StatusLabelColor::Lime => 128.0,
        StatusLabelColor::Green => 150.0,
        StatusLabelColor::Teal => 180.0,
        StatusLabelColor::Cyan => 205.0,
        StatusLabelColor::Sky => 232.0,
        StatusLabelColor::Blue => 258.0,
        StatusLabelColor::Indigo => 280.0,
        StatusLabelColor::Violet => 300.0,
        StatusLabelColor::Purple => 318.0,
        StatusLabelColor::Pink => 345.0,
        StatusLabelColor::Graphite => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chroma(col: Color) -> f32 {
        let max = col.r.max(col.g).max(col.b);
        let min = col.r.min(col.g).min(col.b);
        max - min
    }

    #[test]
    fn wash_is_muted_not_dot_accent() {
        for color in STATUS_COLORS {
            let pal = status_label_palette(color);
            assert!((pal.bg.a - 0.16).abs() < 1e-3 || color == StatusLabelColor::Graphite);
            if color != StatusLabelColor::Graphite {
                assert!(
                    chroma(pal.bg) < chroma(pal.dot),
                    "{color:?} wash should be calmer than its dot"
                );
            }
        }
    }
}
