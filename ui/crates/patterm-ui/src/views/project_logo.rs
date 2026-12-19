//! A project's logo, and the bar under it that shows what its agents are doing.

use patterm_protocol::projects::ProjectKind;
use rune::color::srgb_decode;
use rune::{Color, El, SurfaceFit, el, icon, row, text};

use crate::ds::{self, icons};
use crate::state::{AppState, ProjectEntry};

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
    if let Some(img) =
        project.logo.as_deref().and_then(|url| s.decode_data_url(url, size.max(32.0)))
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
