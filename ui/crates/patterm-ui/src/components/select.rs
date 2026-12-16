//! Reusable, keyboard-accessible select, searchable control picker (`IntegratedControlPicker`),
//! and inline `@` mention popup primitives backed by `rune_kit` (`Combobox`, `Select`, `PopupList`).
//!
//! Every floating menu shares the exact same `1px solid #27272A` border on `#1C1C1C` (`r=10.8`)
//! via `ds::kit::patterm_kit()`.

use std::rc::Rc;

use rune::{
    Color, El, HasPopup, Key, KeyEvent, Mods, ScrollSpec, Tx, col, el, icon, row, text,
};
use rune_kit::headless::{
    ComboboxFilter, ComboboxSearchKeyConfig, ComboboxSearchKeyOutcome, anchor_trigger,
    combobox_option_key, combobox_search_label, filter_combobox_options,
    handle_combobox_search_key_with, on_combobox_search_change, resolve_combobox_trigger_label,
    select_option_key, toggle_combobox,
};
use rune_kit::{
    Combobox, ComboboxOption, ComboboxState, Kit, Placement, PopupItem, PopupList, Select,
    SelectAppearance, SelectOption, SelectState, TextInput,
};

use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::telemetry::UsageTelemetryHost;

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
pub fn searchable_select<S: UsageTelemetryHost>(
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
pub fn inline_select<S: UsageTelemetryHost>(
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
pub fn mention_popup<S: UsageTelemetryHost>(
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

/// Shared mobile sheet for a simple list of choices backed by `rune_kit::SelectOption`.
/// Keeps the desktop listbox contract: Up/Down/Home/End move focus, Enter/Space choose, Escape
/// or the backdrop dismisses, and focus returns to the opener through the modal stack.
pub fn choice_sheet<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    options: &[SelectOption],
    current: Option<&str>,
    on_close: impl Fn(&mut S) + 'static,
    on_choose: impl Fn(&mut S, &str, &mut Tx) + 'static,
) -> El {
    let c = ds::c();
    let close_handle: Rc<dyn Fn(&mut S)> = Rc::new(on_close);
    let choose_handle: Rc<dyn Fn(&mut S, &str, &mut Tx)> = Rc::new(on_choose);
    let enabled: Vec<(usize, String)> = options
        .iter()
        .enumerate()
        .filter(|(_, opt)| !opt.is_disabled())
        .map(|(i, opt)| (i, select_option_key(key_prefix, opt.id())))
        .collect();
    let mut autofocus_taken = false;
    let mut rows: Vec<El> = Vec::new();
    let mut group: Option<&str> = None;
    for (index, opt) in options.iter().enumerate() {
        if opt.group_label() != group {
            group = opt.group_label();
            if let Some(group) = group {
                rows.push(
                    text(group.to_owned())
                        .key(format!("{key_prefix}-group-{index}"))
                        .w_full()
                        .px(12.0)
                        .pt(8.0)
                        .pb(2.0)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                );
            }
        }
        let id = opt.id().to_owned();
        let selected = current == Some(id.as_str());
        let disabled = opt.is_disabled();
        let row_key = select_option_key(key_prefix, &id);
        let autofocus = !disabled && (selected || !autofocus_taken);
        if autofocus {
            autofocus_taken = true;
        }
        let mut item = row()
            .key(row_key.clone())
            .role("option")
            .label(opt.label().to_owned())
            .a11y_selected(selected)
            .focusable(!disabled)
            .w_full()
            .min_w(0.0)
            .min_h(44.0)
            .px(12.0)
            .py(8.0)
            .gap(10.0)
            .radius(r::MD)
            .center_y()
            .fill(if selected {
                c.primary.alpha(0.08)
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.muted.alpha(0.60));
        if autofocus {
            item = item.autofocus();
        }
        if disabled {
            item = item.disabled(true).opacity(0.5);
        } else {
            let press_close = close_handle.clone();
            let press_choose = choose_handle.clone();
            let press_id = id.clone();
            item = item.on_press(move |st: &mut S, tx: &mut Tx| {
                tx.instant();
                press_close(st);
                press_choose(st, &press_id, tx);
            });
            let enabled_keys: Vec<String> = enabled.iter().map(|(_, key)| key.clone()).collect();
            let position = enabled.iter().position(|(i, _)| *i == index);
            let key_close = close_handle.clone();
            let key_choose = choose_handle.clone();
            let key_id = id.clone();
            item = item.on_key(move |st: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                if ev.mods != Mods::default() {
                    return false;
                }
                let activate = matches!(&ev.key, Key::Enter)
                    || matches!(&ev.key, Key::Text(text) if text == " ");
                match &ev.key {
                    Key::Up => {
                        if let Some(prev) = position
                            .and_then(|p| p.checked_sub(1))
                            .and_then(|p| enabled_keys.get(p))
                        {
                            tx.focus(prev.clone(), true);
                            tx.scroll_into_view(prev.clone());
                        }
                        true
                    }
                    Key::Down => {
                        if let Some(next) = position
                            .and_then(|p| enabled_keys.get(p + 1))
                        {
                            tx.focus(next.clone(), true);
                            tx.scroll_into_view(next.clone());
                        }
                        true
                    }
                    Key::Home => {
                        if let Some(first) = enabled_keys.first() {
                            tx.focus(first.clone(), true);
                            tx.scroll_into_view(first.clone());
                        }
                        true
                    }
                    Key::End => {
                        if let Some(last) = enabled_keys.last() {
                            tx.focus(last.clone(), true);
                            tx.scroll_into_view(last.clone());
                        }
                        true
                    }
                    _ if activate => {
                        tx.instant();
                        key_close(st);
                        key_choose(st, &key_id, tx);
                        true
                    }
                    _ => false,
                }
            });
        }
        item = item.child(
            text(opt.label().to_owned())
                .font(ty::ui_row())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
        if let Some(detail) = opt.detail_text().filter(|d| !d.is_empty()) {
            item = item.child(
                text(detail.to_owned())
                    .font(ty::caption())
                    .color(c.text_muted)
                    .max_w(120.0)
                    .truncate(),
            );
        }
        if selected {
            item = item.child(icon(&icons::CHECK, 16.0).color(c.primary));
        }
        rows.push(item);
    }
    let list = col()
        .key(format!("{key_prefix}-list"))
        .role("listbox")
        .label(title.to_owned())
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .children(rows);
    let close_sheet = close_handle;
    components::overlay::bottom_sheet(
        key_prefix,
        title,
        bottom_pad,
        move |st: &mut S| close_sheet(st),
        [list],
    )
}

/// `searchable_select` on a phone: the trigger stays in place and the searchable list opens as a
/// bottom sheet with a pinned search field, the same filtered rows, keyboard contract and focus
/// return as the desktop combobox.
#[allow(clippy::too_many_arguments)]
pub fn searchable_select_mobile<S: UsageTelemetryHost>(
    key: impl Into<String>,
    state: &ComboboxState,
    options: &[ComboboxOption],
    access: impl for<'a> Fn(&'a mut S) -> &'a mut ComboboxState + 'static,
    current: Option<&str>,
    label: impl Into<String>,
    search_placeholder: impl Into<String>,
    _menu_width: f32,
    _placement: Placement,
    trigger: Option<El>,
    footer: Option<El>,
    on_choose: impl Fn(&mut S, &str, &mut Tx) + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
    bottom_pad: f32,
) -> El {
    let label = label.into();
    let key = key.into();
    let access: Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut ComboboxState> = Rc::new(access);
    let open = state.is_open();
    let current_owned = current.map(str::to_owned);
    let toggle_access = access.clone();
    let toggle_key = key.clone();
    let toggle_current = current_owned.clone();
    let trigger_visual = match trigger {
        Some(t) => t,
        None => {
            let text_label = resolve_combobox_trigger_label(options, current, None)
                .unwrap_or("Select…")
                .to_owned();
            Select::new::<&str>(format!("{key}-value"), &[])
                .current(Some("_"))
                .current_label(Some(text_label))
                .placeholder("Select…")
                .label(label.clone())
                .appearance(SelectAppearance::Field)
                .trigger(k)
        }
    };
    let trigger_visual = trigger_visual.expanded(open).on_press(move |st: &mut S, tx: &mut Tx| {
        let state = toggle_access(st);
        if state.is_open() {
            state.close();
        } else {
            toggle_combobox(state, toggle_current.as_deref(), &toggle_key, tx);
        }
    });
    let trigger = anchor_trigger(
        rune_kit::headless::trigger_key(&key),
        Some(trigger_visual),
    );
    if open {
        let choose: Rc<dyn Fn(&mut S, &str, &mut Tx)> = Rc::new(on_choose);
        let sheet = mobile_combobox_sheet(
            &key,
            state,
            options,
            access.clone(),
            choose,
            current_owned.as_deref(),
            &label,
            &search_placeholder.into(),
            footer,
            k,
            bottom_pad,
        );
        layer.push(sheet);
    }
    trigger
}

#[allow(clippy::too_many_arguments)]
fn mobile_combobox_sheet<S: UsageTelemetryHost>(
    key: &str,
    state: &ComboboxState,
    options: &[ComboboxOption],
    access: Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut ComboboxState>,
    choose: Rc<dyn Fn(&mut S, &str, &mut Tx)>,
    current: Option<&str>,
    label: &str,
    search_placeholder: &str,
    footer: Option<El>,
    k: &Kit,
    bottom_pad: f32,
) -> El {
    let c = ds::c();
    let options: Rc<[ComboboxOption]> = Rc::from(options);
    let choices = filter_combobox_options(&options, &state.search().text);
    let active = state.active_index(&options, &choices);
    let active_id = active.map(|i| options[i].id.clone());
    let search_label = combobox_search_label(label, None);
    let edit_access = access.clone();
    let change_access = access.clone();
    let change_options = options.clone();
    let change_key = key.to_owned();
    let key_access = access.clone();
    let key_options = options.clone();
    let key_name = key.to_owned();
    let key_close = access.clone();
    let key_choose = choose.clone();
    let search = TextInput::new(state.search())
        .plain()
        .leading_icon(&icons::SEARCH)
        .height(36.0)
        .width(None)
        .placeholder(search_placeholder.to_owned())
        .label(search_label)
        .autofocus()
        .active_descendant(active_id.as_ref().map(|id| combobox_option_key(key, id)))
        .on_edit(move |st: &mut S| edit_access(st).search_mut())
        .on_change(move |st: &mut S, tx: &mut Tx| {
            let state = change_access(st);
            on_combobox_search_change(state, &change_options, &ComboboxFilter::BuiltIn, &change_key, tx);
        })
        .on_key(move |st: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let outcome = handle_combobox_search_key_with(
                key_access(st),
                &key_options,
                &ComboboxFilter::BuiltIn,
                &key_name,
                6,
                ev,
                tx,
                ComboboxSearchKeyConfig::default(),
            );
            match outcome {
                ComboboxSearchKeyOutcome::Ignored => false,
                ComboboxSearchKeyOutcome::Handled => true,
                ComboboxSearchKeyOutcome::RemoveLast(_) => true,
                ComboboxSearchKeyOutcome::Choose(id) => {
                    key_close(st).close();
                    key_choose(st, &id, tx);
                    true
                }
            }
        })
        .build(k)
        .key(format!("{key}-search"))
        .w_full();
    let mut rows: Vec<El> = Vec::new();
    for &orig in &choices {
        let opt = &options[orig];
        let id = opt.id.clone();
        let selected = current == Some(id.as_str());
        let highlighted = active == Some(orig);
        let row_key = combobox_option_key(key, &id);
        let mut item = row()
            .key(row_key)
            .role("option")
            .label(opt.label.clone())
            .a11y_selected(selected)
            .w_full()
            .min_w(0.0)
            .min_h(44.0)
            .px(10.0)
            .py(8.0)
            .gap(8.0)
            .radius(r::MD)
            .center_y()
            .fill(if highlighted {
                c.muted
            } else if selected {
                c.primary.alpha(0.06)
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.muted.alpha(0.60));
        if opt.disabled {
            item = item.disabled(true).opacity(0.5);
        } else {
            let press_access = access.clone();
            let press_choose = choose.clone();
            let press_id = id.clone();
            item = item.on_press(move |st: &mut S, tx: &mut Tx| {
                press_access(st).close();
                press_choose(st, &press_id, tx);
            });
        }
        let mut body = col().grow(1.0).min_w(0.0).gap(1.0).child(
            text(opt.label.clone())
                .font(ty::ui_row())
                .color(c.primary)
                .w_full()
                .truncate(),
        );
        if !opt.detail.is_empty() {
            body = body.child(
                text(opt.detail.clone())
                    .font(ty::caption())
                    .color(c.text_muted)
                    .w_full()
                    .truncate(),
            );
        }
        item = item.child(body);
        if selected {
            item = item.child(icon(&icons::CHECK, 16.0).color(c.primary));
        }
        rows.push(item);
    }
    if rows.is_empty() {
        rows.push(
            text(format!("No matching {}.", label.to_lowercase()))
                .key(format!("{key}-empty"))
                .w_full()
                .px(12.0)
                .py(18.0)
                .font(ty::body())
                .color(c.text_muted)
                .wrap(),
        );
    }
    let list = col()
        .key(format!("{key}-list"))
        .role("listbox")
        .label(label.to_owned())
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .max_h(SEARCH_SELECT_MAX_H)
        .shrink()
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .children(rows);
    let mut body = col()
        .key(format!("{key}-sheet-body"))
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .shrink()
        .gap(8.0)
        .child(search)
        .child(
            el().w_full()
                .h(1.0)
                .fill(c.border)
                .a11y_hidden(),
        )
        .child(list);
    if let Some(footer) = footer {
        body = body
            .child(el().w_full().h(1.0).fill(c.border).a11y_hidden())
            .child(col().key(format!("{key}-sheet-footer")).w_full().children([footer]));
    }
    let close_access = access.clone();
    components::overlay::bottom_sheet_with_body(
        key,
        label,
        bottom_pad,
        move |st: &mut S| close_access(st).close(),
        body,
    )
}

/// `inline_select` on a phone: same inline trigger and listbox semantics, with the options in a
/// bottom sheet instead of an anchored popover.
#[allow(clippy::too_many_arguments)]
pub fn inline_select_mobile<S: UsageTelemetryHost>(
    key: impl Into<String>,
    state: &SelectState,
    options: &[SelectOption],
    access: impl for<'a> Fn(&'a mut S) -> &'a mut SelectState + 'static,
    current: Option<&str>,
    label: impl Into<String>,
    placement: Placement,
    on_choose: impl Fn(&mut S, &str, &mut Tx) + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
    bottom_pad: f32,
) -> El {
    let key = key.into();
    let label = label.into();
    let open = state.is_open();
    let access: Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut SelectState> = Rc::new(access);
    let toggle_access = access.clone();
    let trigger = Select::options(key.clone(), options)
        .appearance(SelectAppearance::Inline)
        .label(label.clone())
        .current(current)
        .placement(placement)
        .trigger(k)
        .has_popup(HasPopup::Listbox)
        .expanded(open)
        .on_press(move |st: &mut S, _tx: &mut Tx| {
            toggle_access(st).toggle();
        });
    if open {
        let close_access = access.clone();
        let choose: Rc<dyn Fn(&mut S, &str, &mut Tx)> = Rc::new(on_choose);
        layer.push(choice_sheet(
            &key,
            &label,
            bottom_pad,
            options,
            current,
            move |st: &mut S| close_access(st).close(),
            move |st: &mut S, id: &str, tx: &mut Tx| choose(st, id, tx),
        ));
    }
    trigger
}

/// `host_picker` on a phone: the same host choices through the mobile bottom-sheet select.
#[allow(clippy::too_many_arguments)]
pub fn host_picker_mobile(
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
    bottom_pad: f32,
) -> Option<El> {
    use crate::state::hosts::{THIS_HOST, host_from_value};
    let options = s.host_options(list, scope.selected());
    if options.is_empty() {
        return None;
    }
    let picker_access = access.clone();
    Some(inline_select_mobile(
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
        bottom_pad,
    ))
}

/// Mobile composer `@` / `/` menu: a non-modal bottom drawer that keeps focus and typing in the
/// composer, keeps the same rows and keyboard contract, and dismisses on outside press/Escape.
#[allow(clippy::too_many_arguments)]
pub fn mention_popup_mobile<S: UsageTelemetryHost>(
    key: impl Into<String>,
    open: bool,
    items: Vec<PopupItem>,
    active: Option<usize>,
    empty: impl Into<String>,
    title: &str,
    bottom_pad: f32,
    on_active: impl Fn(&mut S, usize) + 'static,
    on_choose: impl Fn(&mut S, &str, &mut Tx) + 'static,
    on_close: impl Fn(&mut S) + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if !open {
        return;
    }
    let c = ds::c();
    let key = key.into();
    let list = PopupList::new(key.clone(), "")
        .label(title.to_owned())
        .max_height(MENTION_MAX_H)
        .padding(4.0)
        .row_radius(r::MD)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .items(items)
        .active(active)
        .empty_message(empty)
        .on_active(on_active)
        .on_choose(on_choose)
        .build_list(k);
    let body = col()
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .shrink()
        .child(list);
    layer.push(components::overlay::bottom_sheet_passive(
        &key, title, bottom_pad, on_close, body,
    ));
}
