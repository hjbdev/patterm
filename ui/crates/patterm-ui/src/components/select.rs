//! Reusable, keyboard-accessible select, searchable combobox, and inline mention popup
//! primitives backed by `rune_kit` (`Combobox`, `Select`, `PopupList`).
//!
//! Never hand-roll raw `popover_card` lists for selects or option pickers — always use
//! these primitives so every dropdown gets bounded scroll height, viewport clamping,
//! search (when appropriate), full keyboard navigation (Up/Down/Enter/Escape), focus
//! return, outside-click dismissal, and WebGL2-safe rendering (`backdrop_blur(0.0)`).

use rune::{Color, El, TextStyle, Tx, icon, row, text};
use rune_kit::{
    Combobox, ComboboxOption, ComboboxState, Kit, Placement, PopupItem, PopupList, Select,
    SelectAppearance, SelectOption, SelectState,
};

use crate::theme::{self, icons};

/// Default max height for searchable combobox result lists (matches Vue's `max-h-72` minus search bar).
pub const SEARCH_SELECT_MAX_H: f32 = 256.0;

/// Compact inline trigger chip used by composer searchable selects (e.g. Model picker).
pub fn inline_trigger(label: impl Into<String>, open: bool, tooltip: impl Into<String>) -> El {
    let c = theme::c();
    let label = label.into();
    row()
        .role("button")
        .label(label.clone())
        .help(tooltip.into())
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(6.0)
        .continuous_corners()
        .center_y()
        .fill(if open { c.chip_active } else { Color::TRANSPARENT })
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.97)
        .child(
            text(label)
                .font(TextStyle::new(12.0, 460.0).lh(15.0))
                .color(if open { c.primary } else { c.text_muted })
                .single_line(),
        )
        .child(icon(&icons::CHEVRON_DOWN, 10.0).color(c.text_faint))
}

/// Searchable, virtualized, keyboard-navigable select popover (`Combobox`).
///
/// Use this for any selector with many options (models, projects, worktrees, branches).
#[allow(clippy::too_many_arguments)]
pub fn searchable_select<S: 'static>(
    key: impl Into<String>,
    state: &ComboboxState,
    options: &[ComboboxOption],
    access: impl for<'a> Fn(&'a mut S) -> &'a mut ComboboxState + 'static,
    current: Option<&str>,
    label: impl Into<String>,
    search_placeholder: impl Into<String>,
    menu_width: f32,
    placement: Placement,
    trigger: Option<El>,
    footer: Option<El>,
    on_choose: impl Fn(&mut S, &str, &mut Tx) + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = theme::c();
    let label = label.into();
    let mut combo = Combobox::new(key, state, options, access)
        .label(label.clone())
        .search_placeholder(search_placeholder)
        .empty_message(format!("No matching {}", label.to_lowercase()))
        .current(current)
        .menu_width(menu_width)
        .max_height(SEARCH_SELECT_MAX_H)
        .placement(placement)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .modal_wheel_outside(true)
        .on_choose(on_choose);
    if let Some(t) = trigger {
        combo = combo.trigger(t);
    }
    if let Some(f) = footer {
        combo = combo.footer(f);
    }
    combo.build(k, layer)
}

/// Compact keyboard-navigable inline select (`Select`) for small option sets (e.g. Reasoning effort, Agent mode).
#[allow(clippy::too_many_arguments)]
pub fn inline_select<S: 'static>(
    key: impl Into<String>,
    state: &SelectState,
    options: &[SelectOption],
    access: impl for<'a> Fn(&'a mut S) -> &'a mut SelectState + 'static,
    current: Option<&str>,
    label: impl Into<String>,
    placement: Placement,
    on_choose: impl Fn(&mut S, &str, &mut Tx) + Clone + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) -> El {
    let c = theme::c();
    Select::options(key, options)
        .appearance(SelectAppearance::Inline)
        .label(label)
        .current(current)
        .placement(placement)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .modal_wheel_outside(true)
        .open_state(state, access)
        .on_choose(on_choose)
        .build(k, layer)
}

/// Anchored keyboard-navigable inline popup list (`PopupList`) driven by an external field
/// (e.g. typing `@` in the composer). Focus stays in the text field while open.
#[allow(clippy::too_many_arguments)]
pub fn mention_popup<S: 'static>(
    key: impl Into<String>,
    anchor: impl Into<String>,
    open: bool,
    items: Vec<PopupItem>,
    active: Option<usize>,
    empty: impl Into<String>,
    on_active: impl Fn(&mut S, usize) + 'static,
    on_choose: impl Fn(&mut S, &str, &mut Tx) + 'static,
    on_close: impl Fn(&mut S) + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = theme::c();
    PopupList::new(key, anchor)
        .placement(Placement::TopStart)
        .gutter(6.0)
        .open(open)
        .width(320.0)
        .max_height(240.0)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .non_blocking_dismiss(true)
        .items(items)
        .active(active)
        .empty_message(empty)
        .on_active(on_active)
        .on_choose(on_choose)
        .on_close(on_close)
        .build(k, layer);
}
