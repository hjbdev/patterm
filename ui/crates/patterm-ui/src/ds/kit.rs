//! Patterm `rune_kit::Kit` configured 1:1 to Penpot `"Patterm Design System"`.
//!
//! Overrides `Kit::c`, `Kit::radius`, `Kit::ty`, `Kit::elevation`, and `Kit::metrics`
//! so every `rune_kit` control (`Button`, `IconButton`, `TextInput`, `Checkbox`, `Switch`,
//! `RadioGroup`, `SegmentedControl`, `Select`, `Combobox`, `Popover`, `PopupList`, `Dialog`)
//! inherits Patterm's monochrome Dark Zinc grammar instead of OpenCode/macOS defaults.

use std::sync::OnceLock;

use rune::{Color, TextStyle};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{
    ButtonMetrics, BySize, CheckboxColors, DialogMetrics, Elevation, FieldMetrics,
    IconButtonMetrics, Kit, MarkdownStyle, MenuMetrics, PopoverMetrics, PopupBackdrop,
    PopupRowMetrics, Radius, SegmentedMetrics, SelectMetrics, StandardSwitchMetrics, SwitchLook,
    SwitchMetrics, TextAreaMetrics, Type,
};

use super::tokens::{c, c_hex, r, shadows, ty};

/// Patterm's customized `rune_kit::Kit`, cached per blend mode.
pub fn patterm_kit() -> &'static Kit {
    static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];
    let srgb = rune::theme::blends_srgb();
    KITS[srgb as usize].get_or_init(|| rune::theme::with_blend(srgb, build_kit))
}

/// Token colours for highlighted tool code and inline diffs (`ToolCode.vue`, Pierre's dark
/// theme): `rune_kit`'s muted syntax hues at the Dark Zinc text lightness, with comments and
/// punctuation in Patterm's quieter greys and plain text in the `.tool-code` ink.
pub fn patterm_syntax_theme() -> &'static SyntaxTheme {
    static THEMES: [OnceLock<SyntaxTheme>; 2] = [const { OnceLock::new() }; 2];
    let srgb = rune::theme::blends_srgb();
    THEMES[srgb as usize].get_or_init(|| {
        rune::theme::with_blend(srgb, || {
            let p = c();
            SyntaxTheme::from_kit(patterm_kit())
                .with(Syntax::Comment, p.text_faint)
                .with(Syntax::Punctuation, p.text_muted)
                .with(Syntax::Parameter, p.tool_code)
                .with(Syntax::Variable, p.tool_code)
        })
    })
}

/// Borderless zero-padding `TextArea` kit (`14/20`, `padding: 0`) for inline composers whose
/// outer box sets Vue's exact `px`/`pt`/`pb` directly on the returned editor container.
pub fn composer_kit() -> &'static Kit {
    static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];
    let srgb = rune::theme::blends_srgb();
    KITS[srgb as usize].get_or_init(|| {
        let mut k = patterm_kit().clone();
        k.metrics.text_area = Some(TextAreaMetrics {
            style: ty::ui_row(),
            padding: 0.0,
        });
        k
    })
}

/// Zero-padding `15/24` `TextArea` kit matching Vue's hero launcher composer (`text-[15px] leading-6`).
pub fn hero_composer_kit() -> &'static Kit {
    static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];
    let srgb = rune::theme::blends_srgb();
    KITS[srgb as usize].get_or_init(|| {
        let mut k = patterm_kit().clone();
        k.metrics.text_area = Some(TextAreaMetrics {
            style: TextStyle::new(15.0, 400.0).lh(24.0),
            padding: 0.0,
        });
        k
    })
}

/// The composers' `+` menu: roomy touch rows whose corners sit inside the card's.
pub fn attach_menu_kit() -> &'static Kit {
    static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];
    let srgb = rune::theme::blends_srgb();
    KITS[srgb as usize].get_or_init(|| {
        let mut k = patterm_kit().clone();
        k.ty.ui_compact = ty::question_mobile();
        k.radius.md = r::HERO;
        k.metrics.popup_row = Some(PopupRowMetrics {
            height: 52.0,
            radius: r::BOT_BUBBLE,
            ..PopupRowMetrics::kit(&k)
        });
        k
    })
}

/// Segmented controls: a faint groove holding a filled pill, with each segment as wide as its
/// label.
pub fn segmented_kit() -> &'static Kit {
    static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];
    let srgb = rune::theme::blends_srgb();
    KITS[srgb as usize].get_or_init(|| {
        rune::theme::with_blend(srgb, || {
            let mut k = patterm_kit().clone();
            k.ty.ui = ty::caption();
            // 2% white over the surface, but solid, so a scrolling edge can cover its labels.
            k.c.layer_01 = c_hex("#1a1a1a");
            k.c.bg_base = Color::WHITE.alpha(0.10);
            k.c.border_base = c().border;
            k.c.border_strong = Color::TRANSPARENT;
            k.segments_fit_labels = true;
            k.metrics.segmented = Some(SegmentedMetrics {
                height: 32.0,
                padding_x: 10.0,
                radius: r::MD,
                inset: 2.0,
                gap: 2.0,
            });
            k
        })
    })
}

fn build_kit() -> Kit {
    let p = c();
    let mut k = rune_theme_opencode::kit(true).clone();

    // ── Palette (strictly monochrome Dark Zinc — ZERO blue!) ────────────────
    k.c.page = p.frame;
    k.c.bg_base = p.surface;
    k.c.bg_deep = p.frame;
    k.c.layer_01 = p.surface;
    k.c.layer_02 = p.muted;
    k.c.layer_03 = p.muted_hover;
    k.c.layer_04 = p.border_strong;
    k.c.bg_inverse = p.primary;
    k.c.bg_contrast = p.primary;
    k.c.bg_button_neutral = p.muted;
    k.c.bg_icon_button_contrast = p.primary;
    // Switch / Radio / Focus accents are monochrome #FAFAFA (never blue!)
    k.c.bg_accent = p.primary;
    k.c.text_accent = p.primary;
    k.c.icon_accent = p.primary;

    k.c.submit_fg = p.primary_fg;
    k.c.submit_icon = p.primary_fg;
    k.c.text_base = p.primary;
    k.c.text_strong = p.primary;
    k.c.text_weak = p.text_soft;
    k.c.text_muted = p.text_muted;
    k.c.text_faint = p.text_muted;
    k.c.text_inverse = p.primary_fg;
    k.c.text_contrast = p.primary_fg;
    k.c.text_invert_strong = p.primary_fg;

    k.c.icon_base = p.primary;
    k.c.icon_muted = p.text_muted;
    k.c.icon_faint = p.text_muted;
    k.c.icon_inverse = p.primary_fg;
    k.c.icon_contrast = p.primary_fg;
    k.c.std_icon = p.primary;
    k.c.std_icon_invert = p.primary_fg;
    k.c.std_icon_strong = p.primary;
    k.c.std_text = p.primary;

    // Switch & Radio knobs match Switch.vue (off = white/70, on = #151515)
    k.c.knob = Color::WHITE.alpha(0.70);
    k.c.knob_on = p.surface;
    k.c.scrim = Color::BLACK.alpha(0.80);

    // Borders: unified #27272A default + #D4D4D8 focus ring
    k.c.border_muted = p.border_shell;
    k.c.border_weak = p.border;
    k.c.border_base = p.border;
    k.c.border_strong = p.border_strong;
    k.c.border_hover = p.border_strong;
    k.c.border_focus = p.ring;
    // Set std_border transparent so `popover::raised_with` doesn't stack a 50% border
    // on top of our unified `elevation.md` 1px `#27272A` inset border.
    k.c.std_border = Color::TRANSPARENT;

    k.c.hover = p.row_hover;
    k.c.pressed = p.row_active;
    k.c.surface_base = p.surface;
    k.c.surface_weak = p.tool_block_bg;
    k.c.surface_hover = p.row_hover;
    k.c.surface_raised = p.popover;
    k.c.surface_raised_base = p.composer_bg;
    k.c.surface_raised_hover = p.muted;
    k.c.surface_float = p.popover;

    // Semantic state colours matching Penpot `"Dark Zinc"`
    k.c.success.bg = p.success.alpha(0.16);
    k.c.success.border = p.success.alpha(0.28);
    k.c.success.fg = p.success;
    k.c.success.icon = p.success;

    k.c.warning.bg = p.warning.alpha(0.16);
    k.c.warning.border = p.warning.alpha(0.28);
    k.c.warning.fg = p.warning;
    k.c.warning.icon = p.warning;

    k.c.danger.bg = p.danger.alpha(0.16);
    k.c.danger.border = p.danger.alpha(0.32);
    k.c.danger.fg = p.danger;
    k.c.danger.icon = p.danger;

    k.blend_over = Some(p.surface);

    // ── Radii (`--radius: 0.8rem = 12.8px`) ─────────────────────────────────
    k.radius = Radius {
        xs: r::BASE,
        sm: r::SM,
        md: r::MD,
        lg: r::LG,
        xl: r::XL,
    };

    // ── Typography (Inter, matching Penpot 9 Library Typographies) ──────────
    k.ty = Type {
        ui: ty::ui_row(),
        ui_medium: ty::ui_control(),
        ui_compact: ty::tool_row(),
        small: ty::caption(),
        small_medium: ty::compact(),
        body: ty::body(),
        body_medium: TextStyle::new(14.0, 500.0).lh(22.0),
        text_small: ty::tool_row(),
        text_small_medium: ty::tool_row_medium(),
        text_xsmall: ty::caption(),
        text_xsmall_medium: ty::compact(),
        mono: ty::mono(),
    };

    // ── Unified Elevations (ONE 1px #27272A border across EVERY floating surface) ─
    let popover_el = shadows::popover_md();
    let dialog_el = shadows::dialog_lg();
    let input_el = shadows::card_sm();
    let mut elevation = Elevation::default().with_input(input_el);
    elevation.raised = popover_el.clone();
    elevation.floating = popover_el.clone();
    elevation.md = popover_el;
    elevation.overlay = dialog_el;
    elevation.button_neutral = vec![shadows::drop(1.0, 2.0, 0.25)];
    elevation.button_contrast = vec![shadows::drop(1.0, 3.0, 0.35)];
    elevation.elements = vec![];
    elevation.switch_off = vec![];
    elevation.switch_on = vec![];
    elevation.knob = vec![shadows::drop(1.0, 2.0, 0.30)];
    k.elevation = elevation;

    // ── Exact Component Metrics (1:1 to Penpot Pages 02 & 03) ───────────────
    let bm = |height, padding_x, icon| ButtonMetrics {
        height,
        padding_x,
        radius: r::MD,
        icon,
    };
    k.metrics.button = Some(BySize {
        mini: bm(24.0, 8.0, 14.0),
        // `Small` = 28px (`h-7`, PermissionCard / Terminal header buttons)
        small: bm(28.0, 10.0, 14.0),
        // `Regular` = 32px (`size="sm"` `h-8`)
        regular: bm(32.0, 12.0, 14.0),
        // `Large` = 36px (`size="default"` `h-9`)
        large: bm(36.0, 16.0, 16.0),
        // `ExtraLarge` = 40px (`size="lg"` `h-10`, `px-8`)
        extra_large: bm(40.0, 32.0, 16.0),
    });

    let ib = |size, icon| IconButtonMetrics {
        size,
        radius: r::MD,
        icon,
    };
    k.metrics.icon_button = Some(BySize {
        mini: ib(24.0, 14.0),
        small: ib(28.0, 14.0),
        regular: ib(32.0, 16.0),
        large: ib(36.0, 16.0),
        extra_large: ib(40.0, 18.0),
    });

    // Switch.vue: 36×20 track, 14×14 thumb, 3px inset, 100% BORDERLESS & flat
    let sw = SwitchMetrics {
        track_width: 36.0,
        track_height: 20.0,
        knob_width: 14.0,
        knob_height: 14.0,
        inset: 3.0,
    };
    k.metrics.switch = Some(BySize {
        mini: sw,
        small: sw,
        regular: sw,
        large: sw,
        extra_large: sw,
    });
    k.metrics.standard_switch = Some(StandardSwitchMetrics {
        track_width: 36.0,
        track_height: 20.0,
        thumb: 14.0,
        inset: 3.0,
    });
    k.metrics.switch_look = Some(SwitchLook {
        sheen: false,
        knob_depth: false,
        track_border: 0.0,
        track_border_off: Color::TRANSPARENT,
        track_border_on: Color::TRANSPARENT,
    });

    // Checkbox.vue: checked = solid #FAFAFA with #18181B check mark
    k.metrics.checkbox = Some(CheckboxColors {
        fill: p.primary,
        border: p.primary,
        mark: p.primary_fg,
        ..CheckboxColors::kit(&k)
    });

    // Input.vue: h=36, px=12, r=10.8, 1px #D4D4D8 focus ring
    k.metrics.field = Some(FieldMetrics {
        height: 36.0,
        large_height: 40.0,
        padding_x: 12.0,
        radius: r::MD,
        focus_width: 1.0,
        focus_offset: 0.0,
    });
    k.metrics.text_area = Some(TextAreaMetrics {
        style: ty::body(),
        padding: 12.0,
    });

    // DialogContent.vue: rounded-lg (12.8), p=24, 18px semibold title
    k.metrics.dialog = Some(DialogMetrics {
        radius: r::LG,
        padding: 24.0,
        title: Some(ty::dialog_title()),
        ..DialogMetrics::kit(&k)
    });

    // CommandItem / SelectItem / PopupList rows: 32px, rounded-sm (8.8)
    k.metrics.popup_row = Some(PopupRowMetrics {
        height: 32.0,
        radius: r::SM,
        ..PopupRowMetrics::kit(&k)
    });
    k.metrics.select = Some(SelectMetrics {
        chevron: 14.0,
        chevron_box: 18.0,
    });
    k.metrics.popover = Some(PopoverMetrics {
        min_width: 200.0,
        max_width: 380.0,
        ..PopoverMetrics::kit(&k)
    });
    k.metrics.menu = Some(MenuMetrics {
        padding: 4.0,
        standard_padding: 4.0,
        separator_above: 4.0,
        separator_below: 4.0,
        standard_separator_above: 4.0,
        standard_separator_below: 4.0,
        standard_inner_border: 0.0,
        ..MenuMetrics::kit(&k)
    });
    // Zero backdrop blur globally (WebGL2-safe & matches Vue!)
    k.metrics.popup_backdrop = Some(PopupBackdrop::NONE);

    k
}

/// Patterm markdown styling tuned to `Markdown.vue` (`.markdown` scoped styles, 407-539):
/// prose at line-height 1.7, flat bordered code blocks with no language badge, open
/// tables with a muted medium header and hairline rules, and a 1px quote rule.
pub fn patterm_markdown_style(k: &Kit) -> MarkdownStyle {
    conversation_markdown_style(k, 14.0)
}

pub fn conversation_markdown_style(k: &Kit, em: f32) -> MarkdownStyle {
    let p = c();
    let h2 = em * 16.0 / 14.0;
    let h1 = em * 18.0 / 14.0;
    let small = em * 13.0 / 14.0;
    MarkdownStyle::from_kit(k)
        .text(p.primary)
        .muted(p.text_muted)
        .body_font(TextStyle::new(em, 400.0).lh(em * 1.7))
        .paragraph_margin(0.85 * em, 0.85 * em)
        .list(32.0, 0.35 * em)
        // h1 1.2857em, h2 1.1429em, h3+ 1em; weight 600 at line-height 1.45.
        .heading_font(1, TextStyle::new(h1, 600.0).lh(h1 * 1.45))
        .heading_font(2, TextStyle::new(h2, 600.0).lh(h2 * 1.45))
        .heading_font(3, TextStyle::new(em, 600.0).lh(em * 1.45))
        .heading_font(4, TextStyle::new(em, 600.0).lh(em * 1.45))
        .heading_margin(1, 1.75 * h1, 0.75 * h1)
        .heading_margin(2, 1.75 * h2, 0.75 * h2)
        .heading_margin(3, 1.75 * em, 0.75 * em)
        .heading_margin(4, 1.75 * em, 0.75 * em)
        .inline_code_bg(p.muted.alpha(0.50))
        .inline_code_text(c_hex("#f4f4f5"))
        // `prose-code:text-[0.85em] prose-code:font-normal` (11.9px at 14px body).
        .inline_code_font(0.85, 400.0)
        // `pre`: 0.9286em (13px) at line-height 1.6, padded 0.85em by 1em, on the card
        // surface inside a 1px border.
        .code_block(p.surface, p.border)
        .code_block_radius(r::BASE)
        .code_block_padding(small, 0.85 * small)
        .code_block_font(TextStyle::new(small, 400.0).mono().lh(em * 13.0 / 14.0 * 1.6))
        .code_margin(1.25 * em, 1.25 * em)
        .quote(p.border, 1.0, 0.9 * em, p.text_muted)
        .rule(p.border)
        // Open tables: no outline or header fill, a muted medium header, row hairlines.
        .table_outline(None)
        .table_header_fill(Color::TRANSPARENT)
        .table_rules(p.border)
        .table_header_text(p.text_muted)
        .table_header_weight(500.0)
        .table_font(TextStyle::new(small, 400.0).lh(small * 1.58))
        .table_cell_padding(0.625 * small, 0.95 * small)
        .table_header_pad(0.625 * small, 0.75 * small)
        .table_flush_left(true)
        .table_full_width(true)
        .table_min_column(112.0)
        .table_margin(1.5 * em, 1.5 * em)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterm_kit_enforces_penpot_dark_zinc_invariants() {
        let k = patterm_kit();
        let p = c();

        // Monochrome primary accent (zero blue on switches/checkboxes/active fills).
        assert_eq!(k.c.bg_accent, p.primary);
        assert_eq!(k.c.std_icon_invert, p.primary_fg);
        // Semantic danger foreground stays red so ButtonVariant::Danger / Callout::danger are legible.
        assert_eq!(k.c.danger.fg, p.danger);
        // Transparent std_border + identical popover/combobox/select elevation eliminates
        // border mismatches between Model (Combobox) and Reasoning/Select pickers.
        assert_eq!(k.c.std_border, Color::TRANSPARENT);
        assert_eq!(k.elevation.md.len(), k.elevation.floating.len());
        assert_eq!(k.elevation.raised.len(), k.elevation.floating.len());
        assert!(!k.elevation.floating.is_empty());

        // Radii match Vue `--radius: 0.8rem` / Penpot Dark Zinc scale.
        assert_eq!(k.radius.md, r::MD);
        assert_eq!(k.radius.lg, r::LG);
        assert_eq!(k.radius.xl, r::XL);
    }
}
