//! Patterm Dark Zinc design tokens — 1:1 Rust translation of the 76 verified tokens
//! in Penpot `"Patterm Design System"` (`Dark Zinc` token set) + `@pierre/diffs` 1.2.7
//! computed diff colours.
//!
//! Never invent raw hex codes, corner radii, or ad-hoc `TextStyle::new(...)` sizes inside
//! views. Always read from `ds::c()`, `ds::diff_c()`, `ds::r`, `ds::sz`, and `ds::ty`.

use std::sync::OnceLock;

use rune::color::hex;
use rune::{Color, Shadow};

#[track_caller]
pub(crate) fn c_hex(s: &str) -> Color {
    hex(s).expect("valid hex color")
}

/// Core Dark Zinc semantic colours matching Penpot `"Dark Zinc"`.
#[derive(Clone, Copy, Debug)]
pub struct Colors {
    // ── Surfaces ─────────────────────────────────────────────────────────────
    /// `color.surface.frame` — `#080808` (application shell / outer frame)
    pub frame: Color,
    /// `color.surface.tool` — `#0E0E0E` (`.tool-block` surface)
    pub tool_block_bg: Color,
    /// `color.surface.background` — `#151515` (`--background` / `--card`)
    pub surface: Color,
    /// `color.surface.popover` — `#1C1C1C` (`--popover`)
    pub popover: Color,
    /// `color.surface.composer` — `#1E1E20` (`bg-muted/50` over `#151515`)
    pub composer_bg: Color,
    /// `color.surface.muted` — `#27272A` (`--muted` / `--secondary` / `--accent`)
    pub muted: Color,
    /// Subtle hover step over muted (`#27272A` @ 80% / `#323236` compatibility alias)
    pub muted_hover: Color,

    // ── Text ─────────────────────────────────────────────────────────────────
    /// `color.text.foreground` — `#FAFAFA` (`--foreground` / `--primary`)
    pub primary: Color,
    /// `color.text.primary-fg` — `#18181B` (`--primary-foreground`)
    pub primary_fg: Color,
    /// `text-foreground/85` — `#FAFAFA` @ 85% (inactive sidebar rows, context chips)
    pub text_soft: Color,
    /// `color.text.muted` — `#A1A1AA` (`--muted-foreground`: placeholders, captions, inactive tabs)
    pub text_muted: Color,
    /// `text-muted-foreground/80` — `#A1A1AA` @ 80% (`HostBadge`)
    pub text_muted_80: Color,
    /// `color.text.tool-target` — `#C4C4CA` (`.tool-output` / hovered target)
    pub tool_target: Color,
    /// `.tool-command` code text — `#C9C9CF`
    pub tool_code: Color,
    /// `color.text.duration` — `#747481` (`.tool-row-duration` `hsl(240 5% 48%)`)
    pub text_faint: Color,
    /// `color.text.line-num` — `#61616B` (`.tool-code-num` `hsl(240 5% 40%)`)
    pub line_num: Color,

    // ── Borders & Hairlines ──────────────────────────────────────────────────
    /// `color.border.default` — `#27272A` (`--border` / `--input`)
    pub border: Color,
    /// `border-border/60` — `#27272A` @ 60% (diff header, `@` dividers, attachment chips)
    pub border_60: Color,
    /// `border-border/40` — `#27272A` @ 40% (notification row dividers)
    pub border_40: Color,
    /// `color.border.ring` — `#D4D4D8` (`--ring` focus ring)
    pub ring: Color,
    /// `color.alpha.shell-border` — `#FFFFFF` @ 6% (main card, sidebar border-l, terminal header)
    pub border_shell: Color,
    /// `color.alpha.composer-border` — `#FAFAFA` @ 7% (`IntegratedComposer` hairline)
    pub border_subtle: Color,
    /// `color.alpha.composer-focus` — `#FAFAFA` @ 14% (bot composer focus-within hairline)
    pub border_strong: Color,
    /// `color.alpha.tool-border` — `#FFFFFF` @ 7% (`.tool-block`)
    pub tool_border: Color,
    /// `color.alpha.tool-section` — `#FFFFFF` @ 5% (`.tool-section` divider, phone card border-t)
    pub tool_section: Color,
    /// `color.alpha.tree-line` — `#FFFFFF` @ 8% (`.sidebar-tree` 1px connector)
    pub tree_line: Color,
    /// `color.alpha.checkbox-border` — `#FFFFFF` @ 25% (unchecked checkbox / radio)
    pub checkbox_border: Color,

    // ── Alpha Interactive Surfaces ───────────────────────────────────────────
    /// Subtle row hover — `#FFFFFF` @ 3% (`hover:bg-white/[0.03]`)
    pub row_hover: Color,
    /// `color.alpha.active-row` — `#FAFAFA` @ 10% (`bg-primary/10`: active sidebar/phone/diff seg)
    pub row_active: Color,
    /// `color.alpha.bot-user-bubble` — `#FFFFFF` @ 11% (`BotChat` user bubble)
    pub bot_user_bubble: Color,
    /// `color.alpha.rail-pill` — `#FFFFFF` @ 12% (mode rail active, phone active pill, switch off)
    pub rail_active: Color,
    /// Context chip rest — `#FFFFFF` @ 6%
    pub chip_bg: Color,
    /// Context chip hover — `#FFFFFF` @ 10%
    pub chip_hover: Color,
    /// Context chip active/open — `#FFFFFF` @ 14%
    pub chip_active: Color,
    /// Subtle command/code surface — `#FFFFFF` @ 2.5%
    pub tool_cmd_bg: Color,

    // ── Semantic & Status ────────────────────────────────────────────────────
    /// `color.semantic.success` — `#22C35D` (`hsl(142 70% 45%)`)
    pub success: Color,
    /// `color.semantic.warning` — `#F6A823` (`hsl(38 92% 55%)`)
    pub warning: Color,
    /// `color.semantic.amber-badge` — `#FBBF24` (`amber-400`: UnreadDot high, Needs-you count, bell badge)
    pub amber_badge: Color,
    /// `color.semantic.destructive` — `#F87171` (`hsl(0 90.6% 70.8%)`, fg `#151515`)
    pub danger: Color,
    /// `color.semantic.diff-remove` — `#E25050` (`hsl(0 72% 60%)`)
    pub diff_remove: Color,
    /// Monochrome status ring stroke — `#D4D4D8` @ 22% (`StatusRing.vue`)
    pub status_ring_idle: Color,

    // ── Borderless Mention Washes (`MentionChip.vue`) ────────────────────────
    /// `color.alpha.mention-live-bg` — `#C084FC` @ 15% (`bg-purple-400/15`, BORDERLESS)
    pub mention_bg: Color,
    /// Hover fill for a live openable mention (`hover:bg-purple-400/25`)
    pub mention_hover_bg: Color,
    /// `color.mention.live-fg` — `#E9D5FF` (`text-purple-200`)
    pub mention_fg: Color,
    /// `color.alpha.mention-launch-bg` — `#FB923C` @ 15% (`bg-orange-400/15`, BORDERLESS)
    pub mention_launch_bg: Color,
    /// `color.mention.launch-fg` — `#FED7AA` (`text-orange-200`)
    pub mention_launch_fg: Color,
    /// Ended mention fill — `#FAFAFA` @ 6% (BORDERLESS)
    pub mention_ended_bg: Color,
    /// Hover fill for an ended openable mention (`hover:bg-foreground/10`)
    pub mention_ended_hover_bg: Color,
    /// Compatibility alias (strictly transparent — `MentionChip` has NO border!)
    pub mention_border: Color,
    /// Compatibility alias — monochrome white (`#FAFAFA`), NEVER blue!
    pub accent_blue: Color,
}

/// `@pierre/diffs` 1.2.7 dark-theme computed colours over `--diffs-bg: #151515`.
#[derive(Clone, Copy, Debug)]
pub struct DiffColors {
    pub line_num: Color,
    pub add_bg: Color,
    pub del_bg: Color,
    pub add_word: Color,
    pub del_word: Color,
    pub separator: Color,
    pub add_bar: Color,
    pub del_bar: Color,
    pub modified: Color,
}

/// Patterm's exact sRGB-decoded color tokens matching Penpot `"Dark Zinc"`.
pub fn c() -> &'static Colors {
    static COLORS: OnceLock<Colors> = OnceLock::new();
    COLORS.get_or_init(|| Colors {
        frame: c_hex("#080808"),
        tool_block_bg: c_hex("#0e0e0e"),
        surface: c_hex("#151515"),
        popover: c_hex("#1c1c1c"),
        composer_bg: c_hex("#1e1e20"),
        muted: c_hex("#27272a"),
        muted_hover: c_hex("#323236"),

        primary: c_hex("#fafafa"),
        primary_fg: c_hex("#18181b"),
        text_soft: c_hex("#fafafa").alpha(0.85),
        text_muted: c_hex("#a1a1aa"),
        text_muted_80: c_hex("#a1a1aa").alpha(0.80),
        tool_target: c_hex("#c4c4ca"),
        tool_code: c_hex("#c9c9cf"),
        text_faint: c_hex("#747481"),
        line_num: c_hex("#61616b"),

        border: c_hex("#27272a"),
        border_60: c_hex("#27272a").alpha(0.60),
        border_40: c_hex("#27272a").alpha(0.40),
        ring: c_hex("#d4d4d8"),
        border_shell: Color::WHITE.alpha(0.06),
        border_subtle: c_hex("#fafafa").alpha(0.07),
        border_strong: c_hex("#fafafa").alpha(0.14),
        tool_border: Color::WHITE.alpha(0.07),
        tool_section: Color::WHITE.alpha(0.05),
        tree_line: Color::WHITE.alpha(0.08),
        checkbox_border: Color::WHITE.alpha(0.25),

        row_hover: Color::WHITE.alpha(0.03),
        row_active: c_hex("#fafafa").alpha(0.10),
        bot_user_bubble: Color::WHITE.alpha(0.11),
        rail_active: Color::WHITE.alpha(0.12),
        chip_bg: Color::WHITE.alpha(0.06),
        chip_hover: Color::WHITE.alpha(0.10),
        chip_active: Color::WHITE.alpha(0.14),
        tool_cmd_bg: Color::WHITE.alpha(0.025),

        success: c_hex("#22c35d"),
        warning: c_hex("#f6a823"),
        amber_badge: c_hex("#fbbf24"),
        danger: c_hex("#f87171"),
        diff_remove: c_hex("#e25050"),
        status_ring_idle: c_hex("#d4d4d8").alpha(0.22),

        mention_bg: c_hex("#c084fc").alpha(0.15),
        mention_hover_bg: c_hex("#c084fc").alpha(0.25),
        mention_fg: c_hex("#e9d5ff"),
        mention_launch_bg: c_hex("#fb923c").alpha(0.15),
        mention_launch_fg: c_hex("#fed7aa"),
        mention_ended_bg: c_hex("#fafafa").alpha(0.06),
        mention_ended_hover_bg: c_hex("#fafafa").alpha(0.10),
        mention_border: Color::TRANSPARENT,
        accent_blue: c_hex("#fafafa"),
    })
}

/// Computed `@pierre/diffs` 1.2.7 colours over `#151515`.
pub fn diff_c() -> &'static DiffColors {
    static DIFF: OnceLock<DiffColors> = OnceLock::new();
    DIFF.get_or_init(|| DiffColors {
        line_num: c_hex("#a1a1a1"),
        add_bg: c_hex("#1f3428"),
        del_bg: c_hex("#40201d"),
        add_word: c_hex("#1a513a"),
        del_word: c_hex("#662324"),
        separator: c_hex("#323232"),
        add_bar: c_hex("#07c480"),
        del_bar: c_hex("#ff2e3f"),
        modified: c_hex("#38bdf8"),
    })
}

/// Exact Vue / Penpot corner radii (`--radius: 0.8rem = 12.8px`).
pub mod r {
    /// `radius.base` — Checkbox, inline code, server badge.
    pub const BASE: f32 = 4.0;
    /// `radius.seg` — `DiffViewOptions` active segment.
    pub const SEG: f32 = 5.0;
    /// `radius.tab` — Sidebar row, diff groove, bell trigger.
    pub const TAB: f32 = 7.0;
    /// `radius.sm` — `calc(0.8rem - 4px)`: Command & Select items, `.tool-row`.
    pub const SM: f32 = 8.8;
    /// `radius.md` — `calc(0.8rem - 2px)`: Button, Input, SelectTrigger, Popover, TabsTrigger, MentionChip, ContextChip.
    pub const MD: f32 = 10.8;
    /// `radius.xl` — Tailwind `rounded-xl`: Card, Composer, `@` menu, User bubble, Mode rail button,
    /// phone permission buttons.
    ///
    /// Yes, `XL` (12px) is smaller than [`LG`] (12.8px). That is faithful, not a typo: Tailwind
    /// 3.4's `rounded-xl` is a fixed `0.75rem`, while `styles.css` points `rounded-lg` at the
    /// shadcn `--radius` variable, set to `0.8rem`. Keep both values as they are.
    pub const XL: f32 = 12.0;
    /// `radius.lg` — `var(--radius)` (`--radius: 0.8rem` = 12.8px in `styles.css`): TabsList,
    /// Dialog, Mobile sheet rows, Phone header icon. Larger than [`XL`]; see its note.
    pub const LG: f32 = 12.8;
    /// `radius.2xl` — Mobile bottom sheet top corners.
    pub const R2XL: f32 = 16.0;
    /// `radius.bot-bubble` — `BotChat` grouped bubbles & phone cards.
    pub const BOT_BUBBLE: f32 = 18.0;
    /// `radius.bot-composer` — `BotChat` composer input.
    pub const BOT_COMPOSER: f32 = 22.0;
    /// `radius.hero` — `NewConversation` hero composer.
    pub const HERO: f32 = 26.0;
    /// `radius.full` — Switch, Badge, StatusLabelPill, round Send/Stop.
    pub const FULL: f32 = 999.0;
}

/// Exact Vue / Penpot layout & control dimensions.
pub mod sz {
    pub const RAIL_W: f32 = 56.0;
    pub const SIDEBAR_W: f32 = 304.0;
    pub const SIDEBAR_MIN_W: f32 = 236.0;
    pub const SIDEBAR_MAX_W: f32 = 460.0;
    pub const CONVERSATION_MAX_W: f32 = 800.0;

    pub const BTN_XS: f32 = 28.0;
    pub const BTN_SM: f32 = 32.0;
    pub const BTN_DEFAULT: f32 = 36.0;
    pub const BTN_LG: f32 = 40.0;

    pub const SIDEBAR_ROW_H: f32 = 34.0;
    pub const CONTEXT_CHIP_H: f32 = 30.0;
    pub const TERMINAL_HEADER_H: f32 = 36.0;
    pub const DIFF_HEADER_H: f32 = 44.0;
    pub const TOUCH_MIN_H: f32 = 44.0;
    pub const PHONE_ROW_H: f32 = 48.0;
    pub const PHONE_TAB_BAR_H: f32 = 56.0;

    pub const CONTROL_PICKER_W: f32 = 320.0;
    pub const CONTEXT_POPOVER_W: f32 = 352.0;
    pub const NOTIF_POPOVER_W: f32 = 380.0;
    pub const CONFIRM_DIALOG_W: f32 = 384.0;
    pub const COMMAND_PALETTE_W: f32 = 672.0;
}

/// Semantic typography roles matching the 9 Penpot Library Typographies (true `Inter` + mono).
pub mod ty {
    use rune::TextStyle;

    /// `Dialog Title` — 18 / 600 (`text-lg font-semibold`).
    pub fn dialog_title() -> TextStyle {
        TextStyle::new(18.0, 600.0).lh(23.5).tracking(-0.01)
    }

    /// `Context Header` — 15.5 / 500 (`text-[15.5px] font-medium`).
    pub fn context_header() -> TextStyle {
        TextStyle::new(15.5, 500.0).lh(21.0).tracking(-0.01)
    }

    /// `Context Header (mobile)` — 16 / 500.
    pub fn context_header_mobile() -> TextStyle {
        TextStyle::new(16.0, 500.0).lh(22.0).tracking(-0.01)
    }

    /// `Sidebar Title / Section Title` — 15 / 600 (`text-[15px] font-semibold`).
    pub fn sidebar_title() -> TextStyle {
        TextStyle::new(15.0, 600.0).lh(20.0)
    }

    /// Alias for `sidebar_title()` used in sidebar project header.
    pub fn section_title() -> TextStyle {
        sidebar_title()
    }

    /// `Body / Transcript` — 14 / 400 (`text-sm`).
    pub fn body() -> TextStyle {
        TextStyle::new(14.0, 400.0).lh(22.0)
    }

    /// `UI Control / Row` — 14 / 500 (`text-sm font-medium`).
    pub fn ui_control() -> TextStyle {
        TextStyle::new(14.0, 500.0).lh(20.0)
    }

    /// `UI Row (inactive)` — 14 / 400 (`text-sm`).
    pub fn ui_row() -> TextStyle {
        TextStyle::new(14.0, 400.0).lh(20.0)
    }

    /// `Goal line / Phone secondary / Day heading` — 13.5 / 400.
    pub fn sub_135() -> TextStyle {
        TextStyle::new(13.5, 400.0).lh(19.0)
    }

    /// `Day heading` — 13.5 / 600.
    pub fn day_heading() -> TextStyle {
        TextStyle::new(13.5, 600.0).lh(18.0)
    }

    /// `Tool Row / Chip` — 13 / 400 (`text-[13px]`).
    pub fn tool_row() -> TextStyle {
        TextStyle::new(13.0, 400.0).lh(18.0)
    }

    /// `Tool Row title / MentionChip` — 13 / 500 (`font-[440]` / `font-medium`).
    pub fn tool_row_medium() -> TextStyle {
        TextStyle::new(13.0, 500.0).lh(18.0)
    }

    /// `Needs you / Section heading` — 12.5 / 500.
    pub fn compact_125() -> TextStyle {
        TextStyle::new(12.5, 500.0).lh(17.0)
    }

    /// `Compact Control` — 12 / 500 (`text-xs font-medium`: pickers, StatusLabelPill, sm buttons).
    pub fn compact() -> TextStyle {
        TextStyle::new(12.0, 500.0).lh(16.0)
    }

    /// Alias for `compact()` (`12 / 500` medium caption).
    pub fn caption_medium() -> TextStyle {
        compact()
    }

    /// `Caption / Description` — 12 / 400 (`text-xs`).
    pub fn caption() -> TextStyle {
        TextStyle::new(12.0, 400.0).lh(16.5)
    }

    /// `HostBadge` — 11.5 / 400 (`text-[11.5px]`).
    pub fn host_badge() -> TextStyle {
        TextStyle::new(11.5, 400.0).lh(15.0)
    }

    /// `Phone tab / Notification body` — 11 / 400.
    pub fn phone_tab(active: bool) -> TextStyle {
        TextStyle::new(11.0, if active { 500.0 } else { 400.0 }).lh(14.0)
    }

    /// `Palette group heading / Pinned-bar label` — 11 / 500 (`text-[11px] font-medium`).
    pub fn label_11() -> TextStyle {
        TextStyle::new(11.0, 500.0).lh(16.0)
    }

    /// `Palette row description / footer hints / server badge` — 11 / 400 (`text-[11px] leading-4`).
    pub fn meta_11() -> TextStyle {
        TextStyle::new(11.0, 400.0).lh(16.0)
    }

    /// `Micro / Slider end labels / Inline time` — 10 / 400.
    pub fn micro() -> TextStyle {
        TextStyle::new(10.0, 400.0).lh(13.0)
    }

    /// `Bell badge count` — 9 / 600.
    pub fn badge_9() -> TextStyle {
        TextStyle::new(9.0, 600.0).lh(11.0)
    }

    /// `Code / DiffStat` — 12.5 / 400 mono.
    pub fn mono() -> TextStyle {
        TextStyle::new(12.5, 400.0).mono().lh(19.0)
    }

    /// `Tool block / inline code` — 12.5 / 400 mono.
    pub fn mono_sm() -> TextStyle {
        mono()
    }

    /// `Compact mono` — 12 / 400 mono (`pre`, diff hunks, DiffStat).
    pub fn mono_xs() -> TextStyle {
        TextStyle::new(12.0, 400.0).mono().lh(18.0)
    }

    /// `DiffStat` in the file tree / file bar — 11 / 400 mono (`text-[11px] tabular-nums`).
    pub fn diff_stat() -> TextStyle {
        TextStyle::new(11.0, 400.0).mono().lh(16.0)
    }

    /// `DiffFileStatus` chip letter — 10 / 600 mono (`font-mono text-[10px] font-semibold`).
    pub fn status_chip() -> TextStyle {
        TextStyle::new(10.0, 600.0).mono().lh(10.0)
    }

    /// `DiffFileTree` row — 13 / 400 (`text-[13px]`).
    pub fn tree_row() -> TextStyle {
        tool_row()
    }

    /// Phone question text — 15 / 500 (`max-sm:text-[15px] max-sm:leading-snug`).
    pub fn question_mobile() -> TextStyle {
        TextStyle::new(15.0, 500.0).lh(20.5)
    }

    /// Phone answer row — 14.5 / 400 (`max-sm:text-[14.5px]`).
    pub fn option_mobile() -> TextStyle {
        TextStyle::new(14.5, 400.0).lh(20.0)
    }
}

/// Shared elevation shadow helpers so all popovers, selects, menus, and dialogs stay uniform.
pub mod shadows {
    use super::*;

    fn inset_ring(color: Color) -> Shadow {
        Shadow {
            x: 0.0,
            y: 0.0,
            blur: 0.0,
            spread: 1.0,
            color,
            inset: true,
        }
    }

    pub fn drop(y: f32, blur: f32, alpha: f32) -> Shadow {
        Shadow {
            x: 0.0,
            y,
            blur,
            spread: 0.0,
            color: Color::BLACK.alpha(alpha),
            inset: false,
        }
    }

    /// Crisp 1px `#27272A` inner border + subtle `shadow-sm` (inputs, cards, permission cards).
    pub fn card_sm() -> Vec<Shadow> {
        vec![inset_ring(c().border), drop(1.0, 3.0, 0.35)]
    }

    /// Unified floating surface (`Popover`, `ControlPicker`, `Select`, `@` menu, `DropdownMenu`):
    /// exact 1px `#27272A` border + `shadow-md`.
    pub fn popover_md() -> Vec<Shadow> {
        vec![inset_ring(c().border), drop(4.0, 14.0, 0.42)]
    }

    /// Modal dialog & command palette: exact 1px `#27272A` border + `shadow-lg`.
    pub fn dialog_lg() -> Vec<Shadow> {
        vec![inset_ring(c().border), drop(12.0, 28.0, 0.55)]
    }
}
