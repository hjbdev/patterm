//! Reusable, keyboard-accessible form controls backed by `rune_kit`
//! (`Button`, `Checkbox`, `RadioGroup`, `Switch`, `SegmentedControl`).
//!
//! Always compose views out of these primitives rather than hand-rolling raw
//! `row().fill().on_press(...)` buttons, checkboxes, radios, switches, or tab bars.

use rune::{El, Icon, TextStyle, Tx, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, RadioGroup, RadioItem, RadioSurface,
    SegmentedControl, Switch,
};

use crate::theme;

/// Consistent muted form-field label.
pub fn field_label(label: impl Into<String>) -> El {
    let c = theme::c();
    text(label.into())
        .font(TextStyle::new(11.5, 560.0).lh(15.0))
        .color(c.text_muted)
        .single_line()
}

/// Primary call-to-action button (`ButtonVariant::Contrast`).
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

/// Compact primary button for dense card footers and inline bars.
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

/// Secondary neutral button (`ButtonVariant::Neutral`).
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

/// Compact secondary button for card toolbars and inline actions.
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

/// Quiet ghost button (`ButtonVariant::Ghost`).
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

/// Destructive button (`ButtonVariant::Danger`).
pub fn danger_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Large)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Compact destructive button for inline reject/cancel/stop actions.
pub fn compact_danger_button<S: 'static>(
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S) + 'static,
    k: &Kit,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Regular)
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
}

/// Keyboard-accessible checkbox backed by `rune_kit::Checkbox`.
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

/// Keyboard-accessible toggle switch backed by `rune_kit::Switch`.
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

/// Keyboard-navigable segmented tab bar (`tablist`) with sliding raised indicator.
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
