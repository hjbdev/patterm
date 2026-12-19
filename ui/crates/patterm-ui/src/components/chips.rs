//! StatusRing indicators, context chips, DiffViewOptions segments, and icon buttons
//! matching Penpot Pages 02 & 04.

use rune::{Color, El, Icon, LoopSpec, col, el, icon, row, text};

use crate::activity::AgentActivity;
use crate::ds::{self, icons, r, sz, ty};

/// Activity indicator matching Vue's `StatusRing.vue` + `lib/statusIcons.ts` (Penpot Page 02 & 04):
/// - Working/thinking: monochrome 16px rotating comet ring (`#FAFAFA` over `#D4D4D8 @ 22%`)
/// - Permission/question: warning `?` glyph (`#F6A823`)
/// - Error: destructive `×` glyph (`#F87171`)
/// - Closing: `foreground/75` `✓` glyph (`font-mono text-sm leading-none`), Vue `CLOSING_MARK`
/// - Dead (a stopped agent kept for its subagents): muted circle-slash (`DEAD_MARK`)
/// - Idle: monochrome 16px hollow ring (`#D4D4D8 @ 22%`): a 14px circle with a 1.25px stroke,
///   as `StatusRing.vue`'s mask draws it.
///
/// Never uses filled green dots.
pub fn status_dot(activity: AgentActivity) -> El {
    let p = ds::c();
    let glyph = match activity {
        AgentActivity::Working | AgentActivity::Thinking => icon(&icons::STATUS_RING_WORKING, 16.0)
            .color(p.primary)
            .looping(LoopSpec::rotation(1.1)),
        AgentActivity::Permission | AgentActivity::Question => {
            icon(&icons::QUESTION_MARK, 16.0).color(p.warning)
        }
        AgentActivity::Error => icon(&icons::CLOSE, 16.0).color(p.danger),
        AgentActivity::Closing => row().w(14.0).h(14.0).center().child(
            text("✓")
                .font(rune::TextStyle::new(14.0, 400.0).mono().lh(14.0))
                .color(p.primary.alpha(0.75))
                .single_line(),
        ),
        AgentActivity::Dead => icon(&icons::CIRCLE_SLASH, 16.0).color(p.text_muted),
        AgentActivity::Idle | AgentActivity::Unknown => el()
            .w(IDLE_RING_D)
            .h(IDLE_RING_D)
            .radius(IDLE_RING_D / 2.0)
            .border(IDLE_RING_STROKE, p.status_ring_idle),
    };
    col().w(16.0).h(16.0).center().child(glyph)
}

/// `StatusRing.vue`: the idle ring's diameter and stroke inside its 16px box.
pub const IDLE_RING_D: f32 = 14.0;
pub const IDLE_RING_STROKE: f32 = 1.25;

/// `RingCount.vue`: a subagent count centred inside the 16px status ring, `600` weight at
/// `ringCount.ts`'s `8.25px`, tinted by the subagents' state. Lay it over a [`status_dot`]
/// (it pins to the ring's box) and never over a `?`, `✕` or `✓` mark.
pub fn ring_count(count: usize, color: Color) -> El {
    row()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .a11y_hidden()
        .child(
            text(count.to_string())
                .font(rune::TextStyle::new(8.25, 600.0).lh(9.0))
                .color(color)
                .single_line(),
        )
}

/// Borderless translucent context header chip matching `CHIP` in
/// `resources/js/Components/session-context/rowAction.ts` (Penpot Page 04 & 05):
/// `h-[30px] rounded-md (10.8) bg-white/[0.06] (open: /14) px-2.5 text-[13px] foreground/85`,
/// 14px muted icon, **NO border**.
pub fn context_chip<S: 'static>(
    glyph: &'static Icon,
    label: impl Into<String>,
    open: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    context_chip_state(glyph, label, open, false, on_press)
}

/// [`context_chip`] with its pinned state: open is `data-[state=open]:bg-white/[0.14]
/// text-foreground` (the icon stays `CHIP_ICON` muted); pinned beside the conversation is
/// `PINNED` `bg-white/[0.1] text-foreground`.
pub fn context_chip_state<S: 'static>(
    glyph: &'static Icon,
    label: impl Into<String>,
    open: bool,
    pinned: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let p = ds::c();
    let label = label.into();
    let rest_fill = if open {
        p.chip_active
    } else if pinned {
        p.chip_hover
    } else {
        p.chip_bg
    };
    row()
        .role("button")
        .focusable(true)
        .label(label.clone())
        .checked(open)
        .h(sz::CONTEXT_CHIP_H)
        .px(10.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(rest_fill)
        .hover_fill(if open { p.chip_active } else { p.chip_hover })
        .press_fill(p.chip_active)
        .press_scale(0.98)
        .on_press(on_press)
        .child(icon(glyph, 14.0).color(p.text_muted))
        .child(
            text(label)
                .font(ty::tool_row())
                .color(if open || pinned {
                    p.primary
                } else {
                    p.text_soft
                })
                .max_w(192.0)
                .truncate(),
        )
}

/// Compact `DiffViewOptions.vue` segment button (`h-6 rounded-[5px] text-xs`,
/// active `bg-primary/10`, borderless).
pub fn seg_button<S: 'static>(
    label: impl Into<String>,
    active: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let c = ds::c();
    let label = label.into();
    row()
        .role("button")
        .focusable(true)
        .label(label.clone())
        .h(24.0)
        .px(8.0)
        .radius(r::SEG)
        .center()
        .fill(if active {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.98)
        .on_press(on_press)
        .child(
            text(label)
                .font(ty::compact())
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        )
}

/// Borderless `DiffViewOptions` groove (`bg-muted/40 rounded-tab (7) p-0.5`).
pub fn diff_seg_groove(children: impl IntoIterator<Item = El>) -> El {
    let c = ds::c();
    row()
        .padding(2.0)
        .gap(2.0)
        .radius(r::TAB)
        .fill(c.muted.alpha(0.40))
        .center_y()
        .children(children)
}

/// Square ghost icon button (`Button variant="ghost" size="icon"`): transparent at rest,
/// `hover:bg-muted` with the muted glyph turning foreground; `r=10.8`, borderless.
pub fn icon_button<S: 'static>(
    key: impl Into<String>,
    glyph: &'static Icon,
    label: impl Into<String>,
    size: f32,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let c = ds::c();
    let glyph_size = if size <= 28.0 { 14.0 } else { 16.0 };
    let label = label.into();
    row()
        .key(key.into())
        .hover_group()
        .role("button")
        .focusable(true)
        .label(label.clone())
        .help(label)
        .w(size)
        .h(size)
        .radius(r::MD)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted)
        .press_fill(c.chip_active)
        .press_scale(0.95)
        .on_press(on_press)
        .child(icon(glyph, glyph_size).color(c.text_muted).group_color(c.primary))
}

/// A phone-sized ghost icon button (44×44 `rounded-lg`). The caller adds `on_press`.
pub fn touch_icon_button(key: impl Into<String>, label: impl Into<String>, glyph: El) -> El {
    let c = ds::c();
    row()
        .key(key.into())
        .role("button")
        .label(label.into())
        .focusable(true)
        .w(sz::TOUCH_MIN_H)
        .h(sz::TOUCH_MIN_H)
        .radius(r::LG)
        .center()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.95)
        .child(glyph)
}
