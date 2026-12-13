//! 15-colour OKLCH face palette for `StatusLabelPill` & `StatusLabelSettings`,
//! ported 1:1 from `resources/js/lib/faces.ts` & `resources/js/lib/statusLabels.ts`
//! (matching Penpot Page 02 & Page 05's 15-swatch picker), and [`face_svg`], the
//! `ProfileFace.vue` little character as standalone SVG.

use patterm_protocol::harnesses::{
    FaceColor, FaceEyes, FaceFinish, FaceHat, FaceMarking, FaceMouth, FaceShape, ProfileLook,
};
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

// ---------------------------------------------------------------------------
// Profile faces (`faceMarkup` in `faces.ts`), as standalone SVG for `ImageCache::svg`.
//
// resvg reads no CSS Color 4, so every `oklch(...)` in `facePalette` resolves here to
// `#rrggbb` (with `*-opacity` for alpha) through the same OKLCH maths as the palette above.

/// `facePalette(color)`, resolved to sRGB hex. `glow` keeps its alpha apart.
struct FacePalette {
    top: String,
    bot: String,
    flat: String,
    dark: String,
    eye: String,
    acc: String,
    acc2: String,
    glow: (String, f32),
}

/// `oklch(l c h / a)` as `#rrggbb` plus its alpha.
fn oklch_hex(l: f32, ch: f32, h: f32, a: f32) -> (String, f32) {
    let hex = oklcha(l, ch, h, 1.0).hex();
    (hex[..7].to_owned(), a)
}

fn solid(l: f32, ch: f32, h: f32) -> String {
    oklch_hex(l, ch, h, 1.0).0
}

/// `HUE_ANGLES` for face colours; white and graphite are the neutrals.
fn face_hue(color: FaceColor) -> Option<f32> {
    let label = match color {
        FaceColor::White | FaceColor::Graphite => return None,
        FaceColor::Red => StatusLabelColor::Red,
        FaceColor::Orange => StatusLabelColor::Orange,
        FaceColor::Amber => StatusLabelColor::Amber,
        FaceColor::Yellow => StatusLabelColor::Yellow,
        FaceColor::Lime => StatusLabelColor::Lime,
        FaceColor::Green => StatusLabelColor::Green,
        FaceColor::Teal => StatusLabelColor::Teal,
        FaceColor::Cyan => StatusLabelColor::Cyan,
        FaceColor::Sky => StatusLabelColor::Sky,
        FaceColor::Blue => StatusLabelColor::Blue,
        FaceColor::Indigo => StatusLabelColor::Indigo,
        FaceColor::Violet => StatusLabelColor::Violet,
        FaceColor::Purple => StatusLabelColor::Purple,
        FaceColor::Pink => StatusLabelColor::Pink,
    };
    Some(hue_angle(label))
}

fn face_palette(color: FaceColor) -> FacePalette {
    match (color, face_hue(color)) {
        (FaceColor::White, _) => FacePalette {
            top: solid(0.98, 0.0, 0.0),
            bot: solid(0.76, 0.0, 0.0),
            flat: solid(0.9, 0.0, 0.0),
            dark: solid(0.62, 0.0, 0.0),
            eye: solid(0.2, 0.0, 0.0),
            acc: solid(0.95, 0.0, 0.0),
            acc2: solid(0.72, 0.0, 0.0),
            glow: oklch_hex(0.95, 0.0, 0.0, 0.45),
        },
        (_, None) => FacePalette {
            top: solid(0.6, 0.0, 0.0),
            bot: solid(0.37, 0.0, 0.0),
            flat: solid(0.48, 0.0, 0.0),
            dark: solid(0.3, 0.0, 0.0),
            eye: solid(0.97, 0.0, 0.0),
            acc: solid(0.42, 0.0, 0.0),
            acc2: solid(0.68, 0.0, 0.0),
            glow: oklch_hex(0.6, 0.0, 0.0, 0.5),
        },
        (_, Some(h)) => FacePalette {
            top: solid(0.91, 0.1, h),
            bot: solid(0.7, 0.17, h),
            flat: solid(0.8, 0.15, h),
            dark: solid(0.6, 0.17, h),
            eye: solid(0.24, 0.05, h),
            acc: solid(0.76, 0.17, h),
            acc2: solid(0.93, 0.07, h),
            glow: oklch_hex(0.75, 0.18, h, 0.6),
        },
    }
}

/// A number as JS template literals print it, without float noise.
fn n(x: f64) -> String {
    let r = (x * 1000.0).round() / 1000.0;
    let r = if r == 0.0 { 0.0 } else { r };
    format!("{r}")
}

/// `SHAPES`: head top, eye line, eye spacing and mouth offset.
struct Shape {
    top: f64,
    eye: f64,
    dx: f64,
    mouth: Option<f64>,
}

fn shape(s: FaceShape) -> Shape {
    let (top, eye, dx, mouth) = match s {
        FaceShape::Circle => (2.0, 11.5, 3.6, None),
        FaceShape::Squircle => (2.5, 11.6, 3.6, None),
        FaceShape::Egg => (2.2, 12.3, 3.5, None),
        FaceShape::Pill => (5.0, 11.4, 4.4, Some(3.6)),
        FaceShape::Tall => (2.0, 10.4, 3.3, None),
        FaceShape::Ghost => (3.0, 10.8, 3.4, None),
        FaceShape::Blob => (2.5, 11.6, 3.6, None),
        FaceShape::Hex => (2.0, 11.6, 3.5, None),
        FaceShape::Drop => (2.5, 13.8, 3.2, Some(3.5)),
    };
    Shape {
        top,
        eye,
        dx,
        mouth,
    }
}

fn shape_d(s: FaceShape, f: &str) -> String {
    match s {
        FaceShape::Circle => format!(r#"<circle cx="12" cy="12" r="10" fill="{f}"/>"#),
        FaceShape::Squircle => {
            format!(r#"<rect x="2.5" y="2.5" width="19" height="19" rx="6.5" fill="{f}"/>"#)
        }
        FaceShape::Egg => format!(
            r#"<path d="M12 2.2c5 0 9 4.6 9 10.3 0 5.1-4 9.3-9 9.3s-9-4.2-9-9.3C3 6.8 7 2.2 12 2.2z" fill="{f}"/>"#
        ),
        FaceShape::Pill => {
            format!(r#"<rect x="1.5" y="5" width="21" height="14" rx="7" fill="{f}"/>"#)
        }
        FaceShape::Tall => {
            format!(r#"<rect x="4.5" y="2" width="15" height="20" rx="7.5" fill="{f}"/>"#)
        }
        FaceShape::Ghost => format!(
            r#"<path d="M4 11a8 8 0 0 1 16 0v10l-2.67-2-2.67 2L12 19l-2.67 2-2.66-2L4 21z" fill="{f}" stroke="{f}" stroke-width="1.2" stroke-linejoin="round"/>"#
        ),
        FaceShape::Blob => format!(
            r#"<path d="M12 2.5c4.2 0 6.4 2.2 7.6 4.6 1.3 2.6 2.2 5.6.9 8.6-1.4 3.3-4.6 5.8-8.6 5.8s-7.6-1.8-9-4.9c-1.3-2.9-.8-6.4 1-9 1.8-2.7 4.3-5.1 8.1-5.1z" fill="{f}"/>"#
        ),
        FaceShape::Hex => format!(
            r#"<path d="M12 3.2 19.8 7.6v8.8L12 20.8 4.2 16.4V7.6z" fill="{f}" stroke="{f}" stroke-width="2.6" stroke-linejoin="round"/>"#
        ),
        FaceShape::Drop => format!(
            r#"<path d="M12 2.5c3 3.6 8 8.2 8 12.2a8 8 0 0 1-16 0c0-4 5-8.6 8-12.2z" fill="{f}"/>"#
        ),
    }
}

/// Shoulder points with the outline's outward tilt, for ears, horns and bunny ears.
struct Pair {
    y: f64,
    left: f64,
    right: f64,
    tilt_left: f64,
    tilt_right: f64,
}

const fn pair_at(y: f64, left: f64, right: f64, tilt_left: f64, tilt_right: f64) -> Pair {
    Pair {
        y,
        left,
        right,
        tilt_left,
        tilt_right,
    }
}

/// `ANCHORS`: where hats sit on each shape, measured from the outlines in `faces.ts`.
struct Anchors {
    top: f64,
    brim: f64,
    brim_left: f64,
    brim_right: f64,
    brim_half: f64,
    seat_crown: f64,
    seat_party: f64,
    eye_left: f64,
    eye_right: f64,
    ears: Pair,
    bunny: Pair,
    fit: &'static [(FaceHat, [f64; 3])],
}

#[rustfmt::skip]
fn anchors(s: FaceShape) -> Anchors {
    use FaceHat::*;
    match s {
        FaceShape::Circle => Anchors {
            top: 2.0, brim: 6.9, brim_left: 3.399, brim_right: 20.601, brim_half: 8.601,
            seat_crown: 3.1, seat_party: 2.55, eye_left: 2.012, eye_right: 21.988,
            ears: pair_at(4.0, 6.0, 18.0, -36.6, 36.6),
            bunny: pair_at(3.35, 6.988, 17.012, -29.501, 29.501),
            fit: &[
                (Antenna, [0.936, 23.6, 22.8]), (Ears, [1.0, 23.249, 22.8]),
                (Bunny, [0.827, 23.6, 22.8]), (Horns, [0.989, 23.6, 22.8]),
                (Sprout, [0.94, 23.6, 22.8]), (Tuft, [1.0, 23.4, 22.8]),
                (Beanie, [0.965, 23.6, 22.8]), (Crown, [1.0, 23.2, 22.8]),
                (Halo, [0.982, 23.6, 22.8]), (Party, [0.888, 23.6, 22.8]),
            ],
        },
        FaceShape::Squircle => Anchors {
            top: 2.5, brim: 7.0, brim_left: 2.815, brim_right: 21.185, brim_half: 9.185,
            seat_crown: 2.75, seat_party: 2.55, eye_left: 2.5, eye_right: 21.5,
            ears: pair_at(3.1, 6.287, 17.713, -19.048, 19.048),
            bunny: pair_at(2.75, 7.214, 16.786, -18.257, 18.257),
            fit: &[
                (Antenna, [0.973, 23.6, 22.3]), (Ears, [1.0, 23.291, 22.3]),
                (Bunny, [0.825, 23.6, 22.3]), (Horns, [0.976, 23.6, 22.3]),
                (Sprout, [0.977, 23.6, 22.3]), (Tuft, [1.0, 22.4, 22.3]),
                (Beanie, [1.0, 23.5, 22.3]), (Crown, [1.0, 23.05, 22.3]),
                (Halo, [1.0, 23.05, 22.3]), (Party, [0.904, 23.6, 22.3]),
            ],
        },
        FaceShape::Egg => Anchors {
            top: 2.2, brim: 7.7, brim_left: 4.027, brim_right: 19.973, brim_half: 7.973,
            seat_crown: 3.6, seat_party: 2.9, eye_left: 3.002, eye_right: 20.998,
            ears: pair_at(4.25, 6.594, 17.406, -40.356, 40.356),
            bunny: pair_at(3.6, 7.455, 16.545, -33.142, 33.142),
            fit: &[
                (Antenna, [0.951, 23.6, 22.6]), (Ears, [1.0, 22.864, 22.6]),
                (Bunny, [0.839, 23.6, 22.6]), (Horns, [1.0, 23.442, 22.6]),
                (Sprout, [0.954, 23.6, 22.6]), (Tuft, [1.0, 23.0, 22.6]),
                (Beanie, [0.98, 23.6, 22.6]), (Halo, [0.998, 23.6, 22.6]),
                (Party, [0.906, 23.6, 22.6]),
            ],
        },
        FaceShape::Pill => Anchors {
            top: 5.0, brim: 6.8, brim_left: 3.816, brim_right: 20.184, brim_half: 8.184,
            seat_crown: 5.15, seat_party: 5.0, eye_left: 1.527, eye_right: 22.473,
            ears: pair_at(5.6, 5.68, 18.32, -18.33, 18.33),
            bunny: pair_at(5.25, 6.646, 17.354, -17.6, 17.6),
            fit: &[(Bunny, [0.988, 23.6, 19.8]), (Party, [1.0, 21.3, 19.8])],
        },
        FaceShape::Tall => Anchors {
            top: 2.0, brim: 5.8, brim_left: 5.477, brim_right: 18.523, brim_half: 6.523,
            seat_crown: 3.5, seat_party: 2.75, eye_left: 4.5, eye_right: 19.5,
            ears: pair_at(3.5, 7.5, 16.5, -36.382, 36.382),
            bunny: pair_at(3.05, 8.177, 15.823, -29.674, 29.674),
            fit: &[
                (Antenna, [0.936, 23.6, 22.8]), (Ears, [0.994, 23.6, 22.8]),
                (Bunny, [0.819, 23.6, 22.8]), (Horns, [0.969, 23.6, 22.8]),
                (Sprout, [0.94, 23.6, 22.8]), (Tuft, [1.0, 23.4, 22.8]),
                (Beanie, [0.965, 23.6, 22.8]), (Halo, [0.982, 23.6, 22.8]),
                (Party, [0.894, 23.6, 22.8]),
            ],
        },
        FaceShape::Ghost => Anchors {
            top: 2.4, brim: 6.2, brim_left: 4.848, brim_right: 19.152, brim_half: 7.152,
            seat_crown: 3.7, seat_party: 3.0, eye_left: 3.402, eye_right: 20.598,
            ears: pair_at(4.15, 6.79, 17.21, -37.484, 37.484),
            bunny: pair_at(3.55, 7.666, 16.334, -29.886, 29.886),
            fit: &[
                (Antenna, [0.988, 23.6, 21.8]), (Ears, [1.0, 22.115, 21.8]),
                (Bunny, [0.861, 23.6, 21.8]), (Horns, [1.0, 22.74, 21.8]),
                (Sprout, [0.992, 23.6, 21.8]), (Tuft, [1.0, 22.0, 21.8]),
                (Beanie, [1.0, 23.1, 21.8]), (Halo, [1.0, 22.65, 21.8]),
                (Party, [0.936, 23.6, 21.8]),
            ],
        },
        FaceShape::Blob => Anchors {
            top: 2.5, brim: 7.0, brim_left: 4.316, brim_right: 19.549, brim_half: 7.617,
            seat_crown: 3.75, seat_party: 3.1, eye_left: 2.293, eye_right: 21.072,
            ears: pair_at(4.6, 6.481, 17.783, -40.233, 43.001),
            bunny: pair_at(3.9, 7.404, 16.92, -33.142, 33.977),
            fit: &[
                (Antenna, [0.973, 23.6, 22.3]), (Bunny, [0.856, 23.6, 22.3]),
                (Horns, [1.0, 22.792, 22.3]), (Sprout, [0.977, 23.6, 22.3]),
                (Tuft, [1.0, 22.4, 22.3]), (Beanie, [1.0, 23.5, 22.3]),
                (Halo, [1.0, 23.05, 22.3]), (Party, [0.923, 23.6, 22.3]),
            ],
        },
        FaceShape::Hex => Anchors {
            top: 1.9, brim: 7.0, brim_left: 3.047, brim_right: 20.953, brim_half: 8.953,
            seat_crown: 4.25, seat_party: 3.55, eye_left: 2.9, eye_right: 21.1,
            ears: pair_at(4.8, 6.518, 17.482, -29.427, 29.427),
            bunny: pair_at(4.3, 7.404, 16.596, -29.429, 29.429),
            fit: &[
                (Antenna, [0.977, 23.6, 21.6]), (Bunny, [0.89, 23.6, 21.6]),
                (Horns, [1.0, 21.868, 21.6]), (Sprout, [0.981, 23.6, 21.6]),
                (Tuft, [1.0, 22.3, 21.6]), (Beanie, [1.0, 23.4, 21.6]),
                (Halo, [1.0, 22.95, 21.6]), (Party, [0.963, 23.6, 21.6]),
            ],
        },
        FaceShape::Drop => Anchors {
            top: 2.5, brim: 9.2, brim_left: 6.314, brim_right: 17.686, brim_half: 5.686,
            seat_crown: 7.7, seat_party: 6.15, eye_left: 4.081, eye_right: 19.919,
            ears: pair_at(8.0, 7.229, 16.771, -51.354, 51.354),
            bunny: pair_at(7.05, 8.012, 15.988, -49.798, 49.798),
            fit: &[
                (Antenna, [0.929, 23.6, 23.5]), (Bunny, [0.918, 23.6, 23.5]),
                (Sprout, [0.933, 23.6, 23.5]), (Tuft, [1.0, 23.6, 23.5]),
                (Beanie, [0.958, 23.6, 23.5]), (Halo, [0.975, 23.6, 23.5]),
                (Party, [0.99, 23.6, 23.5]),
            ],
        },
    }
}

const WHITE: &str = "#ffffff";

fn eyes_markup(kind: FaceEyes, c: &FacePalette, y: f64, dx: f64) -> String {
    let (l, r, e, w) = (12.0 - dx, 12.0 + dx, c.eye.as_str(), WHITE);
    let dot = |x: f64, rad: f64| {
        format!(
            r#"<circle cx="{}" cy="{}" r="{}" fill="{e}"/>"#,
            n(x),
            n(y),
            n(rad)
        )
    };
    let caret = |x: f64| {
        format!(
            r#"<path d="M{} {}q1.7-2.4 3.4 0" fill="none" stroke="{e}" stroke-width="1.5" stroke-linecap="round"/>"#,
            n(x - 1.7),
            n(y + 0.8)
        )
    };
    let (ny, nl, nr) = (n(y), n(l), n(r));
    let body = match kind {
        FaceEyes::Dots => dot(l, 1.6) + &dot(r, 1.6),
        FaceEyes::Wide => format!(
            r#"<ellipse cx="{nl}" cy="{ny}" rx="1.35" ry="2.1" fill="{e}"/><ellipse cx="{nr}" cy="{ny}" rx="1.35" ry="2.1" fill="{e}"/>"#
        ),
        FaceEyes::Sparkle => {
            dot(l, 2.05)
                + &dot(r, 2.05)
                + &format!(
                    r#"<circle cx="{}" cy="{}" r=".72" fill="{w}"/><circle cx="{}" cy="{}" r=".72" fill="{w}"/>"#,
                    n(l + 0.75),
                    n(y - 0.75),
                    n(r + 0.75),
                    n(y - 0.75)
                )
        }
        FaceEyes::Happy => caret(l) + &caret(r),
        FaceEyes::Line => format!(
            r#"<path d="M{} {ny}h3.2M{} {ny}h3.2" stroke="{e}" stroke-width="1.6" stroke-linecap="round"/>"#,
            n(l - 1.6),
            n(r - 1.6)
        ),
        FaceEyes::Sleepy => {
            let yy = n(y - 0.3);
            format!(
                r#"<path d="M{} {yy}a1.9 1.9 0 0 0 3.8 0zM{} {yy}a1.9 1.9 0 0 0 3.8 0z" fill="{e}"/><path d="M{} {yy}h4.2M{} {yy}h4.2" stroke="{e}" stroke-width=".9" stroke-linecap="round"/>"#,
                n(l - 1.9),
                n(r - 1.9),
                n(l - 2.1),
                n(r - 2.1)
            )
        }
        FaceEyes::Wink => dot(l, 1.6) + &caret(r),
        FaceEyes::Angry => {
            dot(l, 1.6)
                + &dot(r, 1.6)
                + &format!(
                    r#"<path d="M{} {}l3.2 1.2M{} {}l-3.2 1.2" stroke="{e}" stroke-width="1.2" stroke-linecap="round"/>"#,
                    n(l - 1.9),
                    n(y - 3.2),
                    n(r + 1.9),
                    n(y - 3.2)
                )
        }
        FaceEyes::Glasses => {
            format!(
                r#"<circle cx="{nl}" cy="{ny}" r="2.5" fill="none" stroke="{e}" stroke-width="1.1"/><circle cx="{nr}" cy="{ny}" r="2.5" fill="none" stroke="{e}" stroke-width="1.1"/><path d="M{} {ny}H{}" stroke="{e}" stroke-width="1.1"/>"#,
                n(l + 2.5),
                n(r - 2.5)
            ) + &dot(l, 0.95)
                + &dot(r, 0.95)
        }
        FaceEyes::Shades => format!(
            r#"<rect x="{}" y="{}" width="5" height="3.2" rx="1.3" fill="{e}"/><rect x="{}" y="{}" width="5" height="3.2" rx="1.3" fill="{e}"/><path d="M{} {}H{}" stroke="{e}" stroke-width="1"/><path d="M{} {}h1.2M{} {}h1.2" stroke="{w}" stroke-width=".6" stroke-linecap="round" opacity=".6"/>"#,
            n(l - 2.5),
            n(y - 1.6),
            n(r - 2.5),
            n(y - 1.6),
            n(l + 2.4),
            n(y - 0.9),
            n(r - 2.4),
            n(l - 1.5),
            n(y - 0.7),
            n(r - 1.5),
            n(y - 0.7)
        ),
        FaceEyes::Visor => format!(
            r#"<rect x="{}" y="{}" width="{}" height="3.2" rx="1.6" fill="{e}"/><circle cx="{}" cy="{}" r=".65" fill="{}"/>"#,
            n(l - 2.4),
            n(y - 1.6),
            n(2.0 * dx + 4.8),
            n(r + 0.4),
            n(y - 0.3),
            c.top
        ),
        FaceEyes::Cyclops => format!(
            r#"<circle cx="12" cy="{ny}" r="2.3" fill="{e}"/><circle cx="12.8" cy="{}" r=".7" fill="{w}"/>"#,
            n(y - 0.8)
        ),
    };
    format!("<g>{body}</g>")
}

fn mouth_markup(kind: FaceMouth, m: f64, c: &FacePalette) -> String {
    let e = c.eye.as_str();
    let stroke = format!(r#"stroke="{e}" stroke-width="1.1" fill="none" stroke-linecap="round""#);
    let smile = format!(r#"<path d="M10.3 {}q1.7 1.6 3.4 0" {stroke}/>"#, n(m - 0.4));
    match kind {
        FaceMouth::None => String::new(),
        FaceMouth::Smile => smile,
        FaceMouth::Grin => {
            format!(
                r#"<path d="M9.9 {}h4.2a2.1 2.1 0 0 1-4.2 0z" fill="{e}"/>"#,
                n(m - 0.8)
            )
        }
        FaceMouth::Open => {
            format!(
                r#"<ellipse cx="12" cy="{}" rx="1" ry="1.25" fill="{e}"/>"#,
                n(m)
            )
        }
        FaceMouth::Flat => format!(r#"<path d="M10.6 {}h2.8" {stroke}/>"#, n(m)),
        FaceMouth::Cat => {
            format!(
                r#"<path d="M9.9 {}q1.05 1.3 2.1 0q1.05 1.3 2.1 0" {stroke}/>"#,
                n(m - 0.6)
            )
        }
        FaceMouth::Tongue => {
            smile
                + &format!(
                    r#"<path d="M11.3 {}q.7 1.9 1.4 0z" fill="{}"/>"#,
                    n(m + 0.35),
                    solid(0.7, 0.17, 15.0)
                )
        }
        FaceMouth::Fangs => {
            smile
                + &format!(
                    r#"<path d="M10.9 {}l.4.9.4-.75zM12.3 {}l.4.75.4-.9z" fill="{WHITE}"/>"#,
                    n(m + 0.15),
                    n(m + 0.3)
                )
        }
    }
}

fn marking_markup(kind: FaceMarking, c: &FacePalette, top: f64, y: f64, dx: f64) -> String {
    let (d, l, r) = (c.dark.as_str(), 12.0 - dx, 12.0 + dx);
    let freckles = |x: f64, s: f64| {
        [(0.0, 2.3), (s * 1.1, 3.1), (s * -0.9, 3.3)]
            .iter()
            .map(|(ox, oy)| {
                format!(
                    r#"<circle cx="{}" cy="{}" r=".42" fill="{d}"/>"#,
                    n(x + ox),
                    n(y + oy)
                )
            })
            .collect::<String>()
    };
    match kind {
        FaceMarking::None => String::new(),
        FaceMarking::Freckles => freckles(l - 0.6, -1.0) + &freckles(r + 0.6, 1.0),
        FaceMarking::Spot => {
            format!(
                r#"<circle cx="17.2" cy="{}" r="3.9" fill="{d}" opacity=".8"/>"#,
                n(top + 3.8)
            )
        }
        FaceMarking::Stripe => format!(
            r#"<rect x="0" y="{}" width="24" height="2.3" fill="{d}" opacity=".8"/>"#,
            n(top + 2.3)
        ),
        FaceMarking::Split => {
            format!(r#"<rect x="12" y="0" width="12" height="24" fill="{d}" opacity=".55"/>"#)
        }
        FaceMarking::Belly => format!(
            r#"<ellipse cx="12" cy="20.6" rx="6.6" ry="4.6" fill="{}" opacity=".9"/>"#,
            c.acc2
        ),
    }
}

/// Ears, horns and bunny ears hang off both shoulders, mirrored and tilted with the outline.
fn pair(at: &Pair, lean: f64, draw: &str) -> String {
    [(at.left, at.tilt_left, 1), (at.right, at.tilt_right, -1)]
        .iter()
        .map(|(x, tilt, flip)| {
            format!(
                r#"<g transform="translate({} {}) rotate({:.1}) scale({flip} 1)">{draw}</g>"#,
                n(*x),
                n(at.y),
                tilt * lean
            )
        })
        .collect()
}

/// `[behind the head, in front of it]`.
fn hat_markup(hat: FaceHat, sh: FaceShape, a: &FacePalette, c: &FacePalette) -> (String, String) {
    let (aa, a2, e, b) = (
        a.acc.as_str(),
        a.acc2.as_str(),
        c.eye.as_str(),
        c.bot.as_str(),
    );
    let g = anchors(sh);
    let t = g.top;
    let eye = shape(sh).eye;
    let (bm, bl, br) = (g.brim, g.brim_left, g.brim_right);
    let cx = (bl + br) / 2.0;
    let dome = |lift: f64| {
        let rx = (br - bl) / 2.0 + 0.35;
        let ry = bm - t + 1.4 + lift;
        (
            ry,
            format!(
                "M{} {}A{} {} 0 0 1 {} {}Z",
                n(bl - 0.35),
                n(bm),
                n(rx),
                n(ry),
                n(br + 0.35),
                n(bm)
            ),
        )
    };
    let front = |s: String| (String::new(), s);
    match hat {
        FaceHat::None => (String::new(), String::new()),
        FaceHat::Antenna => front(format!(
            r#"<path d="M12 {}V{}" stroke="{e}" stroke-width="1.1" stroke-linecap="round"/><circle cx="12" cy="{}" r="1.6" fill="{aa}"/>"#,
            n(t + 0.6),
            n(t - 2.6),
            n(t - 3.5)
        )),
        FaceHat::Ears => (
            pair(
                &g.ears,
                0.45,
                &format!(
                    r#"<path d="M-2.3 3L-.7-4.2L3.6 2.6Z" fill="{b}" stroke="{b}" stroke-width="1.4" stroke-linejoin="round"/><path d="M-1.3 1.2L-.5-2.4L1.65 1Z" fill="{aa}"/>"#
                ),
            ),
            String::new(),
        ),
        FaceHat::Bunny => (
            pair(
                &g.bunny,
                0.3,
                &format!(
                    r#"<ellipse cx="0" cy="-4.4" rx="2" ry="5.4" fill="{b}"/><ellipse cx="0" cy="-3.8" rx=".95" ry="3.6" fill="{aa}"/>"#
                ),
            ),
            String::new(),
        ),
        FaceHat::Horns => (
            pair(
                &g.ears,
                0.45,
                &format!(
                    r#"<path d="M-1.6 1.4C-2-1.4-1.3-3.6.7-5.4.2-3.3.7-1.4 1.8 1.1Z" fill="{aa}"/>"#
                ),
            ),
            String::new(),
        ),
        FaceHat::Sprout => front(format!(
            r#"<path d="M12 {}V{}" stroke="{aa}" stroke-width="1.1" stroke-linecap="round"/><path d="M12 {}c-.5-1.9-2.3-2.7-3.9-2.3.3 1.7 2.1 2.6 3.9 2.3zM12 {}c.4-2 2.2-2.9 4-2.5-.4 1.8-2.2 2.8-4 2.5z" fill="{aa}"/>"#,
            n(t + 0.6),
            n(t - 2.4),
            n(t - 2.0),
            n(t - 2.4)
        )),
        FaceHat::Tuft => front(format!(
            r#"<path d="M10.4 {}q-.8-2.4.4-3.9M12 {}q-.2-2.8 1.4-3.9M13.6 {}q.5-2 2-2.6" stroke="{aa}" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
            n(t + 0.9),
            n(t + 0.7),
            n(t + 0.9)
        )),
        FaceHat::Cap => {
            let (ry, d) = dome(0.0);
            front(format!(
                r#"<path d="{d}" fill="{aa}"/><path d="M{} {}H{}" stroke="{aa}" stroke-width="1.8" stroke-linecap="round"/><circle cx="{}" cy="{}" r=".75" fill="{a2}"/>"#,
                n(cx),
                n(bm),
                n(br + 2.4),
                n(cx),
                n(bm - ry + 0.6)
            ))
        }
        FaceHat::Beanie => {
            let (ry, d) = dome(0.5);
            front(format!(
                r#"<path d="{d}" fill="{aa}"/><rect x="{}" y="{}" width="{}" height="2.5" rx="1.25" fill="{a2}"/><circle cx="{}" cy="{}" r="1.7" fill="{a2}"/>"#,
                n(bl - 0.8),
                n(bm - 1.7),
                n(br - bl + 1.6),
                n(cx),
                n(bm - ry - 0.7)
            ))
        }
        FaceHat::Crown => {
            let (y, x) = (g.seat_crown + 0.9, cx - 12.0);
            front(format!(
                r#"<path d="M{} {}L{} {}L{} {}L{} {}L{} {}L{} {}L{} {}z" fill="{aa}" stroke="{aa}" stroke-width=".9" stroke-linejoin="round"/><circle cx="{}" cy="{}" r=".75" fill="{a2}"/>"#,
                n(7.2 + x),
                n(y),
                n(7.4 + x),
                n(y - 4.2),
                n(9.7 + x),
                n(y - 2.2),
                n(12.0 + x),
                n(y - 5.0),
                n(14.3 + x),
                n(y - 2.2),
                n(16.6 + x),
                n(y - 4.2),
                n(16.8 + x),
                n(y),
                n(12.0 + x),
                n(y - 1.2)
            ))
        }
        FaceHat::Halo => {
            let rx = (g.brim_half * 0.62).clamp(4.0, 6.0);
            front(format!(
                r#"<ellipse cx="12" cy="{}" rx="{}" ry="1.35" fill="none" stroke="{aa}" stroke-width="1.3"/>"#,
                n(t - 2.5),
                n(rx)
            ))
        }
        FaceHat::Party => {
            let y = g.seat_party + 0.9;
            front(format!(
                r#"<path d="M{} {}L{} {}H{}z" fill="{aa}" stroke="{aa}" stroke-width=".9" stroke-linejoin="round"/><path d="M{} {}h3.4" stroke="{a2}" stroke-width="1"/><circle cx="{}" cy="{}" r="1.2" fill="{a2}"/>"#,
                n(cx),
                n(y - 6.6),
                n(cx + 3.3),
                n(y),
                n(cx - 3.3),
                n(cx - 1.7),
                n(y - 3.0),
                n(cx),
                n(y - 6.8)
            ))
        }
        FaceHat::Phones => {
            let (l, r) = (g.eye_left, g.eye_right);
            let cy = (t - 1.1 - 0.25 * (eye - 1.0)) / 0.75;
            front(format!(
                r#"<path d="M{} {}C{} {} {} {} {} {}" fill="none" stroke="{aa}" stroke-width="1.5"/><rect x="{}" y="{}" width="3.4" height="5.6" rx="1.6" fill="{aa}"/><rect x="{}" y="{}" width="3.4" height="5.6" rx="1.6" fill="{aa}"/>"#,
                n(l),
                n(eye - 1.0),
                n(l),
                n(cy),
                n(r),
                n(cy),
                n(r),
                n(eye - 1.0),
                n(l - 1.9),
                n(eye - 1.8),
                n(r - 1.5),
                n(eye - 1.8)
            ))
        }
    }
}

/// `ProfileFace.vue` as a standalone SVG document in a 24-unit box, for `ImageCache::svg`.
/// `size` is the size it draws at: below 20 pt mouths, cheeks and most markings drop out,
/// as `faceMarkup` does, so colour, shape and hat carry the difference.
pub fn face_svg(look: &ProfileLook, size: f32) -> String {
    let c = face_palette(look.color);
    let a = face_palette(look.accent);
    let sh = shape(look.shape);
    let tiny = size < 20.0;
    let (t, y, dx) = (sh.top, sh.eye, sh.dx);
    let paint = if look.finish == FaceFinish::Flat {
        c.flat.clone()
    } else {
        "url(#f-g)".to_owned()
    };
    let (back, front) = hat_markup(look.hat, look.shape, &a, &c);
    let fit = anchors(look.shape)
        .fit
        .iter()
        .find(|(hat, _)| *hat == look.hat)
        .map(|(_, [scale, seat, base])| {
            format!(
                r#" transform="translate(12 {}) scale({}) translate(-12 {})""#,
                n(*seat),
                n(*scale),
                n(-base)
            )
        })
        .unwrap_or_default();
    let mark = if tiny && look.marking != FaceMarking::Split {
        String::new()
    } else {
        marking_markup(look.marking, &c, t, y, dx)
    };
    let gloss = if look.finish == FaceFinish::Glossy {
        let gy = n(t + 4.4);
        format!(
            r#"<ellipse cx="8.2" cy="{gy}" rx="3.1" ry="1.5" fill="{WHITE}" opacity=".55" transform="rotate(-32 8.2 {gy})"/>"#
        )
    } else {
        String::new()
    };
    let clip = if mark.is_empty() && gloss.is_empty() {
        String::new()
    } else {
        format!(r#"<g clip-path="url(#f-c)">{mark}{gloss}</g>"#)
    };
    let cheeks = if look.cheeks && !tiny {
        let (rosy, alpha) = oklch_hex(0.72, 0.17, 12.0, 0.5);
        let cy = n(y + 2.5);
        format!(
            r#"<ellipse cx="{}" cy="{cy}" rx="1.5" ry=".9" fill="{rosy}" fill-opacity="{alpha}"/><ellipse cx="{}" cy="{cy}" rx="1.5" ry=".9" fill="{rosy}" fill-opacity="{alpha}"/>"#,
            n(12.0 - dx - 1.1),
            n(12.0 + dx + 1.1)
        )
    } else {
        String::new()
    };
    let mouth = if tiny {
        String::new()
    } else {
        mouth_markup(look.mouth, y + sh.mouth.unwrap_or(4.2), &c)
    };
    // The glow finish's CSS `drop-shadow` becomes an SVG filter kept inside the box.
    let (filter_def, filter_ref) = if look.finish == FaceFinish::Glow {
        let (glow, alpha) = &c.glow;
        (
            format!(
                r#"<filter id="f-f" x="-20%" y="-20%" width="140%" height="140%"><feDropShadow dx="0" dy="0" stdDeviation="1" flood-color="{glow}" flood-opacity="{alpha}"/></filter>"#
            ),
            r#" filter="url(#f-f)""#,
        )
    } else {
        (String::new(), "")
    };
    let eyes = eyes_markup(look.eyes, &c, y, dx);
    format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24">"#,
            r#"<defs><radialGradient id="f-g" cx="36%" cy="28%" r="80%"><stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{bot}"/></radialGradient>"#,
            r#"<clipPath id="f-c">{clip_shape}</clipPath>{filter_def}</defs>"#,
            r#"<g{filter_ref}><g{fit}>{back}{head}{clip}{cheeks}{eyes}{mouth}{front}</g></g></svg>"#
        ),
        top = c.top,
        bot = c.bot,
        clip_shape = shape_d(look.shape, "#000000"),
        filter_def = filter_def,
        filter_ref = filter_ref,
        fit = fit,
        back = back,
        head = shape_d(look.shape, &paint),
        clip = clip,
        cheeks = cheeks,
        eyes = eyes,
        mouth = mouth,
        front = front,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chroma(col: Color) -> f32 {
        let max = col.r.max(col.g).max(col.b);
        let min = col.r.min(col.g).min(col.b);
        max - min
    }

    fn every_part() -> Vec<ProfileLook> {
        use FaceColor as C;
        let base = patterm_protocol::bots::default_assistant_look();
        let mut looks = vec![base.clone()];
        let colors = [
            C::Red,
            C::Orange,
            C::Amber,
            C::Yellow,
            C::Lime,
            C::Green,
            C::Teal,
            C::Cyan,
            C::Sky,
            C::Blue,
            C::Indigo,
            C::Violet,
            C::Purple,
            C::Pink,
            C::White,
            C::Graphite,
        ];
        looks.extend(colors.iter().map(|&color| ProfileLook {
            color,
            accent: color,
            ..base.clone()
        }));
        for shape in [
            FaceShape::Circle,
            FaceShape::Squircle,
            FaceShape::Egg,
            FaceShape::Pill,
            FaceShape::Tall,
            FaceShape::Ghost,
            FaceShape::Blob,
            FaceShape::Hex,
            FaceShape::Drop,
        ] {
            for hat in [
                FaceHat::None,
                FaceHat::Antenna,
                FaceHat::Ears,
                FaceHat::Bunny,
                FaceHat::Horns,
                FaceHat::Sprout,
                FaceHat::Tuft,
                FaceHat::Cap,
                FaceHat::Beanie,
                FaceHat::Crown,
                FaceHat::Halo,
                FaceHat::Party,
                FaceHat::Phones,
            ] {
                looks.push(ProfileLook {
                    shape,
                    hat,
                    ..base.clone()
                });
            }
        }
        for finish in [
            FaceFinish::Soft,
            FaceFinish::Flat,
            FaceFinish::Glossy,
            FaceFinish::Glow,
        ] {
            looks.push(ProfileLook {
                finish,
                ..base.clone()
            });
        }
        for marking in [
            FaceMarking::None,
            FaceMarking::Freckles,
            FaceMarking::Spot,
            FaceMarking::Stripe,
            FaceMarking::Split,
            FaceMarking::Belly,
        ] {
            looks.push(ProfileLook {
                marking,
                ..base.clone()
            });
        }
        for eyes in [
            FaceEyes::Dots,
            FaceEyes::Wide,
            FaceEyes::Sparkle,
            FaceEyes::Happy,
            FaceEyes::Line,
            FaceEyes::Sleepy,
            FaceEyes::Wink,
            FaceEyes::Angry,
            FaceEyes::Glasses,
            FaceEyes::Shades,
            FaceEyes::Visor,
            FaceEyes::Cyclops,
        ] {
            looks.push(ProfileLook {
                eyes,
                ..base.clone()
            });
        }
        for mouth in [
            FaceMouth::None,
            FaceMouth::Smile,
            FaceMouth::Grin,
            FaceMouth::Open,
            FaceMouth::Flat,
            FaceMouth::Cat,
            FaceMouth::Tongue,
            FaceMouth::Fangs,
        ] {
            looks.push(ProfileLook {
                mouth,
                cheeks: true,
                ..base.clone()
            });
        }
        looks
    }

    #[test]
    fn every_face_rasterises_to_visible_pixels() {
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        for look in every_part() {
            for size in [16.0, 24.0] {
                let svg = face_svg(&look, size);
                assert!(!svg.contains("oklch"), "resvg reads no oklch: {look:?}");
                assert!(!svg.contains("NaN"), "{look:?}");
                let img = cache.svg(svg.into_bytes(), 32.0, 2.0);
                assert_eq!(img.wait(), Ok([64, 64]), "{look:?} at {size}");
                assert!(img.decoded_bytes() > 0);
            }
        }
    }

    #[test]
    fn small_faces_drop_mouth_and_cheeks_like_vue() {
        let look = ProfileLook {
            cheeks: true,
            ..patterm_protocol::bots::default_assistant_look()
        };
        assert!(face_svg(&look, 24.0).contains("fill-opacity"));
        assert!(!face_svg(&look, 16.0).contains("fill-opacity"));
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
