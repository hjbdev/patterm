//! Reusable, keyboard-accessible form controls backed by `rune_kit`
//! (`Button`, `Checkbox`, `RadioGroup`, `Switch`, `SegmentedControl`), tuned 1:1 to Penpot
//! Page 02 Core Primitives.

use rune::{El, Icon, Tx, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, RadioGroup, RadioItem, RadioSurface,
    SegmentedControl, State, Switch,
};

use crate::ds::{self, r, sz, ty};

/// Consistent muted form-field label (`12px / 500`).
pub fn field_label(label: impl Into<String>) -> El {
    let c = ds::c();
    text(label.into())
        .font(ty::compact())
        .color(c.text_muted)
        .single_line()
}

/// Primary call-to-action button (`h-9` 36px, `#FAFAFA` fill, `#18181B` text, `r=10.8`).
pub fn primary_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Large)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Small primary button (`h-8` 32px, `size="sm"`).
pub fn compact_primary_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Small primary button with a leading 16px Lucide icon (`size="sm"` + `<Plus />`).
pub fn compact_primary_icon_button<S: 'static>(
    label: impl Into<String>,
    glyph: &'static Icon,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .icon(glyph)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Small secondary button with a leading Lucide icon (`variant="outline" size="sm"` + icon).
pub fn compact_secondary_icon_button<S: 'static>(
    label: impl Into<String>,
    glyph: &'static Icon,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(glyph)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Extra-compact ghost button with a leading Lucide icon (`h-7` 28px row actions).
pub fn xs_ghost_icon_button<S: 'static>(
    label: impl Into<String>,
    glyph: &'static Icon,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .icon(glyph)
        .on_press(on_press)
        .build(k)
}

/// Extra-compact primary button (`h-7` 28px — PermissionCard `Allow once`).
pub fn xs_primary_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Small)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Secondary neutral button (`h-9` 36px, `#27272A` fill, borderless, `r=10.8`).
pub fn secondary_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Large)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Small secondary button (`h-8` 32px, `size="sm"`).
pub fn compact_secondary_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Extra-compact secondary button (`h-7` 28px — PermissionCard `Always allow`).
pub fn xs_secondary_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Quiet ghost button (`h-8` 32px, borderless, foreground text).
pub fn ghost_button<S: 'static>(
    label: impl Into<String>,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .on_press(on_press)
        .build(k)
}

/// Extra-compact ghost button (`h-7` 28px — PermissionCard `Deny`, Terminal header actions).
pub fn xs_ghost_button<S: 'static>(
    label: impl Into<String>,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(on_press)
        .build(k)
}

/// Destructive button (`h-9` 36px, `#F87171` fill, `#151515` text, borderless).
/// Matches Vue `Button.vue` `variant="destructive"` (`bg-destructive text-destructive-foreground`).
pub fn danger_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    _k: &Kit,
) -> El {
    destructive_button_inner(
        label.into(),
        sz::BTN_DEFAULT,
        16.0,
        ty::ui_control(),
        disabled,
        on_press,
    )
}

/// Small destructive button (`h-8` 32px).
pub fn compact_danger_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    _k: &Kit,
) -> El {
    destructive_button_inner(
        label.into(),
        sz::BTN_SM,
        12.0,
        ty::compact(),
        disabled,
        on_press,
    )
}

fn destructive_button_inner<S: 'static>(
    label: String,
    height: f32,
    px: f32,
    font: rune::TextStyle,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let c = ds::c();
    let mut btn = row()
        .role("button")
        .label(label.clone())
        .focusable(!disabled)
        .h(height)
        .px(px)
        .radius(r::MD)
        .center()
        .fill(c.danger)
        .opacity(if disabled { 0.5 } else { 1.0 })
        .child(text(label).font(font).color(c.surface).single_line());
    if !disabled {
        btn = btn
            .hover_brightness(0.92)
            .press_scale(0.97)
            .on_press(on_press);
    }
    btn
}

/// Keyboard-accessible monochrome checkbox (`Checkbox.vue`: `#FAFAFA` checked + `#18181B` mark).
pub fn checkbox<S: 'static>(
    checked: bool,
    label: impl Into<String>,
    description: Option<String>,
    on_toggle: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    let mut cb = Checkbox::new(checked).label(label).on_toggle(on_toggle);
    if let Some(desc) = description {
        cb = cb.description(desc);
    }
    cb.build(k)
}

/// Keyboard-accessible monochrome borderless switch (`Switch.vue`: 36×20, flat, no blue).
pub fn switch<S: 'static>(
    checked: bool,
    label: impl Into<String>,
    description: Option<String>,
    on_toggle: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    let mut sw = Switch::new(checked)
        .flat()
        .label(label)
        .on_toggle(on_toggle);
    if let Some(desc) = description {
        sw = sw.description(desc);
    }
    sw.build(k)
}

/// Bare monochrome switch for `SettingsRow` (label and description sit in the row's left
/// column; the accessible name stays on the switch).
pub fn switch_only<S: 'static>(
    checked: bool,
    accessible_label: impl Into<String>,
    on_toggle: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Switch::new(checked)
        .flat()
        .label(accessible_label)
        .hide_label()
        .on_toggle(on_toggle)
        .build(k)
}

/// List-row switch (`Switch.vue` inside a row): same flat monochrome track, with the
/// label kept for assistive tech only so the row's own text names it.
pub fn row_switch<S: 'static>(
    checked: bool,
    accessible_label: impl Into<String>,
    on_toggle: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    switch_only(checked, accessible_label, on_toggle, k)
}

/// Small outline button (`variant="outline" size="sm"`, `h-8` 32px).
pub fn compact_outline_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Extra-compact ghost destructive-text button (`h-7 px-2 text-destructive` — settings
/// `Delete`, `Unpair`, `Remove`): transparent at rest, `#F87171` label, subtle hover wash.
pub fn xs_ghost_danger_button<S: 'static>(
    label: impl Into<String>,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let c = ds::c();
    let label = label.into();
    row()
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(sz::BTN_XS)
        .px(8.0)
        .radius(r::MD)
        .center()
        .hover_fill(c.danger.alpha(0.10))
        .press_fill(c.danger.alpha(0.16))
        .press_scale(0.97)
        .on_press(on_press)
        .child(text(label).font(ty::compact()).color(c.danger).single_line())
}
/// Keyboard-navigable radio group backed by `rune_kit::RadioGroup` (roving arrow keys).
pub fn radio_group<S: 'static>(
    label: Option<String>,
    items: Vec<(String, Option<String>, bool, Box<dyn Fn(&mut S)>)>,
    k: &Kit,
) -> El {
    let mut group = RadioGroup::new().surface(RadioSurface::Layer1);
    if let Some(l) = label {
        group = group.label(l);
    }
    for (item_label, desc, checked, cb) in items {
        let mut item = RadioItem::new(item_label, checked).on_select(move |s: &mut S| cb(s));
        if let Some(d) = desc {
            item = item.description(d);
        }
        group = group.item(item);
    }
    group.build(k)
}

/// Keyboard-navigable segmented control (`radiogroup`) with sliding raised indicator.
pub fn segmented<S: 'static, L: AsRef<str>>(
    labels: &[L],
    icons: Option<&[Option<&'static Icon>]>,
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
    k: &Kit,
) -> El {
    let mut ctrl = SegmentedControl::new(labels, selected)
        .label(accessible_label)
        .fit()
        .on_pick(on_pick);
    if let Some(ic) = icons {
        ctrl = ctrl.icons(ic);
    }
    ctrl.build(k)
}

/// A segmented control that shows its choice dimmed and can't be changed for now.
pub fn segmented_disabled<L: AsRef<str>>(
    labels: &[L],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    k: &Kit,
) -> El {
    (0..labels.len())
        .fold(SegmentedControl::new(labels, selected), |ctrl, i| ctrl.segment_state(i, State::Disabled))
        .label(accessible_label)
        .fit()
        .build(k)
}

/// Icon-only segmented control for narrow widths; each label stays as the segment's
/// accessible name and tooltip.
pub fn segmented_icons<S: 'static, L: AsRef<str>>(
    items: &[(L, &'static Icon)],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
    k: &Kit,
) -> El {
    let mut ctrl = SegmentedControl::icons_only(items, selected)
        .label(accessible_label)
        .fit()
        .on_pick(on_pick);
    for (i, (label, _)) in items.iter().enumerate() {
        ctrl = ctrl.help(i, label.as_ref());
    }
    ctrl.build(k)
}

/// Keyboard-navigable segmented tab bar (`tablist`) matching `TabsList.vue`.
pub fn segmented_tabs<S: 'static, L: AsRef<str>>(
    labels: &[L],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
    k: &Kit,
) -> El {
    SegmentedControl::new(labels, selected)
        .label(accessible_label)
        .as_tabs()
        .fit()
        .on_pick(on_pick)
        .build(k)
}
