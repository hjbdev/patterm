//! The panels pinned beside an agent's conversation (`PinnedZone.vue`, `PinnedTile.vue`):
//! tiles that drag by their header, tabs and chips that drag into tiles of their own, and
//! gaps that resize. `state::tiling` lays them out.

use rune::{
    Color, Cursor, Cx, Drag, El, Icon, Orientation, ScrollSpec, TextStyle, Transition, Tx, col, el,
    icon, row, text,
};
use rune_kit::Kit;

use crate::ds::{self, icons, r, sz, ty};
use crate::motion;
use crate::state::AppState;
use crate::state::tiling::{
    COLUMN_WIDTH, DragSource, DropTarget, GAP, Gutter, PinKind, Rect, Tile, Workspace,
    pinned_terminal_key, rect_of, tile_key,
};

const HEADER_H: f32 = 40.0;
/// The gap around a full-screen tile.
const MAXIMISED_INSET: f32 = 24.0;

/// Records the room the conversation and its panels share, which the layout is computed from.
pub(super) fn measure(s: &AppState, cx: &Cx<AppState>) {
    let (w, h) = cx.window_size();
    let [top, right, bottom, left] = cx.safe_area();
    let bottom = bottom.max(cx.keyboard_inset());
    let sidebar = if s.shell.sidebar_collapsed {
        0.0
    } else {
        s.shown_sidebar_width(w)
    };
    let context = if s.context.sidebar_open {
        sz::SIDEBAR_W
    } else {
        0.0
    };
    let x = left + sz::RAIL_W + sidebar;
    s.pins.area.set(Workspace {
        x,
        y: top + GAP,
        w: (w - right - context - GAP - x).max(0.0),
        h: (h - top - bottom - 2.0 * GAP).max(0.0),
    });
}

fn title(s: &AppState, kind: &PinKind) -> String {
    match kind {
        PinKind::Browser => "Browser",
        PinKind::Servers => "Servers",
        PinKind::Agents => "Agents",
        PinKind::Todos => "Todos",
        PinKind::Scratchpads => "Scratchpads",
        PinKind::Worktrees => "Worktrees",
        PinKind::Links => "Links",
        PinKind::Secrets => "Secrets",
        PinKind::Terminal(pty) => s
            .processes
            .iter()
            .find(|p| p.pty_process_id == *pty)
            .map_or("Terminal", |p| p.name.as_str()),
    }
    .to_owned()
}

fn glyph(kind: &PinKind) -> &'static Icon {
    match kind {
        PinKind::Browser => &icons::GLOBE,
        PinKind::Servers => &icons::MONITOR_PLAY,
        PinKind::Agents => &icons::WORKFLOW,
        PinKind::Todos => &icons::LIST_TODO,
        PinKind::Scratchpads => &icons::NOTEBOOK_PEN,
        PinKind::Worktrees => &icons::FOLDER_GIT_2,
        PinKind::Links => &icons::LINK_2,
        PinKind::Secrets => &icons::KEY_ROUND,
        PinKind::Terminal(_) => &icons::SQUARE_TERMINAL,
    }
}

/// Lets a chip or a drawer tab be dragged into the zone, where there is room for one.
pub(super) fn draggable(s: &AppState, el: El, kind: PinKind) -> El {
    if !s.pins_available() {
        return el;
    }
    let source = s.chip_drag_source(kind);
    el.on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| {
        st.drag_pin(source.clone(), d, tx);
    })
}

/// A drag bar in a gap: a short line that shows on hover and while dragging.
fn gutter(key: String, label: &str, column: bool, active: bool) -> El {
    let line = Color::WHITE.alpha(if active { 0.45 } else { 0.0 });
    let hover = Color::WHITE.alpha(if active { 0.45 } else { 0.20 });
    let (w, h) = if column { (3.0, 40.0) } else { (40.0, 3.0) };
    row()
        .key(key)
        .role("separator")
        .orientation(if column {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        })
        .label(label.to_owned())
        .hover_group()
        .center()
        .cursor(if column {
            Cursor::ResizeColumn
        } else {
            Cursor::ResizeRow
        })
        .child(el().w(w).h(h).radius(r::FULL).fill(line).group_fill(hover).a11y_hidden())
}

/// The gap between the conversation and the zone, which sets the zone's width.
pub(super) fn zone_gutter(s: &AppState) -> El {
    let [width, min, max] = s.pins.zone_range();
    let columns = s.pins.columns.len().max(1);
    gutter(
        "pins-resize".into(),
        "Resize pinned panels",
        true,
        s.pins.zone_resizing,
    )
    .focusable(true)
    .range_value(f64::from(width), f64::from(min), f64::from(max))
    .w(GAP)
    .h_full()
    .on_drag(|st: &mut AppState, d: &mut Drag, tx: &mut Tx| st.drag_gutter(None, d, tx))
    .on_double_press(move |st: &mut AppState| st.set_zone_width(COLUMN_WIDTH * columns as f32))
    .on_step(move |st: &mut AppState, steps: i32, _: &mut Tx| {
        st.set_zone_width(width + steps as f32 * 24.0);
    })
    .on_step_limit(move |st: &mut AppState, to_max: bool, _: &mut Tx| {
        st.set_zone_width(if to_max { max } else { min });
    })
}

/// The tiles themselves. A full-screen one goes to `layer` instead, over the whole window.
pub(super) fn zone(s: &AppState, k: &Kit, cx: &Cx<AppState>, layer: &mut Vec<El>) -> El {
    let touch = cx.touch_controls();
    let (rects, gutters) = s.pins.geometry();
    let shown = s.pins.shown();
    let floating = s.pins.floating();
    let lifted = match &floating {
        Some((DragSource::Tile(id), rect)) => Some((id.as_str(), *rect)),
        _ => None,
    };
    let mut raised = None;
    let mut tiles = Vec::new();
    for tile in s.pins.tiles() {
        if let Some((_, rect)) = lifted.filter(|(id, _)| *id == tile.id) {
            raised = Some(
                place(view(s, k, tile, tile, Look::Lifted, touch, layer), rect).instant_changes(),
            );
            continue;
        }
        let Some(rect) = rect_of(&rects, &tile.id) else {
            continue;
        };
        if s.pins.maximised.as_deref() == Some(tile.id.as_str()) {
            maximised(s, k, cx, tile, layer);
            continue;
        }
        // A group a tab is dragged from shows the panel it has left.
        let left = shown.iter().flat_map(|c| &c.tiles).find(|t| t.id == tile.id).unwrap_or(tile);
        tiles.push(place(view(s, k, tile, left, Look::Tiled, touch, layer), rect));
    }
    let ghost = floating.as_ref().and_then(|(source, rect)| match source {
        DragSource::Tile(_) => None,
        DragSource::Tab(_, kind) | DragSource::Chip(kind) => Some(ghost(s, kind, *rect)),
    });
    let gaps = gutters.into_iter().filter(|_| floating.is_none()).map(|(gap, rect)| {
        let active = s.pins.resizing.as_ref() == Some(&gap);
        let bar = match &gap {
            Gutter::Column(id) => gutter(format!("pins-gap-{id}"), "Resize columns", true, active),
            Gutter::Row(id) => gutter(format!("pins-gap-{id}"), "Resize panels", false, active),
        };
        place(bar, rect).on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            st.drag_gutter(Some(&gap), d, tx);
        })
    });
    el().key("pins-zone")
        .role("region")
        .label("Pinned panels")
        .w(s.pins.zone_width())
        .h_full()
        .children(tiles)
        .children(gaps)
        .children(raised)
        .children(ghost)
}

fn place(el: El, rect: Rect) -> El {
    el.pin(Some(rect.x), Some(rect.y), None, None).w(rect.w).h(rect.h)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Tiled,
    /// Following the pointer. Its panel stays out until it lands, so a terminal isn't resized
    /// on the way.
    Lifted,
    Maximised,
}

/// A tile over the whole window. Its panel's own popovers open above it.
fn maximised(s: &AppState, k: &Kit, cx: &Cx<AppState>, tile: &Tile, layer: &mut Vec<El>) {
    let [top, right, bottom, left] = cx.safe_area().map(|inset| inset + MAXIMISED_INSET);
    let id = tile.id.clone();
    let close = move |st: &mut AppState, tx: &mut Tx| {
        tx.animated();
        st.toggle_pin_maximised(&id);
        st.focus_pin_element(tx);
    };
    let mut popovers = Vec::new();
    let panel = view(s, k, tile, tile, Look::Maximised, cx.touch_controls(), &mut popovers)
        .role("dialog")
        .pin(Some(left), Some(top), Some(right), Some(bottom));
    layer.push(
        motion::apply_backdrop(el())
            .key("pins-maximised")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(Color::BLACK.alpha(0.70))
            .on_escape(close.clone())
            .child(
                el().key("pins-maximised-scrim")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .on_press(close),
            )
            .child(panel),
    );
    layer.append(&mut popovers);
}

/// One tile. `shown` is the same tile without a tab that is being dragged out of it.
fn view(
    s: &AppState,
    k: &Kit,
    tile: &Tile,
    shown: &Tile,
    look: Look,
    touch: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let focused = s.pins.focus.as_deref() == Some(tile.id.as_str());
    let lifted = look == Look::Lifted;
    let joining = matches!(
        s.pins.drag.as_ref().and_then(|d| d.target.as_ref()),
        Some(DropTarget::Join(id)) if *id == tile.id
    );
    let id = tile.id.clone();
    let border = el()
        .key("pin-border")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(r::XL)
        .border(1.0, edge(focused || lifted))
        .inert()
        .a11y_hidden();
    let mut card = col()
        .key(tile_key(&tile.id))
        .role("region")
        .label(format!("Pinned: {}", title(s, &shown.active)))
        .focusable(true)
        .hover_group()
        .radius(r::XL)
        .clip_corners([r::XL; 4])
        .fill(c.surface)
        .transition(Transition::scale(0.96).combined(Transition::opacity()))
        .transition_motion(motion::POPOVER_ENTER, motion::popover_exit())
        .on_hover_change(move |st: &mut AppState, inside: bool, tx: &mut Tx| {
            if !(inside && st.hover_pin(Some(&id), tx.clock())) {
                tx.live_only();
            }
        })
        .child(header(s, tile, shown, look));
    if lifted {
        card = card.shadow(12.0, 32.0, Color::BLACK.alpha(0.70));
    } else {
        card = card.child(
            col()
                .key(format!("pin-body-{}", shown.active.name()))
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(panel(s, k, &shown.active, touch, layer)),
        );
    }
    card.children(joining.then(|| {
        row()
            .key("pin-join")
            .pin(Some(8.0), Some(HEADER_H + 8.0), Some(8.0), Some(8.0))
            .center()
            .radius(r::LG)
            .fill(Color::WHITE.alpha(0.08))
            .border(1.0, Color::WHITE.alpha(0.30))
            .inert()
            .child(
                text("Add as a tab")
                    .font(ty::compact_125())
                    .color(c.primary)
                    .fill(c.popover)
                    .radius(r::MD)
                    .px(10.0)
                    .py(4.0),
            )
    }))
    .children((s.pins.flash.as_deref() == Some(tile.id.as_str())).then(|| {
        motion::apply_backdrop(el())
            .key("pin-flash")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(r::XL)
            .fill(Color::WHITE.alpha(0.05))
            .border(2.0, Color::WHITE.alpha(0.55))
            .inert()
            .a11y_hidden()
    }))
    .child(border)
}

/// The hairline of a tile, or of the conversation beside one: lighter with focus.
pub(super) fn edge(focused: bool) -> Color {
    if focused {
        Color::WHITE.alpha(0.30)
    } else {
        ds::c().border_shell
    }
}

fn header(s: &AppState, tile: &Tile, shown: &Tile, look: Look) -> El {
    let c = ds::c();
    let title_text = |label: String| {
        text(label)
            .font(TextStyle::new(13.0, 500.0).lh(20.0))
            .color(c.primary)
            .shrink()
            .min_w(0.0)
            .truncate()
    };
    let id = tile.id.clone();
    let mut bar = row()
        .key("pin-header")
        .w_full()
        .min_w(0.0)
        .h(HEADER_H)
        .pl(8.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], Color::WHITE.alpha(0.04))
        .on_double_press(move |st: &mut AppState, tx: &mut Tx| {
            st.toggle_pin_maximised(&id);
            st.focus_pin_element(tx);
        });
    if look != Look::Maximised {
        let id = tile.id.clone();
        bar = bar
            .cursor(if look == Look::Lifted {
                Cursor::Grabbing
            } else {
                Cursor::Grab
            })
            .on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| {
                st.drag_pin(DragSource::Tile(id.clone()), d, tx);
            });
    }
    bar = if let [kind] = tile.tabs.as_slice() {
        bar.child(icon(glyph(kind), 14.0).color(c.text_muted).ml(4.0))
            .child(title_text(title(s, kind)).ml(2.0))
    } else {
        bar.child(
            row()
                .key("pin-tabs")
                .role("tablist")
                .min_w(0.0)
                .shrink()
                .gap(2.0)
                .center_y()
                .scroll_x()
                .children(tile.tabs.iter().map(|kind| tab(s, tile, shown, kind, look))),
        )
    };
    let id = tile.id.clone();
    let full = look == Look::Maximised;
    let active = shown.active.clone();
    bar.child(el().grow(1.0).min_w(0.0)).child(
        row()
            .key("pin-actions")
            .center_y()
            .group_opacity(if full { 1.0 } else { 0.0 }, 1.0)
            .child(
                action(
                    "pin-maximise",
                    if full {
                        &icons::MINIMIZE_2
                    } else {
                        &icons::MAXIMIZE_2
                    },
                    if full {
                        "Exit full screen  Alt+F"
                    } else {
                        "Full screen  Alt+F"
                    },
                )
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    st.toggle_pin_maximised(&id);
                    st.focus_pin_element(tx);
                }),
            )
            .child(
                action("pin-unpin", &icons::PIN_OFF, "Unpin  Alt+Q")
                    .on_press(move |st: &mut AppState| st.unpin(&active)),
            ),
    )
}

fn action(key: &'static str, glyph: &'static Icon, help: &'static str) -> El {
    let c = ds::c();
    let label = help.split("  ").next().unwrap_or(help);
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .focusable(true)
        .w(28.0)
        .h(28.0)
        .radius(r::MD)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.chip_bg)
        .child(icon(glyph, 14.0).color(c.text_muted))
}

/// One tab of a group. Dragging it takes its panel out; it stays here, faded, until it lands.
fn tab(s: &AppState, tile: &Tile, shown: &Tile, kind: &PinKind, look: Look) -> El {
    let c = ds::c();
    let selected = shown.active == *kind;
    let label = title(s, kind);
    let (id, activate) = (tile.id.clone(), kind.clone());
    let (middle, close) = (kind.clone(), kind.clone());
    let mut tab = row()
        .key(format!("pin-tab-{}", kind.name()))
        .role("tab")
        .label(label.clone())
        .checked(selected)
        .focusable(true)
        .hover_group()
        .h(28.0)
        .max_w(200.0)
        .pl(8.0)
        .pr(4.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(if selected {
            Color::WHITE.alpha(0.08)
        } else {
            Color::TRANSPARENT
        })
        .opacity(if shown.tabs.contains(kind) { 1.0 } else { 0.3 })
        .on_press(move |st: &mut AppState, tx: &mut Tx| {
            st.show_pin_tab(&id, activate.clone());
            st.focus_pin_element(tx);
        })
        .on_middle_press(move |st: &mut AppState| st.unpin(&middle));
    if look != Look::Maximised {
        let source = DragSource::Tab(tile.id.clone(), kind.clone());
        tab = tab.on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            st.drag_pin(source.clone(), d, tx);
        });
    }
    let colour = if selected { c.primary } else { c.text_muted };
    tab.child(icon(glyph(kind), 14.0).color(colour).group_color(c.primary))
        .child(
            text(label.clone())
                .font(ty::compact_125())
                .color(colour)
                .group_color(c.primary)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(
            row()
                .key(format!("pin-tab-close-{}", kind.name()))
                .role("button")
                .label(format!("Unpin {label}"))
                .w(20.0)
                .h(20.0)
                .radius(r::BASE)
                .center()
                .group_opacity(0.0, 1.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(c.chip_hover)
                .on_press(move |st: &mut AppState| st.unpin(&close))
                .child(icon(&icons::CLOSE, 12.0).color(c.text_muted)),
        )
}

/// A tab or chip on its way to a tile of its own.
fn ghost(s: &AppState, kind: &PinKind, rect: Rect) -> El {
    let c = ds::c();
    place(col(), rect)
        .key("pins-ghost")
        .instant_changes()
        .inert()
        .radius(r::XL)
        .fill(c.surface)
        .border(1.0, Color::WHITE.alpha(0.20))
        .shadow(12.0, 32.0, Color::BLACK.alpha(0.70))
        .child(
            row()
                .h(HEADER_H)
                .px(12.0)
                .gap(6.0)
                .center_y()
                .child(icon(glyph(kind), 14.0).color(c.text_muted))
                .child(
                    text(title(s, kind))
                        .font(TextStyle::new(13.0, 500.0).lh(20.0))
                        .color(c.primary)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
}

fn panel(s: &AppState, k: &Kit, kind: &PinKind, touch: bool, layer: &mut Vec<El>) -> El {
    match kind {
        PinKind::Browser => {
            super::browser::panel(s, k, false, touch, false, layer).grow(1.0).w_full()
        }
        PinKind::Terminal(pty) => terminal(s, k, pty),
        _ => list(s, kind),
    }
}

fn terminal(s: &AppState, k: &Kit, pty: &str) -> El {
    let look = s.terminal_look(Some(pty));
    let away = s.away_terminal_host(pty);
    let shared = away.is_none() && look.is_some_and(|look| look.shared);
    let searching = look.is_some_and(|look| look.terminal.ui.search.open);
    col()
        .key("pin-terminal")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .children(away.map(super::terminal::away_notice))
        .children(shared.then(|| super::terminal::shared_banner(Some(pty), k)))
        .children(searching.then(|| super::terminal::search_bar(s, Some(pty), k)))
        .child(super::terminal::canvas(
            s,
            &pinned_terminal_key(pty),
            Some(pty),
            false,
            false,
        ))
}

fn list(s: &AppState, kind: &PinKind) -> El {
    let c = ds::c();
    let rows = s.active_session().map(|sess| super::conversation::pinned_rows(s, sess, kind));
    let rows = rows.unwrap_or_default();
    let empty = rows.is_empty().then(|| {
        text(format!("No {} yet.", title(s, kind).to_lowercase()))
            .font(ty::compact())
            .color(c.text_muted)
            .px(8.0)
            .py(6.0)
    });
    col()
        .key("pin-list")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(6.0)
        .py(6.0)
        .gap(1.0)
        .scroll(ScrollSpec::default())
        .children(rows)
        .children(empty)
}
