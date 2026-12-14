//! Reusable, keyboard-accessible select, searchable control picker (`IntegratedControlPicker`),
//! and inline `@` mention popup primitives backed by `rune_kit` (`Combobox`, `Select`, `PopupList`).
//!
//! Every floating menu shares the exact same `1px solid #27272A` border on `#1C1C1C` (`r=10.8`)
//! via `ds::kit::patterm_kit()`.

use rune::{Color, El, Tx, icon, row, text};
use rune_kit::{
    Combobox, ComboboxOption, ComboboxState, Kit, Placement, PopupItem, PopupList, Select,
    SelectAppearance, SelectOption, SelectState,
};

use crate::ds::{self, icons, r, sz, ty};

/// Searchable combobox result lists stop at Vue's `CommandList max-h-72` (288px); the search
/// field sits above them.
pub const SEARCH_SELECT_MAX_H: f32 = 288.0;
/// `IntegratedControlPicker.vue` trigger cap (`max-w-56`).
pub const TRIGGER_MAX_W: f32 = 224.0;
/// The `@` and `/` composer menus' list: `max-h-80` (320px) less the surface's `p-1`.
pub const MENTION_MAX_H: f32 = 320.0 - 2.0 * 4.0;

/// Borderless ghost trigger used by all composer `ControlPicker`s (`IntegratedControlPicker.vue`).
///
/// Exact Vue/Penpot spec: `h-8` (32px) capped at `max-w-56` (224px), `px-2` (8px), `gap-1`
/// (4px), `rounded-md` (10.8px), `12px` medium muted text, `ChevronsUpDown` 12px @ 60%,
/// unfilled at rest and while open (only fills on hover/press).
pub fn inline_trigger(label: impl Into<String>, open: bool, tooltip: impl Into<String>) -> El {
    let c = ds::c();
    let label = label.into();
    row()
        .role("button")
        .focusable(true)
        .label(label.clone())
        .help(tooltip.into())
        .h(sz::BTN_SM)
        .min_w(0.0)
        .max_w(TRIGGER_MAX_W)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted)
        .press_fill(c.muted)
        .press_scale(0.98)
        .child(
            text(label)
                .font(ty::compact())
                .color(if open { c.primary } else { c.text_muted })
                .min_w(0.0)
                .shrink()
                .truncate(),
        )
        .child(icon(&icons::CHEVRONS_UP_DOWN, 12.0).color(c.text_muted.alpha(0.60)))
}

/// Searchable, virtualized, keyboard-navigable control picker (`IntegratedControlPicker.vue`).
///
/// Used identically for Model, Reasoning, Agent, Project, Worktree, and Mode selectors so
/// every picker shares the exact same `w-80` (320px), `#1C1C1C`, `1px #27272A`, `r=10.8` chrome.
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
    let c = ds::c();
    let label = label.into();
    let key = key.into();
    let access = std::rc::Rc::new(access);
    let bind = access.clone();
    let mut combo = Combobox::new(key.clone(), state, options, move |s| bind(s))
        .label(label.clone())
        .search_placeholder(search_placeholder)
        .empty_message(format!("No matching {}.", label.to_lowercase()))
        .current(current)
        .menu_width(menu_width)
        .max_height(SEARCH_SELECT_MAX_H)
        .placement(placement)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .modal_wheel_outside(true)
        .on_choose(on_choose);
    if let Some(f) = footer {
        combo = combo.footer(f);
    }
    if let Some(t) = trigger {
        if state.is_open() {
            // Rune Kit's Combobox doesn't expose Popover::non_blocking_dismiss.
            // Keep its anchored, Escape-aware surface and replace only the
            // outside-press scrim. Underlying controls receive the same press.
            use rune_kit::headless::{anchor_trigger, content_key, scrim_key, trigger_key};
            let start = layer.len();
            combo.build_overlay(k, layer);
            if let [scrim, surface] = &layer[start..]
                && scrim.key_ref() == Some(scrim_key(&key).as_str())
                && surface.key_ref() == Some(content_key(&key).as_str())
            {
                let dismiss = access.clone();
                let surface = layer.remove(start + 1);
                layer[start] = surface.on_any_press(move |s: &mut S, _, p, _| {
                    if p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h {
                        dismiss(s).close();
                    }
                });
            }
            // Closing on down avoids toggling the picker back on release.
            let close = t.expanded(true).on_press(move |s: &mut S| access(s).close()).press_on_down();
            return anchor_trigger(trigger_key(&key), Some(close));
        }
        combo = combo.trigger(t);
    }
    combo.build(k, layer)
}

/// Compact keyboard-navigable form select (`SelectTrigger.vue` + `SelectContent.vue` — no search).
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
    let c = ds::c();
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

/// A page's host picker (`SettingsChoice aria-label="Host"` on Vue's Usage, Routines and
/// Settings pages): This host, each host `list` offers, and the chosen host marked offline.
/// `None` when there is nothing to choose. `on_choose` gets the host (`None` is this host)
/// only when it changes; the page then clears its data and reloads.
#[allow(clippy::too_many_arguments)]
pub fn host_picker(
    key: impl Into<String>,
    s: &crate::state::AppState,
    list: crate::state::hosts::HostList,
    scope: &crate::state::hosts::HostScope,
    access: impl for<'a> Fn(&'a mut crate::state::AppState) -> &'a mut crate::state::hosts::HostScope
        + Clone
        + 'static,
    on_choose: impl Fn(&mut crate::state::AppState, Option<String>, &mut Tx) + Clone + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) -> Option<El> {
    use crate::state::hosts::{THIS_HOST, host_from_value};
    let options = s.host_options(list, scope.selected());
    if options.is_empty() {
        return None;
    }
    let picker_access = access.clone();
    Some(inline_select(
        key,
        &scope.picker,
        &options,
        move |st: &mut crate::state::AppState| &mut picker_access(st).picker,
        Some(scope.selected().unwrap_or(THIS_HOST)),
        "Host",
        Placement::BottomEnd,
        move |st: &mut crate::state::AppState, value: &str, tx: &mut Tx| {
            let host = host_from_value(value);
            if access(st).selected() != host.as_deref() {
                on_choose(st, host, tx);
            }
        },
        k,
        layer,
    ))
}

/// The composer's `@` mention and `/` command menu (`IntegratedComposer.vue:16-129`):
/// `absolute inset-x-2 bottom-full mb-2 max-h-80 rounded-xl border bg-popover p-1`, as wide
/// as the composer card less its `inset-x-2`. Focus stays in the text field while open; rows
/// are `rounded-md`.
#[allow(clippy::too_many_arguments)]
pub fn mention_popup<S: 'static>(
    key: impl Into<String>,
    anchor: impl Into<String>,
    width: f32,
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
    let c = ds::c();
    PopupList::new(key, anchor)
        .placement(Placement::TopStart)
        .gutter(8.0)
        .open(open)
        .width(width)
        .max_height(MENTION_MAX_H)
        .padding(4.0)
        .row_radius(r::MD)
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
