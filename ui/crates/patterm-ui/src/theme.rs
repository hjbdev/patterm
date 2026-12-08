//! Patterm dark-zinc design tokens, markdown styling, harness icons, and shared UI primitives.

use std::sync::OnceLock;

use rune::color::hex;
use rune::{Color, TextStyle};
use rune_kit::{Kit, MarkdownStyle, Radius, Type};

pub use crate::components::{context_chip, status_dot};

#[derive(Clone, Copy, Debug)]
pub struct Colors {
    pub frame: Color,
    pub surface: Color,
    pub popover: Color,
    pub composer_bg: Color,
    pub muted: Color,
    pub muted_hover: Color,
    pub tool_block_bg: Color,
    pub primary: Color,
    pub primary_fg: Color,
    pub text_soft: Color,
    pub text_muted: Color,
    pub text_faint: Color,
    pub accent_blue: Color,
    pub border_shell: Color,
    pub border_subtle: Color,
    pub border_strong: Color,
    pub row_hover: Color,
    pub row_active: Color,
    pub chip_bg: Color,
    pub chip_hover: Color,
    pub chip_active: Color,
    pub rail_active: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub mention_bg: Color,
    pub mention_fg: Color,
    pub mention_border: Color,
}

#[track_caller]
fn c_hex(s: &str) -> Color {
    hex(s).expect("valid hex color")
}

/// Patterm's exact sRGB-decoded color tokens matching `resources/js/styles.css`.
pub fn c() -> &'static Colors {
    static COLORS: OnceLock<Colors> = OnceLock::new();
    COLORS.get_or_init(|| Colors {
        frame: c_hex("#080808"),
        surface: c_hex("#151515"),
        popover: c_hex("#1c1c1c"),
        composer_bg: c_hex("#1e1e20"),
        muted: c_hex("#27272a"),
        muted_hover: c_hex("#323236"),
        tool_block_bg: c_hex("#0e0e0e"),
        primary: c_hex("#fafafa"),
        primary_fg: c_hex("#18181b"),
        text_soft: c_hex("#fafafa").alpha(0.85),
        text_muted: c_hex("#a1a1aa"),
        text_faint: c_hex("#71717a"),
        accent_blue: c_hex("#3b82f6"),
        border_shell: Color::WHITE.alpha(0.06),
        border_subtle: Color::WHITE.alpha(0.07),
        border_strong: Color::WHITE.alpha(0.14),
        row_hover: Color::WHITE.alpha(0.05),
        row_active: Color::WHITE.alpha(0.09),
        chip_bg: Color::WHITE.alpha(0.06),
        chip_hover: Color::WHITE.alpha(0.10),
        chip_active: Color::WHITE.alpha(0.14),
        rail_active: Color::WHITE.alpha(0.12),
        success: c_hex("#22c55e"),
        warning: c_hex("#f59e0b"),
        danger: c_hex("#ef4444"),
        mention_bg: c_hex("#a855f7").alpha(0.16),
        mention_fg: c_hex("#e9d5ff"),
        mention_border: c_hex("#c084fc").alpha(0.38),
    })
}

/// Patterm's customized `rune_kit::Kit`, cached per blend mode.
pub fn patterm_kit() -> &'static Kit {
    static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];
    let srgb = rune::theme::blends_srgb();
    KITS[srgb as usize].get_or_init(|| rune::theme::with_blend(srgb, build_kit))
}

fn build_kit() -> Kit {
    let p = c();
    let mut k = rune_theme_opencode::kit(true).clone();

    k.c.page = p.frame;
    k.c.bg_base = p.surface;
    k.c.bg_deep = p.frame;
    k.c.layer_01 = p.composer_bg;
    k.c.layer_02 = p.muted;
    k.c.layer_03 = p.muted_hover;
    k.c.layer_04 = c_hex("#3f3f46");
    k.c.bg_inverse = p.primary;
    k.c.bg_contrast = p.primary;
    k.c.bg_button_neutral = p.muted;
    k.c.bg_icon_button_contrast = p.primary;
    k.c.bg_accent = p.accent_blue;

    k.c.submit_fg = p.primary_fg;
    k.c.submit_icon = p.primary_fg;
    k.c.text_base = p.primary;
    k.c.text_strong = p.primary;
    k.c.text_weak = p.text_soft;
    k.c.text_muted = p.text_muted;
    k.c.text_faint = p.text_faint;
    k.c.text_inverse = p.primary_fg;
    k.c.text_contrast = p.primary_fg;
    k.c.text_invert_strong = p.primary_fg;
    k.c.text_accent = c_hex("#93c5fd");

    k.c.icon_base = p.primary;
    k.c.icon_muted = p.text_muted;
    k.c.icon_faint = p.text_faint;
    k.c.icon_inverse = p.primary_fg;
    k.c.icon_contrast = p.primary_fg;
    k.c.std_icon = p.primary;
    k.c.std_icon_invert = p.primary_fg;
    k.c.std_icon_strong = p.primary;
    k.c.std_text = p.primary;

    k.c.border_muted = p.border_shell;
    k.c.border_weak = p.border_shell;
    k.c.border_base = p.border_subtle;
    k.c.border_strong = p.border_strong;
    k.c.border_hover = p.border_strong;
    k.c.border_focus = c_hex("#d4d4d8").alpha(0.65);
    k.c.std_border = p.border_subtle;

    k.c.hover = p.row_hover;
    k.c.pressed = p.row_active;
    k.c.surface_base = p.surface;
    k.c.surface_weak = p.tool_block_bg;
    k.c.surface_hover = p.row_hover;
    k.c.surface_raised = p.popover;
    k.c.surface_raised_base = p.composer_bg;
    k.c.surface_raised_hover = p.muted;
    k.c.surface_float = p.popover;

    k.c.success.bg = p.success.alpha(0.16);
    k.c.success.border = p.success.alpha(0.35);
    k.c.success.fg = c_hex("#4ade80");
    k.c.success.icon = c_hex("#4ade80");
    k.c.warning.bg = p.warning.alpha(0.16);
    k.c.warning.border = p.warning.alpha(0.35);
    k.c.warning.fg = c_hex("#fbbf24");
    k.c.warning.icon = c_hex("#fbbf24");
    k.c.danger.bg = p.danger.alpha(0.16);
    k.c.danger.border = p.danger.alpha(0.35);
    k.c.danger.fg = c_hex("#f87171");
    k.c.danger.icon = c_hex("#f87171");

    k.blend_over = Some(p.surface);
    k.radius = Radius {
        xs: 4.0,
        sm: 6.0,
        md: 8.0,
        lg: 12.0,
        xl: 14.0,
    };
    k.ty = Type {
        ui: TextStyle::new(14.0, 440.0).lh(20.0).tracking(-0.04),
        ui_medium: TextStyle::new(14.0, 540.0).lh(20.0).tracking(-0.04),
        ui_compact: TextStyle::new(13.5, 440.0).lh(18.0).tracking(-0.02),
        small: TextStyle::new(12.0, 440.0).lh(16.0),
        small_medium: TextStyle::new(12.0, 540.0).lh(16.0),
        body: TextStyle::new(14.0, 400.0).lh(22.0),
        body_medium: TextStyle::new(14.0, 520.0).lh(22.0),
        text_small: TextStyle::new(13.0, 400.0).lh(19.0),
        text_small_medium: TextStyle::new(13.0, 520.0).lh(19.0),
        text_xsmall: TextStyle::new(12.0, 400.0).lh(17.0),
        text_xsmall_medium: TextStyle::new(12.0, 520.0).lh(17.0),
        mono: TextStyle::new(12.5, 400.0).mono().lh(19.0),
    };
    k
}

/// Patterm markdown styling tuned to the conversation transcript.
pub fn patterm_markdown_style(k: &Kit) -> MarkdownStyle {
    let p = c();
    MarkdownStyle::from_kit(k)
        .text(p.primary)
        .muted(p.text_muted)
        .body_font(TextStyle::new(14.0, 400.0).lh(22.5))
        .heading_font(1, TextStyle::new(18.0, 600.0).lh(26.0))
        .heading_font(2, TextStyle::new(16.0, 600.0).lh(24.0))
        .heading_font(3, TextStyle::new(14.5, 600.0).lh(22.0))
        .inline_code_bg(Color::WHITE.alpha(0.08))
        .inline_code_text(c_hex("#f4f4f5"))
        .code_block(p.tool_block_bg, p.border_subtle)
        .code_block_radius(10.0)
        .code_block_padding(14.0, 12.0)
        .quote(Color::WHITE.alpha(0.18), 2.5, 12.0, p.text_muted)
        .rule(p.border_shell)
}

/// Patterm agent harness SVGs plus shared Rune kit icons.
pub mod icons {
    use rune::Icon;
    pub use rune_theme_opencode::icons::{
        ARROW_LEFT, ARROW_UP, BRANCH, CHECK, CHEVRON_DOWN, CHEVRON_LEFT, CHEVRON_RIGHT, CLOSE,
        COMMENT, CUBE, FOLDER, PLUS, RESET, TERMINAL, WARNING,
    };

    pub static CLAUDE_CODE: Icon = Icon {
        name: "claude-code",
        view: 24.0,
        body: r#"<path fill="currentColor" fill-rule="evenodd" clip-rule="evenodd" d="M20.998 10.949H24v3.102h-3v3.028h-1.487V20H18v-2.921h-1.487V20H15v-2.921H9V20H7.488v-2.921H6V20H4.487v-2.921H3V14.05H0V10.95h3V5h17.998v5.949zM6 10.949h1.488V8.102H6v2.847zm10.51 0H18V8.102h-1.49v2.847z"/>"#,
    };

    pub static CODEX: Icon = Icon {
        name: "codex",
        view: 24.0,
        body: r#"<path fill="currentColor" fill-rule="evenodd" d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"/>"#,
    };

    pub static OPENCODE: Icon = Icon {
        name: "opencode",
        view: 24.0,
        body: r#"<path fill="currentColor" fill-rule="evenodd" d="M16 6H8v12h8V6zm4 16H4V2h16v20z"/>"#,
    };

    pub static ANTIGRAVITY: Icon = Icon {
        name: "antigravity",
        view: 24.0,
        body: r#"<path fill="currentColor" fill-rule="evenodd" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/>"#,
    };

    pub static REFRESH: Icon = Icon {
        name: "refresh",
        view: 24.0,
        body: r#"<path d="M21 12a9 9 0 1 1-2.64-6.36L21 8M21 3v5h-5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
    };

    pub static BELL: Icon = Icon {
        name: "bell",
        view: 24.0,
        body: r#"<path d="M18 8a6 6 0 1 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    };

    pub static BOT: Icon = Icon {
        name: "bot",
        view: 24.0,
        body: r#"<rect x="4" y="8" width="16" height="12" rx="3.2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M12 4v4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><circle cx="9" cy="14" r="1.3" fill="currentColor"/><circle cx="15" cy="14" r="1.3" fill="currentColor"/>"#,
    };

    pub static MORE: Icon = Icon {
        name: "more",
        view: 24.0,
        body: r#"<circle cx="5" cy="12" r="1.6" fill="currentColor"/><circle cx="12" cy="12" r="1.6" fill="currentColor"/><circle cx="19" cy="12" r="1.6" fill="currentColor"/>"#,
    };

    pub static CLOCK: Icon = Icon {
        name: "clock",
        view: 24.0,
        body: r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M12 7.5V12l3 2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    };

    pub static LAYERS: Icon = Icon {
        name: "layers",
        view: 24.0,
        body: r#"<path d="M12 3 3 8l9 5 9-5-9-5Z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="m3 13 9 5 9-5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    };

    pub fn harness_icon(harness: &str) -> &'static Icon {
        let lower = harness.to_ascii_lowercase();
        if lower.contains("claude") {
            &CLAUDE_CODE
        } else if lower.contains("codex") || lower.contains("openai") {
            &CODEX
        } else if lower.contains("opencode") {
            &OPENCODE
        } else {
            &ANTIGRAVITY
        }
    }
}
