//! Reusable, keyboard-accessible form controls backed by `rune_kit`
//! (`Button`, `Checkbox`, `RadioGroup`, `Switch`, `SegmentedControl`), tuned 1:1 to Penpot
//! Page 02 Core Primitives.

use rune::{El, Icon, Tx, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, SegmentedControl, SegmentedMetrics, State,
    Switch,
};

use crate::ds::{self, r, sz, ty};

/// Consistent muted form-field label (`12px / 500`).
pub fn field_label(label: impl Into<String>) -> El {
    let c = ds::c();
    text(label.into()).font(ty::compact()).color(c.text_muted).single_line()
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
    destructive_button_inner(label.into(), sz::BTN_SM, 12.0, ty::compact(), disabled, on_press)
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
        btn = btn.hover_brightness(0.92).press_scale(0.97).on_press(on_press);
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
    let mut sw = Switch::new(checked).flat().label(label).on_toggle(on_toggle);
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
    disabled: bool,
    on_toggle: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Switch::new(checked)
        .flat()
        .label(accessible_label)
        .hide_label()
        .disabled(disabled)
        .on_toggle(on_toggle)
        .build(k)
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

/// Makes `options` one radio group: a single Tab stop whose arrow keys move between the
/// options. Space picks, as a choice here can save at once. Tab lands on the option that sets
/// `focus_selected`.
pub fn radio_group(options: El, label: impl Into<String>) -> El {
    options.role("radiogroup").label(label.into()).focus_group().no_focus_follows()
}

/// The one look for segmented controls: each segment as wide as its label.
fn segments<L: AsRef<str>>(
    labels: &[L],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
) -> SegmentedControl {
    let k = ds::kit::segmented_kit();
    let m = k.metrics.segmented.unwrap_or_else(|| SegmentedMetrics::kit(k));
    let gaps = labels.len().saturating_sub(1) as f32 * m.gap;
    let width = labels.iter().fold(2.0 * m.inset + gaps, |width, label| {
        width + 2.0 * m.padding_x + rune::text::measure(label.as_ref(), &[], k.ty.ui, None).0
    });
    SegmentedControl::new(labels, selected)
        .label(accessible_label)
        .width(Some(width))
}

/// Keyboard-navigable segmented control (`radiogroup`) with a sliding pill.
/// Disabled, it shows its choice dimmed and can't be changed.
pub fn segmented<S: 'static, L: AsRef<str>>(
    labels: &[L],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    disabled: bool,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    let mut ctrl = segments(labels, selected, accessible_label);
    if disabled {
        ctrl = (0..labels.len()).fold(ctrl, |ctrl, i| ctrl.segment_state(i, State::Disabled));
    } else {
        ctrl = ctrl.on_pick(on_pick);
    }
    ctrl.build(ds::kit::segmented_kit())
}

/// [`segmented`] for options too wide for a phone, or named by the user, which scroll sideways
/// when they don't all fit.
pub fn segmented_scrolling<S: 'static, L: AsRef<str>>(
    labels: &[L],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    segments(labels, selected, accessible_label)
        .scrolls(true)
        .on_pick(on_pick)
        .build(ds::kit::segmented_kit())
        .self_start()
        .max_w_full()
        // Scrolling clips the outline the groove draws around itself.
        .border(0.5, ds::c().border)
}

/// Icon-only segmented control for narrow widths; each label stays as the segment's
/// accessible name and tooltip.
pub fn segmented_icons<S: 'static, L: AsRef<str>>(
    items: &[(L, &'static Icon)],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    let mut ctrl = SegmentedControl::icons_only(items, selected)
        .label(accessible_label)
        .fit()
        .on_pick(on_pick);
    for (i, (label, _)) in items.iter().enumerate() {
        ctrl = ctrl.help(i, label.as_ref());
    }
    ctrl.build(ds::kit::segmented_kit())
}

/// Keyboard-navigable segmented tab bar (`tablist`).
pub fn segmented_tabs<S: 'static, L: AsRef<str>>(
    labels: &[L],
    selected: Option<usize>,
    accessible_label: impl Into<String>,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    segments(labels, selected, accessible_label)
        .as_tabs()
        .on_pick(on_pick)
        .build(ds::kit::segmented_kit())
}
