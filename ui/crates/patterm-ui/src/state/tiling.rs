//! Panels pinned beside an agent's conversation, laid out as a tiling window manager would:
//! columns of tiles, each tile a group of one or more tabs (`lib/tiling.ts`,
//! `usePinnedPanels.ts`). Unlike Vue, a project's terminals tile too, each as its own panel.
//!
//! The layout is computed here, so tiles sit at absolute positions and glide between them.
//! Each agent keeps its own, on this device.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};

use rune::{Drag, KeyEvent, Phase, PhysicalKeyCode as Code, Tx};
use serde_json::{Value, json};

use super::palette::ContextPopover;
use super::{AppState, ConnState, Tab, uuid};

pub const GAP: f32 = 8.0;
pub const MAX_COLUMNS: usize = 3;
/// The conversation keeps this much beside the panels, which take at least [`ZONE_MIN`];
/// narrower than both, pins wait until there is room.
pub const CONVERSATION_MIN: f32 = 440.0;
pub const ZONE_MIN: f32 = 280.0;
pub const TILE_MIN_W: f32 = 200.0;
pub const TILE_MIN_H: f32 = 100.0;
const DEFAULT_WIDTH: f32 = 480.0;
/// A new column asks for this much of the zone, as far as there's room.
pub const COLUMN_WIDTH: f32 = 320.0;
/// Alt with + and − resizes by this much, as Hyprland's `resizeactive` does.
const STEP: f32 = 40.0;
/// A press becomes a drag once the pointer has moved this far.
const DRAG_SLOP: f32 = 5.0;
/// Holds the message field, which takes focus through it.
const COMPOSER_INPUT: &str = "conv-composer-input-wrap";
/// The most a lifted tile measures while it follows the pointer.
const LIFT: [f32; 2] = [340.0, 240.0];
/// The size of a tab or chip on its way to a tile of its own.
const GHOST: [f32; 2] = [280.0, 180.0];
/// How long tiles gliding under a still pointer don't take focus from a key that moved it.
const KEYS_HOLD_S: f64 = 0.5;
const FLASH_S: f64 = 0.7;
const MAX_SAVED: usize = 60;

/// Something that can be pinned.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PinKind {
    Browser,
    Servers,
    Agents,
    Todos,
    Scratchpads,
    Worktrees,
    Links,
    Secrets,
    /// One of the project's terminals, by its PTY.
    Terminal(String),
}

impl PinKind {
    /// How a saved layout and element keys name it.
    pub fn name(&self) -> String {
        match self {
            Self::Browser => "browser".into(),
            Self::Servers => "servers".into(),
            Self::Agents => "agents".into(),
            Self::Todos => "todos".into(),
            Self::Scratchpads => "scratchpads".into(),
            Self::Worktrees => "worktrees".into(),
            Self::Links => "links".into(),
            Self::Secrets => "secrets".into(),
            Self::Terminal(pty) => format!("terminal:{pty}"),
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "browser" => Self::Browser,
            "servers" => Self::Servers,
            "agents" => Self::Agents,
            "todos" => Self::Todos,
            "scratchpads" => Self::Scratchpads,
            "worktrees" => Self::Worktrees,
            "links" => Self::Links,
            "secrets" => Self::Secrets,
            _ => {
                Self::Terminal(name.strip_prefix("terminal:").filter(|pty| !pty.is_empty())?.into())
            }
        })
    }

    /// The panel that shows a chip's list, if it has one.
    pub fn of_popover(which: ContextPopover) -> Option<Self> {
        Some(match which {
            ContextPopover::Worktrees => Self::Worktrees,
            ContextPopover::Links => Self::Links,
            ContextPopover::Servers => Self::Servers,
            ContextPopover::Agents => Self::Agents,
            ContextPopover::Todos => Self::Todos,
            ContextPopover::Scratchpads => Self::Scratchpads,
            ContextPopover::Secrets => Self::Secrets,
            ContextPopover::Add => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub id: String,
    /// Never empty.
    pub tabs: Vec<PinKind>,
    pub active: PinKind,
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub id: String,
    pub tiles: Vec<Tile>,
    pub weight: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Where a drag would land, by id so it survives the source leaving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropTarget {
    Join(String),
    Insert {
        column: String,
        before: Option<String>,
    },
    Column {
        before: Option<String>,
    },
}

/// The gap between two columns, or two tiles of one, that a drag resizes. Each names the one
/// before the gap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gutter {
    Column(String),
    Row(String),
}

impl Tile {
    fn new(kind: PinKind) -> Self {
        Self {
            id: format!("tile-{}", uuid::new_v4()),
            active: kind.clone(),
            tabs: vec![kind],
            weight: 1.0,
        }
    }
}

impl Column {
    fn new(tile: Tile, weight: f32) -> Self {
        Self {
            id: format!("column-{}", uuid::new_v4()),
            tiles: vec![tile],
            weight,
        }
    }
}

/// The narrowest zone that holds `count` columns, and how many columns fit in a width.
fn zone_min_width(count: usize) -> f32 {
    ZONE_MIN.max(count as f32 * TILE_MIN_W + GAP * count.saturating_sub(1) as f32)
}
fn columns_that_fit(width: f32) -> usize {
    (((width + GAP) / (TILE_MIN_W + GAP)).floor().max(1.0) as usize).min(MAX_COLUMNS)
}

fn average(weights: impl Iterator<Item = f32>) -> f32 {
    let (sum, count) = weights.fold((0.0, 0), |(sum, count), w| (sum + w, count + 1));
    if count == 0 { 1.0 } else { sum / count as f32 }
}

pub type Rects = Vec<(String, Rect)>;

pub fn rect_of(rects: &Rects, id: &str) -> Option<Rect> {
    rects.iter().find(|(tile, _)| tile == id).map(|(_, rect)| *rect)
}

/// Every tile's place in a zone of `size`, and the gaps between them.
pub fn layout(columns: &[Column], [width, height]: [f32; 2]) -> (Rects, Vec<(Gutter, Rect)>) {
    let mut rects = Vec::new();
    let mut gutters = Vec::new();
    let total: f32 = columns.iter().map(|c| c.weight).sum();
    let usable = (width - GAP * columns.len().saturating_sub(1) as f32).max(0.0);
    let mut x = 0.0;
    for (ci, column) in columns.iter().enumerate() {
        let w = usable * column.weight / total;
        let rows: f32 = column.tiles.iter().map(|t| t.weight).sum();
        let tall = (height - GAP * column.tiles.len().saturating_sub(1) as f32).max(0.0);
        let mut y = 0.0;
        for (ti, tile) in column.tiles.iter().enumerate() {
            let h = tall * tile.weight / rows;
            rects.push((tile.id.clone(), Rect { x, y, w, h }));
            if ti + 1 < column.tiles.len() {
                let gap = Rect {
                    x,
                    y: y + h,
                    w,
                    h: GAP,
                };
                gutters.push((Gutter::Row(tile.id.clone()), gap));
            }
            y += h + GAP;
        }
        if ci + 1 < columns.len() {
            let gap = Rect {
                x: x + w,
                y: 0.0,
                w: GAP,
                h: height,
            };
            gutters.push((Gutter::Column(column.id.clone()), gap));
        }
        x += w + GAP;
    }
    (rects, gutters)
}

/// A tile's column and its place in it.
fn find(columns: &[Column], tile: &str) -> Option<(usize, usize)> {
    columns
        .iter()
        .enumerate()
        .find_map(|(ci, column)| column.tiles.iter().position(|t| t.id == tile).map(|ti| (ci, ti)))
}

fn tiles(columns: &[Column]) -> impl Iterator<Item = &Tile> {
    columns.iter().flat_map(|c| &c.tiles)
}

fn with_kind<'a>(columns: &'a [Column], kind: &PinKind) -> Option<&'a Tile> {
    tiles(columns).find(|t| t.tabs.contains(kind))
}

fn tile_mut<'a>(columns: &'a mut [Column], id: &str) -> Option<&'a mut Tile> {
    columns.iter_mut().flat_map(|c| &mut c.tiles).find(|t| t.id == id)
}

fn take_tile(columns: &mut Vec<Column>, id: &str) -> Option<Tile> {
    let (ci, ti) = find(columns, id)?;
    let tile = columns[ci].tiles.remove(ti);
    columns.retain(|c| !c.tiles.is_empty());
    Some(tile)
}

/// Takes a tab out of its tile, and the tile with it if that was its last.
fn remove_tab(columns: &mut Vec<Column>, id: &str, kind: &PinKind) {
    let Some(tile) = tile_mut(columns, id) else {
        return;
    };
    let Some(at) = tile.tabs.iter().position(|k| k == kind) else {
        return;
    };
    tile.tabs.remove(at);
    if tile.tabs.is_empty() {
        take_tile(columns, id);
    } else if tile.active == *kind {
        tile.active = tile.tabs[at.saturating_sub(1)].clone();
    }
}

/// Puts a tile where a target says: into a group, into a column, or as a new column, which
/// also takes a tile whose target has gone. Returns the tile it ended up in.
fn place(columns: &mut Vec<Column>, target: &DropTarget, mut tile: Tile) -> String {
    match target {
        DropTarget::Join(into) => {
            if let Some(into) = tile_mut(columns, into) {
                for kind in tile.tabs {
                    if !into.tabs.contains(&kind) {
                        into.tabs.push(kind);
                    }
                }
                into.active = tile.active;
                return into.id.clone();
            }
        }
        DropTarget::Insert { column, before } => {
            if let Some(column) = columns.iter_mut().find(|c| c.id == *column) {
                let at = before
                    .as_ref()
                    .and_then(|id| column.tiles.iter().position(|t| t.id == *id))
                    .unwrap_or(column.tiles.len());
                tile.weight = average(column.tiles.iter().map(|t| t.weight));
                let id = tile.id.clone();
                column.tiles.insert(at, tile);
                return id;
            }
        }
        DropTarget::Column { .. } => {}
    }
    let before = match target {
        DropTarget::Column { before } => before.as_ref(),
        _ => None,
    };
    let at = before
        .and_then(|id| columns.iter().position(|c| c.id == *id))
        .unwrap_or(columns.len());
    tile.weight = 1.0;
    let id = tile.id.clone();
    let weight = average(columns.iter().map(|c| c.weight));
    columns.insert(at, Column::new(tile, weight));
    id
}

/// Where a drop would land, by what the pointer is over in a layout that holds still while
/// dragging. A tile's edges open a column beside it while there's room, its middle takes the
/// drop as a tab, and its top and bottom put it above or below. In a gap the current target
/// holds.
fn hit_test(
    columns: &[Column],
    [x, y]: [f32; 2],
    current: Option<&DropTarget>,
    size: [f32; 2],
    max_columns: usize,
) -> Option<DropTarget> {
    if x < 0.0 || y < 0.0 || x > size[0] || y > size[1] {
        return None;
    }
    if columns.is_empty() {
        return Some(DropTarget::Column { before: None });
    }
    let (rects, _) = layout(columns, size);
    let room = columns.len() < max_columns;
    for (id, r) in &rects {
        if x < r.x || x > r.x + r.w || y < r.y || y > r.y + r.h {
            continue;
        }
        let (ci, ti) = find(columns, id)?;
        let (rx, ry) = ((x - r.x) / r.w.max(1.0), (y - r.y) / r.h.max(1.0));
        return Some(if room && rx < 0.22 {
            DropTarget::Column {
                before: Some(columns[ci].id.clone()),
            }
        } else if room && rx > 0.78 {
            DropTarget::Column {
                before: columns.get(ci + 1).map(|c| c.id.clone()),
            }
        } else if (0.22..=0.78).contains(&rx) && (0.3..=0.7).contains(&ry) {
            DropTarget::Join(id.clone())
        } else {
            DropTarget::Insert {
                column: columns[ci].id.clone(),
                before: if ry < 0.5 {
                    Some(id.clone())
                } else {
                    columns[ci].tiles.get(ti + 1).map(|t| t.id.clone())
                },
            }
        });
    }
    current.cloned()
}

/// The nearest tile in a direction, by geometry, as a tiler finds it.
fn neighbour(rects: &Rects, from: &str, direction: Direction) -> Option<String> {
    let a = rect_of(rects, from)?;
    rects
        .iter()
        .filter(|(id, _)| id != from)
        .filter_map(|(id, b)| {
            let ahead = match direction {
                Direction::Right => b.x - (a.x + a.w),
                Direction::Left => a.x - (b.x + b.w),
                Direction::Down => b.y - (a.y + a.h),
                Direction::Up => a.y - (b.y + b.h),
            };
            let across = match direction {
                Direction::Left | Direction::Right => (b.y + b.h / 2.0) - (a.y + a.h / 2.0),
                Direction::Up | Direction::Down => (b.x + b.w / 2.0) - (a.x + a.w / 2.0),
            };
            (ahead >= -1.0).then(|| (id, ahead + across.abs() * 0.6))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id.clone())
}

fn any_neighbour(rects: &Rects, from: &str) -> Option<String> {
    [
        Direction::Up,
        Direction::Down,
        Direction::Left,
        Direction::Right,
    ]
    .into_iter()
    .find_map(|direction| neighbour(rects, from, direction))
}

/// Moves a tile one step: within its column, or into the next column over, opening a new
/// column at the edge while there's room.
fn shift(columns: &mut Vec<Column>, id: &str, direction: Direction, max_columns: usize) {
    let Some((ci, ti)) = find(columns, id) else {
        return;
    };
    let count = columns[ci].tiles.len();
    let target = match direction {
        Direction::Up if ti > 0 => return columns[ci].tiles.swap(ti, ti - 1),
        Direction::Down if ti + 1 < count => return columns[ci].tiles.swap(ti, ti + 1),
        Direction::Up | Direction::Down => return,
        Direction::Left | Direction::Right => {
            let left = direction == Direction::Left;
            let beside = if left {
                ci.checked_sub(1)
            } else {
                Some(ci + 1)
            };
            if let Some(beside) = beside.and_then(|at| columns.get(at)) {
                let slots = (beside.tiles.len() + 1) as f32;
                let at = (ti as f32 / count as f32 * slots).round() as usize;
                DropTarget::Insert {
                    column: beside.id.clone(),
                    before: beside.tiles.get(at).map(|t| t.id.clone()),
                }
            } else if count == 1 || columns.len() >= max_columns {
                return;
            } else {
                DropTarget::Column {
                    before: left.then(|| columns[ci].id.clone()),
                }
            }
        }
    };
    if let Some(tile) = take_tile(columns, id) {
        place(columns, &target, tile);
    }
}

/// The weight that makes one of several boxes `target` points long, the rest keeping theirs.
fn weight_for(target: f32, usable: f32, min: f32, others: usize, rest: f32) -> f32 {
    let most = (usable - min * others as f32).max(min);
    let target = target.clamp(min, most);
    target * rest / (usable - target).max(1.0)
}

/// Grows or shrinks one tile along an axis, taking the room from its neighbours in proportion.
fn resize_tile(columns: &mut [Column], id: &str, across: bool, delta: f32, size: [f32; 2]) {
    let Some((ci, ti)) = find(columns, id) else {
        return;
    };
    let Some(rect) = rect_of(&layout(columns, size).0, id) else {
        return;
    };
    if across {
        let others = columns.len() - 1;
        if others == 0 {
            return;
        }
        let rest = columns.iter().map(|c| c.weight).sum::<f32>() - columns[ci].weight;
        let usable = size[0] - GAP * others as f32;
        columns[ci].weight = weight_for(rect.w + delta, usable, TILE_MIN_W, others, rest);
    } else {
        let rows = &mut columns[ci].tiles;
        let others = rows.len() - 1;
        if others == 0 {
            return;
        }
        let rest = rows.iter().map(|t| t.weight).sum::<f32>() - rows[ti].weight;
        let usable = size[1] - GAP * others as f32;
        rows[ti].weight = weight_for(rect.h + delta, usable, TILE_MIN_H, others, rest);
    }
}

fn save_columns(columns: &[Column]) -> Value {
    let tile = |t: &Tile| {
        let tabs: Vec<String> = t.tabs.iter().map(PinKind::name).collect();
        json!({ "id": t.id, "tabs": tabs, "active": t.active.name(), "weight": t.weight })
    };
    columns
        .iter()
        .map(|c| {
            let tiles: Vec<Value> = c.tiles.iter().map(tile).collect();
            json!({ "id": c.id, "tiles": tiles, "weight": c.weight })
        })
        .collect()
}

/// A saved layout, checked before use, since it may come from another build.
fn restore_columns(value: &Value) -> Vec<Column> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let weight = |value: &Value| {
        let weight = value["weight"].as_f64().unwrap_or(1.0) as f32;
        if weight.is_finite() && weight > 0.0 {
            weight
        } else {
            1.0
        }
    };
    let mut seen = HashSet::new();
    let mut columns = Vec::new();
    for column in list(value) {
        let mut rows = Vec::new();
        for tile in list(&column["tiles"]) {
            let tabs: Vec<PinKind> = list(&tile["tabs"])
                .iter()
                .filter_map(|tab| PinKind::from_name(tab.as_str()?))
                .filter(|kind| seen.insert(kind.clone()))
                .collect();
            let (Some(first), Some(id)) = (tabs.first(), tile["id"].as_str()) else {
                continue;
            };
            let active = tile["active"]
                .as_str()
                .and_then(PinKind::from_name)
                .filter(|kind| tabs.contains(kind))
                .unwrap_or_else(|| first.clone());
            rows.push(Tile {
                id: id.to_owned(),
                active,
                tabs,
                weight: weight(&tile),
            });
        }
        if let Some(id) = column["id"].as_str()
            && !rows.is_empty()
        {
            columns.push(Column {
                id: id.to_owned(),
                tiles: rows,
                weight: weight(&column),
            });
        }
    }
    columns.truncate(MAX_COLUMNS);
    columns
}

/// What a drag carries: a whole tile, one tab of a group, or a chip not pinned yet.
#[derive(Clone, Debug, PartialEq)]
pub enum DragSource {
    Tile(String),
    Tab(String, PinKind),
    Chip(PinKind),
}

pub struct PinDrag {
    pub source: DragSource,
    /// The pointer has moved far enough to be a drag rather than a click.
    pub started: bool,
    pub target: Option<DropTarget>,
    /// The pointer in window points, and where in the floating copy it holds, from 0 to 1.
    pointer: [f32; 2],
    hold: [f32; 2],
    /// The floating copy's size.
    size: [f32; 2],
}

/// The desktop's workspace area, which the conversation and the zone share.
#[derive(Clone, Copy, Default)]
pub struct Workspace {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

struct Saved {
    columns: Vec<Column>,
    width: f32,
    /// Unix seconds, to drop the layouts left alone longest.
    at: i64,
}

#[derive(Default)]
pub struct Pins {
    pub columns: Vec<Column>,
    /// The agent `columns` belongs to.
    session: Option<String>,
    /// The width asked for. What's shown also depends on the room there is.
    width: f32,
    /// The tile with focus; `None` is the conversation.
    pub focus: Option<String>,
    /// The tile new pins go beside, which focus on the conversation keeps.
    last_tile: Option<String>,
    pub maximised: Option<String>,
    pub flash: Option<String>,
    flash_until: Option<f64>,
    pub drag: Option<PinDrag>,
    pub resizing: Option<Gutter>,
    pub zone_resizing: bool,
    /// Set by the view before it lays the workspace out.
    pub area: Cell<Workspace>,
    hover_after: f64,
    /// The browser was opened for its tile, so it closes with it instead of becoming a sheet.
    browser_open: bool,
    /// New terminals that go to a tile once the workbench lists them, each with the agent it
    /// was opened beside.
    pub(super) pending_terminals: Vec<(String, String)>,
    saved: Option<BTreeMap<String, Saved>>,
}

impl Pins {
    fn zone_size(&self) -> [f32; 2] {
        [self.zone_width(), self.area.get().h]
    }

    fn min_width(&self) -> f32 {
        zone_min_width(self.columns.len())
    }

    fn max_width(&self) -> f32 {
        self.min_width().max(self.area.get().w - CONVERSATION_MIN - GAP)
    }

    fn clamp_width(&self, width: f32) -> f32 {
        width.clamp(self.min_width(), self.max_width()).round()
    }

    pub fn zone_width(&self) -> f32 {
        self.clamp_width(if self.width > 0.0 {
            self.width
        } else {
            DEFAULT_WIDTH
        })
    }

    /// The zone's width with its bounds, for its resize handle.
    pub fn zone_range(&self) -> [f32; 3] {
        [self.zone_width(), self.min_width(), self.max_width()]
    }

    fn max_columns(&self) -> usize {
        columns_that_fit(self.area.get().w - CONVERSATION_MIN - GAP)
    }

    /// The zone's top-left corner in window points.
    fn origin(&self) -> [f32; 2] {
        let area = self.area.get();
        [area.x + area.w - self.zone_width(), area.y]
    }

    /// The tile new pins go beside.
    pub fn anchor(&self) -> Option<&Tile> {
        self.last_tile
            .as_ref()
            .and_then(|id| tiles(&self.columns).find(|t| t.id == *id))
            .or_else(|| tiles(&self.columns).last())
    }

    pub fn tiles(&self) -> impl Iterator<Item = &Tile> {
        tiles(&self.columns)
    }

    pub fn holds(&self, kind: &PinKind) -> bool {
        with_kind(&self.columns, kind).is_some()
    }

    fn dragging(&self) -> Option<&PinDrag> {
        self.drag.as_ref().filter(|d| d.started)
    }

    /// The layout shown, and dropped into: without what's being dragged.
    pub fn shown(&self) -> Vec<Column> {
        let mut columns = self.columns.clone();
        match self.dragging().map(|d| &d.source) {
            Some(DragSource::Tile(id)) => {
                take_tile(&mut columns, id);
            }
            Some(DragSource::Tab(id, kind)) => remove_tab(&mut columns, id, kind),
            _ => {}
        }
        columns
    }

    /// Every shown tile's place in the zone, and the gaps between them.
    pub fn geometry(&self) -> (Rects, Vec<(Gutter, Rect)>) {
        layout(&self.shown(), self.zone_size())
    }

    /// Where the floating copy of what's dragged sits, in the zone's points.
    pub fn floating(&self) -> Option<(&DragSource, Rect)> {
        let drag = self.dragging()?;
        let origin = self.origin();
        let [w, h] = drag.size;
        let rect = Rect {
            x: (drag.pointer[0] - origin[0] - drag.hold[0] * w).round(),
            y: (drag.pointer[1] - origin[1] - drag.hold[1] * h).round(),
            w,
            h,
        };
        Some((&drag.source, rect))
    }

    fn focus_tile(&mut self, id: String) {
        self.last_tile = Some(id.clone());
        self.focus = Some(id);
    }

    fn flash(&mut self, id: String) {
        self.flash = Some(id);
        self.flash_until = None;
    }

    /// Focus and full screen leave a tile that has gone for the one that was beside it.
    fn settle_focus(&mut self, beside: Option<String>) {
        let gone =
            |id: &Option<String>| id.as_ref().is_some_and(|id| find(&self.columns, id).is_none());
        let survivor = beside
            .filter(|id| find(&self.columns, id).is_some())
            .or_else(|| self.tiles().next().map(|t| t.id.clone()));
        let (focus, last, full) = (gone(&self.focus), gone(&self.last_tile), gone(&self.maximised));
        if focus {
            self.focus.clone_from(&survivor);
        }
        if last {
            self.last_tile = survivor;
        }
        if full {
            self.maximised = None;
        }
    }
}

impl AppState {
    /// Whether panels can tile beside the conversation: a desktop layout showing an agent,
    /// with room for both.
    pub fn pins_available(&self) -> bool {
        self.tab == Tab::Conversation
            && self.startup.phone.get() != Some(true)
            && self.active_session().is_some()
            && self.pins.area.get().w >= CONVERSATION_MIN + GAP + self.pins.min_width()
    }

    /// Whether the conversation shares the workspace with panels.
    pub fn pins_tiled(&self) -> bool {
        self.pins_available()
            && self.pins.session == self.selected_session_id
            && (!self.pins.columns.is_empty() || self.pins.dragging().is_some())
    }

    /// Whether a panel is on show: tiled, and the tab its tile shows.
    pub fn pin_shown(&self, kind: &PinKind) -> bool {
        self.pins_tiled() && self.pins.tiles().any(|t| t.active == *kind)
    }

    /// The pinned terminals on show, by their PTYs.
    pub(super) fn shown_terminal_pins(&self) -> impl Iterator<Item = &str> {
        let tiled = self.pins_tiled();
        self.pins.tiles().filter(move |_| tiled).filter_map(|t| match &t.active {
            PinKind::Terminal(pty) => Some(pty.as_str()),
            _ => None,
        })
    }

    // ── Pinning ────────────────────────────────────────────────────────────

    /// Pins a panel beside the conversation, or points at it once pinned. A new pin splits
    /// the tile it goes beside along its longer side, as Hyprland's dwindle layout does: a
    /// wide tile gains a column, a tall one a row.
    pub fn pin(&mut self, kind: PinKind) {
        if self.pins.holds(&kind) {
            self.locate_pin(&kind);
            return;
        }
        let pins = &mut self.pins;
        pins.maximised = None;
        let target = pins
            .anchor()
            .and_then(|t| find(&pins.columns, &t.id))
            .map(|(ci, ti)| {
                let (rects, _) = layout(&pins.columns, pins.zone_size());
                let column = &pins.columns[ci];
                let wide = rect_of(&rects, &column.tiles[ti].id)
                    .is_some_and(|rect| rect.w > rect.h * 1.05);
                if wide && pins.columns.len() < pins.max_columns() {
                    DropTarget::Column {
                        before: pins.columns.get(ci + 1).map(|c| c.id.clone()),
                    }
                } else {
                    DropTarget::Insert {
                        column: column.id.clone(),
                        before: column.tiles.get(ti + 1).map(|t| t.id.clone()),
                    }
                }
            })
            .unwrap_or(DropTarget::Column { before: None });
        self.place_pin(&target, Tile::new(kind));
    }

    /// Adds a panel as a tab of the tile new pins go beside.
    pub fn pin_as_tab(&mut self, kind: PinKind) {
        match self.pins.anchor().map(|t| t.id.clone()) {
            Some(into) if !self.pins.holds(&kind) => {
                self.place_pin(&DropTarget::Join(into), Tile::new(kind));
            }
            _ => self.pin(kind),
        }
    }

    fn place_pin(&mut self, target: &DropTarget, tile: Tile) {
        let before = self.pins.columns.len();
        let id = place(&mut self.pins.columns, target, tile);
        // A new column makes room for itself, while the conversation keeps its share.
        if self.pins.columns.len() > before {
            let wanted = self.pins.clamp_width(COLUMN_WIDTH * self.pins.columns.len() as f32);
            self.pins.width = self.pins.zone_width().max(wanted);
        }
        if matches!(target, DropTarget::Join(_)) {
            self.pins.flash(id.clone());
        }
        self.pins.focus_tile(id);
        self.save_pins();
    }

    /// Shows a pinned panel's tab and flashes its tile, as its chip does.
    pub fn locate_pin(&mut self, kind: &PinKind) {
        let Some(id) = with_kind(&self.pins.columns, kind).map(|t| t.id.clone()) else {
            return;
        };
        self.show_pin_tab(&id, kind.clone());
        if self.pins.maximised.is_some() {
            self.pins.maximised = Some(id.clone());
        }
        self.pins.flash(id);
    }

    pub fn show_pin_tab(&mut self, tile: &str, kind: PinKind) {
        if let Some(tile) = tile_mut(&mut self.pins.columns, tile)
            && tile.active != kind
        {
            tile.active = kind;
            self.save_pins();
        }
        self.pins.focus_tile(tile.to_owned());
    }

    pub fn unpin(&mut self, kind: &PinKind) {
        let Some(id) = with_kind(&self.pins.columns, kind).map(|t| t.id.clone()) else {
            return;
        };
        let beside = any_neighbour(&self.pins.geometry().0, &id);
        remove_tab(&mut self.pins.columns, &id, kind);
        self.pins.settle_focus(beside);
        self.save_pins();
        // The selected terminal streams outside the pinned ones, so nothing else stops it.
        if let PinKind::Terminal(pty) = kind
            && self.selected_pty_id.as_ref() == Some(pty)
            && self.shown_selected_terminal().is_none()
        {
            self.release_terminal();
        }
    }

    pub fn toggle_pin_maximised(&mut self, tile: &str) {
        self.pins.maximised =
            (self.pins.maximised.as_deref() != Some(tile)).then(|| tile.to_owned());
        self.pins.focus_tile(tile.to_owned());
    }

    /// The pointer is over a tile, or over the conversation (`None`), which takes focus with
    /// it. Returns whether focus moved.
    pub fn hover_pin(&mut self, tile: Option<&str>, now: f64) -> bool {
        if now < self.pins.hover_after
            || self.pins.drag.is_some()
            || self.pins.resizing.is_some()
            || self.pins.zone_resizing
            || self.pins.focus.as_deref() == tile
        {
            return false;
        }
        match tile {
            Some(tile) => self.pins.focus_tile(tile.to_owned()),
            None => self.pins.focus = None,
        }
        true
    }

    // ── Dragging ───────────────────────────────────────────────────────────

    /// Dragging a chip pins its panel where it lands, or moves it once pinned.
    pub fn chip_drag_source(&self, kind: PinKind) -> DragSource {
        match with_kind(&self.pins.columns, &kind) {
            Some(tile) if tile.tabs.len() == 1 => DragSource::Tile(tile.id.clone()),
            Some(tile) => DragSource::Tab(tile.id.clone(), kind),
            None => DragSource::Chip(kind),
        }
    }

    /// Follows a drag of a header, tab or chip. What's dragged floats and the rest close up
    /// behind it, then hold still until it drops.
    pub fn drag_pin(&mut self, source: DragSource, d: &Drag, tx: &mut Tx) {
        // Tiles glide while the floating copy keeps up with the pointer.
        tx.animated();
        let pointer = d.window_point();
        if d.phase == Phase::Down {
            let rect = match &source {
                DragSource::Tile(id) => rect_of(&self.pins.geometry().0, id),
                _ => None,
            };
            let origin = self.pins.origin();
            // A chip that carries a tile holds it near its corner.
            let corner = [0.14, 0.1];
            let (size, hold) = rect.map_or((GHOST, corner), |r| {
                let hold = [
                    (pointer[0] - origin[0] - r.x) / r.w.max(1.0),
                    (pointer[1] - origin[1] - r.y) / r.h.max(1.0),
                ];
                let inside = hold.iter().all(|at| (0.0..=1.0).contains(at));
                // A header keeps its height, so it's held as far down as it was pressed.
                let size = [r.w.min(LIFT[0]), r.h.min(LIFT[1])];
                let down = ((pointer[1] - origin[1] - r.y) / size[1].max(1.0)).min(0.9);
                (size, if inside { [hold[0], down] } else { corner })
            });
            self.pins.drag = Some(PinDrag {
                source,
                started: false,
                target: None,
                pointer,
                hold,
                size,
            });
            return;
        }
        let max_columns = self.pins.max_columns();
        let Some(drag) = self.pins.drag.as_mut() else {
            return;
        };
        drag.pointer = pointer;
        if d.phase == Phase::Move {
            if !drag.started {
                if d.dx.hypot(d.dy) < DRAG_SLOP {
                    return;
                }
                drag.started = true;
                self.pins.maximised = None;
                self.nav.popover = None;
            }
            let origin = self.pins.origin();
            let at = [pointer[0] - origin[0], pointer[1] - origin[1]];
            let columns = self.pins.shown();
            let size = self.pins.zone_size();
            if let Some(drag) = self.pins.drag.as_mut() {
                drag.target = hit_test(&columns, at, drag.target.as_ref(), size, max_columns);
            }
            return;
        }
        if let Some(drag) = self.pins.drag.take()
            && drag.started
            && !d.cancelled()
            && let Some(target) = drag.target
        {
            self.drop_pin(drag.source, &target);
        }
    }

    fn drop_pin(&mut self, source: DragSource, target: &DropTarget) {
        let tile = match source {
            DragSource::Tile(id) => take_tile(&mut self.pins.columns, &id),
            DragSource::Tab(id, kind) => {
                remove_tab(&mut self.pins.columns, &id, &kind);
                Some(Tile::new(kind))
            }
            DragSource::Chip(kind) => Some(Tile::new(kind)),
        };
        if let Some(tile) = tile {
            self.place_pin(target, tile);
        }
    }

    /// Drags the gap between two columns or two tiles, or the one before the zone (`None`).
    pub fn drag_gutter(&mut self, gutter: Option<&Gutter>, d: &mut Drag, tx: &mut Tx) {
        tx.instant();
        let Some(gutter) = gutter else {
            if d.phase == Phase::Down {
                d.data = self.pins.zone_width();
            }
            self.pins.zone_resizing = d.phase != Phase::Up;
            let delta = if d.cancelled() { 0.0 } else { d.dx };
            self.pins.width = self.pins.clamp_width(d.data - delta);
            if d.phase == Phase::Up {
                self.save_pins();
            }
            return;
        };
        let (rects, _) = self.pins.geometry();
        let columns = &mut self.pins.columns;
        // Both sides of the gap: their weights, and the length they share.
        let (a, b, length, min, travel) = match gutter {
            Gutter::Column(left) => {
                let Some(ci) = columns.iter().position(|c| c.id == *left) else {
                    return;
                };
                let width = |c: &Column| rect_of(&rects, &c.tiles[0].id).map_or(0.0, |r| r.w);
                let [a, b, ..] = &mut columns[ci..] else {
                    return;
                };
                let length = width(a) + width(b);
                (&mut a.weight, &mut b.weight, length, TILE_MIN_W, d.dx)
            }
            Gutter::Row(above) => {
                let Some((ci, ti)) = find(columns, above) else {
                    return;
                };
                let height = |t: &Tile| rect_of(&rects, &t.id).map_or(0.0, |r| r.h);
                let [a, b, ..] = &mut columns[ci].tiles[ti..] else {
                    return;
                };
                let length = height(a) + height(b);
                (&mut a.weight, &mut b.weight, length, TILE_MIN_H, d.dy)
            }
        };
        let both = *a + *b;
        if d.phase == Phase::Down {
            d.data = *a / both;
        }
        let travel = if d.cancelled() { 0.0 } else { travel };
        let share = (d.data * length + travel).clamp(min, (length - min).max(min));
        let share = (share / length.max(1.0)).clamp(0.05, 0.95);
        *a = both * share;
        *b = both - *a;
        if d.phase == Phase::Up && d.clicks == 2 && d.dx.hypot(d.dy) < DRAG_SLOP {
            // A double-click evens the two out.
            *a = both / 2.0;
            *b = both / 2.0;
        }
        self.pins.resizing = (d.phase != Phase::Up).then(|| gutter.clone());
        if d.phase == Phase::Up {
            self.save_pins();
        }
    }

    pub fn set_zone_width(&mut self, width: f32) {
        self.pins.width = self.pins.clamp_width(width);
        self.save_pins();
    }

    // ── Keys ───────────────────────────────────────────────────────────────

    /// The window manager's keys, with Alt where Hyprland uses SUPER. A pinned terminal keeps
    /// its own Alt letters for the shell and leaves with Alt and an arrow; an editor keeps
    /// its Alt+arrows.
    pub fn pins_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let mods = ev.mods;
        // Ctrl is Cmd off macOS.
        if !mods.alt
            || mods.logo
            || (mods.cmd && !mods.ctrl)
            || !self.pins_tiled()
            || self.has_blocking_modal()
            || self.nav.palette.open
        {
            return false;
        }
        let Some(code) = tx.physical_key() else {
            return false;
        };
        let arrow = matches!(
            code,
            Code::ArrowLeft | Code::ArrowRight | Code::ArrowUp | Code::ArrowDown
        );
        let in_terminal = tx
            .focused()
            .is_some_and(|key| key == "term-drawer-canvas" || key.starts_with(PINNED_TERMINAL));
        let in_sidebar = tx.focus_within("sb-scroll");
        if (in_terminal && (!arrow || mods.ctrl))
            || (arrow && (in_sidebar || (tx.text_focused() && !in_terminal)))
        {
            return false;
        }
        let direction = match code {
            Code::KeyH | Code::ArrowLeft => Some(Direction::Left),
            Code::KeyJ | Code::ArrowDown => Some(Direction::Down),
            Code::KeyK | Code::ArrowUp => Some(Direction::Up),
            Code::KeyL | Code::ArrowRight => Some(Direction::Right),
            _ => None,
        };
        let handled = match direction {
            Some(direction) if mods.shift => {
                if let Some(id) = self.pins.focus.clone() {
                    self.pins.maximised = None;
                    let max = self.pins.max_columns();
                    shift(&mut self.pins.columns, &id, direction, max);
                    self.save_pins();
                }
                true
            }
            Some(direction) if mods.ctrl => {
                let across = matches!(direction, Direction::Left | Direction::Right);
                let more = matches!(direction, Direction::Right | Direction::Down);
                self.grow_pin(across, if more { STEP } else { -STEP });
                true
            }
            Some(direction) => {
                self.focus_pin_toward(direction, tx);
                true
            }
            None if mods.ctrl => false,
            None => self.pin_action(code, mods.shift, tx),
        };
        if handled {
            self.pins.hover_after = tx.clock() + KEYS_HOLD_S;
            tx.animated();
        }
        handled
    }

    fn pin_action(&mut self, code: Code, shift: bool, tx: &mut Tx) -> bool {
        let focus = self.pins.focus.clone();
        let tile = focus.and_then(|id| self.pins.tiles().find(|t| t.id == id).cloned());
        let step = match code {
            // On a panel, Alt+- grows it and Alt+= shrinks it, as in Vue.
            Code::Equal | Code::NumpadAdd => Some(-STEP),
            Code::Minus | Code::NumpadSubtract => Some(STEP),
            _ => None,
        };
        if let Some(step) = step {
            self.grow_pin(!shift, if tile.is_some() { step } else { -step });
            return true;
        }
        if !matches!(
            code,
            Code::KeyF | Code::KeyQ | Code::KeyG | Code::BracketLeft | Code::BracketRight
        ) {
            return false;
        }
        let Some(tile) = tile else {
            return true;
        };
        match code {
            Code::KeyF => self.toggle_pin_maximised(&tile.id),
            Code::KeyQ => self.unpin(&tile.active),
            Code::KeyG => self.toggle_pin_group(&tile),
            _ => {
                let count = tile.tabs.len();
                let at = tile.tabs.iter().position(|k| *k == tile.active).unwrap_or(0);
                let step = if code == Code::BracketLeft {
                    count - 1
                } else {
                    1
                };
                self.show_pin_tab(&tile.id, tile.tabs[(at + step) % count].clone());
            }
        }
        self.focus_pin_element(tx);
        true
    }

    fn focus_pin_toward(&mut self, direction: Direction, tx: &mut Tx) {
        let next = match &self.pins.focus {
            None => (direction == Direction::Right)
                .then(|| self.pins.anchor().map(|t| t.id.clone()))
                .flatten(),
            Some(id) => neighbour(&self.pins.geometry().0, id, direction),
        };
        if let Some(next) = next {
            if self.pins.maximised.is_some() {
                self.pins.maximised = Some(next.clone());
            }
            self.pins.focus_tile(next);
        } else if direction == Direction::Left {
            self.pins.maximised = None;
            self.pins.focus = None;
        } else {
            return;
        }
        self.focus_pin_element(tx);
    }

    /// Moves the keyboard to what has focus: the composer, a terminal, the browser's page, or
    /// the tile itself.
    pub fn focus_pin_element(&self, tx: &mut Tx) {
        let tile = self.pins.focus.as_ref().and_then(|id| self.pins.tiles().find(|t| t.id == *id));
        let key = match tile.map(|t| &t.active) {
            None => COMPOSER_INPUT.to_owned(),
            Some(PinKind::Terminal(pty)) => pinned_terminal_key(pty),
            Some(PinKind::Browser) if self.browser.showing() => {
                super::browser::BROWSER_FRAME.into()
            }
            Some(_) => tile.map(|t| tile_key(&t.id)).unwrap_or_default(),
        };
        tx.focus_when_shown(key, false);
    }

    /// Grows the focused tile, or the conversation, along an axis. A single column grows by
    /// widening the zone.
    fn grow_pin(&mut self, across: bool, delta: f32) {
        let width = self.pins.zone_width();
        match self.pins.focus.clone() {
            None if across => self.pins.width = self.pins.clamp_width(width - delta),
            None => return,
            Some(id) => {
                self.pins.maximised = None;
                if across && self.pins.columns.len() == 1 {
                    self.pins.width = self.pins.clamp_width(width + delta);
                } else {
                    let size = self.pins.zone_size();
                    resize_tile(&mut self.pins.columns, &id, across, delta, size);
                }
            }
        }
        self.save_pins();
    }

    /// Alt+G: a group gives up its tab as a tile below; a lone tile joins its neighbour.
    fn toggle_pin_group(&mut self, tile: &Tile) {
        self.pins.maximised = None;
        let Some((ci, ti)) = find(&self.pins.columns, &tile.id) else {
            return;
        };
        if tile.tabs.len() > 1 {
            let column = &self.pins.columns[ci];
            let below = DropTarget::Insert {
                column: column.id.clone(),
                before: column.tiles.get(ti + 1).map(|t| t.id.clone()),
            };
            remove_tab(&mut self.pins.columns, &tile.id, &tile.active);
            self.place_pin(&below, Tile::new(tile.active.clone()));
        } else if let Some(into) = any_neighbour(&self.pins.geometry().0, &tile.id)
            && let Some(tile) = take_tile(&mut self.pins.columns, &tile.id)
        {
            self.place_pin(&DropTarget::Join(into), tile);
        }
    }

    // ── Keeping up ─────────────────────────────────────────────────────────

    /// Follows the agent shown, its terminals and its browser. Returns whether anything
    /// changed.
    pub(super) fn pins_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = self.follow_pins_session();
        changed |= self.pin_pending_terminal();
        changed |= self.drop_closed_terminal_pins();
        changed |= self.follow_pinned_browser();
        self.sync_pinned_terminals();
        if self.pins.flash.is_some() {
            let until = *self.pins.flash_until.get_or_insert(now + FLASH_S);
            if now >= until {
                self.pins.flash = None;
                self.pins.flash_until = None;
                changed = true;
            } else {
                tx.wake_after(std::time::Duration::from_secs_f64(until - now));
            }
        }
        changed
    }

    fn follow_pins_session(&mut self) -> bool {
        if self.pins.session == self.selected_session_id {
            return false;
        }
        let had = !self.pins.columns.is_empty();
        let session = self.selected_session_id.clone();
        self.load_pins();
        let saved = self.pins.saved.as_ref();
        let layout = session.as_ref().and_then(|id| saved?.get(id));
        let columns = layout.map(|l| l.columns.clone()).unwrap_or_default();
        // An agent without panels starts with the width last used.
        if let Some(width) = layout.map(|l| l.width) {
            self.pins.width = width;
        }
        self.pins.last_tile = columns.first().map(|c| c.tiles[0].id.clone());
        self.pins.columns = columns;
        self.pins.session = session;
        self.pins.focus = None;
        self.pins.maximised = None;
        self.pins.flash = None;
        self.pins.drag = None;
        self.pins.resizing = None;
        had || !self.pins.columns.is_empty()
    }

    fn pin_pending_terminal(&mut self) -> bool {
        let listed =
            self.pins.pending_terminals.iter().enumerate().find_map(|(at, (session, id))| {
                let process =
                    self.processes.iter().find(|p| p.id == *id || p.pty_process_id == *id)?;
                (self.selected_session_id.as_ref() == Some(session))
                    .then(|| (at, process.pty_process_id.clone()))
            });
        let Some((at, pty)) = listed else {
            return false;
        };
        self.pins.pending_terminals.remove(at);
        self.show_terminal(pty);
        true
    }

    /// Shows a terminal beside the conversation, or in the drawer without room for that.
    fn show_terminal(&mut self, pty: String) {
        if self.pins_available() {
            self.pin(PinKind::Terminal(pty));
        } else {
            self.select_drawer_pty(&pty);
        }
    }

    /// Opens a shell in the active project and pins it.
    pub fn spawn_pinned_terminal(&mut self) {
        self.close_context_popover();
        let Some(session) = &self.selected_session_id else {
            return;
        };
        if let Some(pty) = self.spawn_terminal(&format!("spawn_pinned_terminal:{session}")) {
            self.show_terminal(pty);
        }
    }

    /// A closed terminal's panel goes with it. One on a paired host that is away stays.
    fn drop_closed_terminal_pins(&mut self) -> bool {
        if self.workbench_missing() || !matches!(self.conn, ConnState::Live | ConnState::Demo) {
            return false;
        }
        let closed: Vec<PinKind> = self
            .pins
            .tiles()
            .flat_map(|t| &t.tabs)
            .filter(|kind| match kind {
                PinKind::Terminal(pty) => {
                    !self.processes.iter().any(|p| p.pty_process_id == *pty)
                        && self.away_terminal_host(pty).is_none()
                }
                _ => false,
            })
            .cloned()
            .collect();
        for kind in &closed {
            self.unpin(kind);
        }
        !closed.is_empty()
    }

    /// The browser streams while its tile shows it.
    fn follow_pinned_browser(&mut self) -> bool {
        let shown = self.pin_shown(&PinKind::Browser);
        if shown && !self.browser.is_open() {
            self.start_browser(None);
            self.pins.browser_open = self.browser.is_open();
            return self.pins.browser_open;
        }
        if shown {
            self.pins.browser_open = true;
        } else if std::mem::take(&mut self.pins.browser_open) {
            self.close_browser_peek();
            return true;
        }
        false
    }

    pub(super) fn reset_pins(&mut self) {
        let area = Cell::new(self.pins.area.get());
        self.pins = Pins {
            area,
            ..Pins::default()
        };
    }

    // ── Saving ─────────────────────────────────────────────────────────────

    /// Demos, snapshots and tests keep theirs in memory.
    fn pins_stored(&self) -> bool {
        self.net.is_some() && !cfg!(test)
    }

    fn load_pins(&mut self) {
        if self.pins.saved.is_some() {
            return;
        }
        let stored = self
            .pins_stored()
            .then(storage::load)
            .flatten()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or_default();
        if let Some(width) = stored["width"].as_f64().filter(|w| *w > 0.0) {
            self.pins.width = width as f32;
        }
        let layouts = stored["layouts"].as_object().into_iter().flatten();
        let saved = layouts.filter_map(|(id, layout)| {
            let columns = restore_columns(&layout["columns"]);
            let width = layout["width"].as_f64().unwrap_or_default() as f32;
            let at = layout["at"].as_i64().unwrap_or_default();
            (!columns.is_empty()).then(|| (id.clone(), Saved { columns, width, at }))
        });
        self.pins.saved = Some(saved.collect());
    }

    fn save_pins(&mut self) {
        let Some(session) = self.selected_session_id.clone() else {
            return;
        };
        self.load_pins();
        let stored = self.pins_stored();
        let pins = &mut self.pins;
        pins.session = Some(session.clone());
        let Some(saved) = &mut pins.saved else { return };
        if pins.columns.is_empty() {
            saved.remove(&session);
        } else {
            let layout = Saved {
                columns: pins.columns.clone(),
                width: pins.width,
                at: super::routines::now_secs(),
            };
            saved.insert(session, layout);
        }
        while saved.len() > MAX_SAVED {
            let oldest = saved.iter().min_by_key(|(_, l)| l.at).map(|(id, _)| id.clone());
            saved.remove(&oldest.unwrap_or_default());
        }
        if stored {
            let layouts: serde_json::Map<String, Value> = saved
                .iter()
                .map(|(id, l)| {
                    let columns = save_columns(&l.columns);
                    (
                        id.clone(),
                        json!({ "columns": columns, "width": l.width, "at": l.at }),
                    )
                })
                .collect();
            storage::save(&json!({ "width": pins.width, "layouts": layouts }).to_string());
        }
    }
}

pub(crate) const PINNED_TERMINAL: &str = "term-pin-";

/// The element key of a tile, and of a pinned terminal's canvas.
pub fn tile_key(id: &str) -> String {
    format!("pin-{id}")
}
pub fn pinned_terminal_key(pty: &str) -> String {
    format!("{PINNED_TERMINAL}{pty}")
}

#[cfg(target_arch = "wasm32")]
mod storage {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = r#"
const key = 'patterm.rune.pins.v1';
export function loadPins() {
  try { return localStorage.getItem(key) ?? undefined; } catch { return undefined; }
}
export function savePins(value) {
  try { localStorage.setItem(key, value); } catch {}
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = loadPins)]
        pub fn load() -> Option<String>;
        #[wasm_bindgen(js_name = savePins)]
        pub fn save(value: &str);
    }
}

/// Android has no preferences folder, so its layouts last until the app closes.
#[cfg(target_os = "android")]
mod storage {
    pub fn load() -> Option<String> {
        None
    }

    pub fn save(_: &str) {}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
mod storage {
    pub fn load() -> Option<String> {
        std::fs::read_to_string(super::super::preference_path("pinned-panels.json")?).ok()
    }

    pub fn save(value: &str) {
        if let Some(path) = super::super::preference_path("pinned-panels.json")
            && let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(path, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rune::{Env, Key, Mods, Runtime};

    use super::*;
    use crate::net::{NetClient, NetEvent};

    fn settle(rt: &mut Runtime<AppState>) {
        for frame in 0..3 {
            rt.frame(f64::from(frame) / 60.0);
            rt.settle_all();
            // As the app's window does each frame.
            let now = rt.clock();
            rt.update(|s, tx| {
                s.poll(now, tx);
            });
        }
        rt.frame(0.1);
    }

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, crate::views::view, (1600.0, 900.0), Env::new(true, 1.0));
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);
        rt
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> Option<[f32; 4]> {
        let found = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting);
        found.map(|e| e.target)
    }

    fn kinds(s: &AppState) -> Vec<Vec<Vec<PinKind>>> {
        let tiles = |c: &Column| c.tiles.iter().map(|t| t.tabs.clone()).collect();
        s.pins.columns.iter().map(tiles).collect()
    }

    fn drag(rt: &mut Runtime<AppState>, from: [f32; 2], to: [f32; 2]) {
        rt.pointer_move(from[0], from[1]);
        rt.pointer_down(from[0], from[1]);
        for step in 1..=4 {
            let at = step as f32 / 4.0;
            rt.pointer_move(from[0] + (to[0] - from[0]) * at, from[1] + (to[1] - from[1]) * at);
            rt.frame(0.1);
        }
        rt.pointer_up(to[0], to[1]);
        settle(rt);
    }

    fn header(rt: &Runtime<AppState>, kind: &PinKind) -> [f32; 2] {
        let tile = with_kind(&rt.state.pins.columns, kind).expect("pinned");
        let [x, y, ..] = rect(rt, &tile_key(&tile.id)).expect("tile");
        [x + 40.0, y + 20.0]
    }

    fn press(rt: &mut Runtime<AppState>, code: Code, mods: Mods) {
        let mods = Mods { alt: true, ..mods };
        let key = KeyEvent {
            key: Key::Text("x".into()),
            mods,
        };
        rt.key_with(key, code, None);
        settle(rt);
    }

    #[test]
    fn pins_split_the_longer_side_and_fill_the_zone() {
        let mut rt = runtime(AppState::demo());
        assert!(rt.state.pins_available() && !rt.state.pins_tiled());
        for kind in [PinKind::Todos, PinKind::Links, PinKind::Agents] {
            rt.state.pin(kind);
            settle(&mut rt);
        }
        // A tall tile gains a row. A wide one gains a column.
        assert_eq!(
            kinds(&rt.state),
            [
                vec![vec![PinKind::Todos], vec![PinKind::Links]],
                vec![vec![PinKind::Agents]]
            ]
        );
        let zone = rect(&rt, "pins-zone").unwrap();
        let card = rect(&rt, "workspace-card").unwrap();
        assert!((card[0] + card[2] + GAP - zone[0]).abs() < 1.0);
        assert!((zone[0] + zone[2] - 1592.0).abs() < 1.0);
        assert!(card[2] >= CONVERSATION_MIN - 1.0);
        // What the pointer is tested against is what's on screen.
        assert_eq!(rt.state.pins.origin(), [zone[0], zone[1]]);
        assert_eq!(rt.state.pins.zone_size(), [zone[2], zone[3]]);

        let columns = save_columns(&rt.state.pins.columns);
        assert_eq!(restore_columns(&columns), rt.state.pins.columns);
        rt.state.unpin(&PinKind::Agents);
        assert_eq!(kinds(&rt.state).len(), 1);
        assert!(rt.state.pins.focus.is_some());
    }

    #[test]
    fn a_saved_layout_from_another_build_is_checked() {
        let tile = |tabs: Value| json!({ "id": "t", "tabs": tabs, "active": "gone", "weight": -1 });
        let columns = restore_columns(&json!([
            { "id": "a", "weight": 1, "tiles": [tile(json!(["todos", "later", "todos"]))] },
            { "id": "b", "weight": 1, "tiles": [tile(json!(["todos"]))] },
        ]));
        assert_eq!(columns.len(), 1);
        let tile = &columns[0].tiles[0];
        assert_eq!((&tile.tabs, tile.weight), (&vec![PinKind::Todos], 1.0));
        assert_eq!(tile.active, PinKind::Todos);
        assert!(restore_columns(&json!("nonsense")).is_empty());
    }

    #[test]
    fn tiles_and_tabs_drag_between_places() {
        let mut rt = runtime(AppState::demo());
        rt.state.pin(PinKind::Todos);
        rt.state.pin(PinKind::Links);
        settle(&mut rt);
        // Onto the middle of another tile: a tab of it.
        let from = header(&rt, &PinKind::Links);
        let zone = rect(&rt, "pins-zone").unwrap();
        let middle = [zone[0] + zone[2] / 2.0, zone[1] + zone[3] / 2.0];
        drag(&mut rt, from, middle);
        assert_eq!(kinds(&rt.state), [[vec![PinKind::Todos, PinKind::Links]]]);
        // A tab to the edge: a column of its own.
        let [x, y, w, h] = rect(&rt, "pin-tab-links").unwrap();
        let edge = [zone[0] + zone[2] * 0.95, zone[1] + zone[3] / 2.0];
        drag(&mut rt, [x + w / 3.0, y + h / 2.0], edge);
        assert_eq!(kinds(&rt.state), [[vec![PinKind::Todos]], [vec![PinKind::Links]]]);
        // Outside the zone: back where it was.
        let from = header(&rt, &PinKind::Links);
        drag(&mut rt, from, [500.0, 400.0]);
        assert_eq!(kinds(&rt.state), [[vec![PinKind::Todos]], [vec![PinKind::Links]]]);
        assert!(rt.state.pins.drag.is_none());
    }

    #[test]
    fn the_gap_resizes_the_zone_and_a_double_click_evens_columns() {
        let mut rt = runtime(AppState::demo());
        rt.state.pin(PinKind::Todos);
        settle(&mut rt);
        let before = rt.state.pins.zone_width();
        let [x, y, w, h] = rect(&rt, "pins-resize").unwrap();
        let grip = [x + w / 2.0, y + h / 2.0];
        drag(&mut rt, grip, [grip[0] - 100.0, grip[1]]);
        assert_eq!(rt.state.pins.zone_width(), before + 100.0);
        drag(&mut rt, [grip[0] - 100.0, grip[1]], [0.0, grip[1]]);
        let card = rect(&rt, "workspace-card").unwrap();
        assert!((card[2] - CONVERSATION_MIN).abs() < 1.5, "{card:?}");

        let columns = |s: &AppState| s.pins.columns.iter().map(|c| c.weight).collect::<Vec<_>>();
        rt.state
            .place_pin(&DropTarget::Column { before: None }, Tile::new(PinKind::Links));
        settle(&mut rt);
        let gap = format!("pins-gap-{}", rt.state.pins.columns[0].id);
        let [x, y, w, h] = rect(&rt, &gap).unwrap();
        drag(&mut rt, [x + w / 2.0, y + h / 2.0], [x + w / 2.0 + 60.0, y + h / 2.0]);
        let uneven = columns(&rt.state);
        assert!(uneven[0] > uneven[1] && (uneven[0] + uneven[1] - 2.0).abs() < 0.01);
        let [x, y, w, h] = rect(&rt, &gap).unwrap();
        for _ in 0..2 {
            rt.pointer_down(x + w / 2.0, y + h / 2.0);
            rt.pointer_up(x + w / 2.0, y + h / 2.0);
        }
        settle(&mut rt);
        assert_eq!(columns(&rt.state), [1.0, 1.0]);
    }

    #[test]
    fn keys_move_focus_and_tiles_but_leave_a_terminal_its_letters() {
        let mut rt = runtime(AppState::demo());
        let terminal = PinKind::Terminal("pty_1".into());
        rt.state.pin(terminal.clone());
        rt.state.pin(PinKind::Todos);
        rt.state.pins.focus = None;
        settle(&mut rt);
        let focus = |rt: &Runtime<AppState>| {
            let id = rt.state.pins.focus.as_deref()?;
            rt.state.pins.tiles().find(|t| t.id == id).map(|t| t.active.clone())
        };
        let none = Mods::default();
        press(&mut rt, Code::KeyL, none);
        assert_eq!(focus(&rt), Some(PinKind::Todos));
        press(&mut rt, Code::KeyK, none);
        assert_eq!(focus(&rt), Some(terminal.clone()));
        assert_eq!(rt.presented_focus_key(), Some("term-pin-pty_1"));
        // Typed in the shell.
        press(&mut rt, Code::KeyQ, none);
        press(&mut rt, Code::KeyJ, none);
        assert_eq!(focus(&rt), Some(terminal.clone()));
        let shift = Mods {
            shift: true,
            ..none
        };
        press(&mut rt, Code::ArrowDown, shift);
        assert_eq!(kinds(&rt.state), [[vec![PinKind::Todos], vec![terminal.clone()]]]);
        press(&mut rt, Code::ArrowUp, none);
        assert_eq!(focus(&rt), Some(PinKind::Todos));
        let width = rt.state.pins.zone_width();
        let ctrl = Mods {
            ctrl: true,
            cmd: true,
            ..none
        };
        press(&mut rt, Code::KeyL, ctrl);
        assert_eq!(rt.state.pins.zone_width(), width + STEP);
        press(&mut rt, Code::KeyG, none);
        assert_eq!(kinds(&rt.state), [[vec![terminal.clone(), PinKind::Todos]]]);
        press(&mut rt, Code::KeyF, none);
        assert!(rt.state.pins.maximised.is_some());
        assert!(rect(&rt, "pins-maximised").is_some());
        press(&mut rt, Code::KeyF, none);
        press(&mut rt, Code::KeyQ, none);
        assert_eq!(kinds(&rt.state), [[vec![terminal]]]);
    }

    #[test]
    fn narrow_windows_and_other_pages_put_pins_away() {
        let mut rt = runtime(AppState::demo());
        rt.state.pin(PinKind::Todos);
        settle(&mut rt);
        assert!(rect(&rt, "pins-zone").is_some());
        rt.set_viewport((900.0, 900.0), 1.0);
        settle(&mut rt);
        assert!(rect(&rt, "pins-zone").is_none());
        // A chip's list opens in the panel instead, as it does without tiles.
        rt.state.pin_context_popover(ContextPopover::Todos);
        assert!(rt.state.context.sidebar_open);
        rt.state.context.sidebar_open = false;
        rt.set_viewport((1600.0, 900.0), 1.0);
        settle(&mut rt);
        assert!(rect(&rt, "pins-zone").is_some());
        rt.state.open_tab(Tab::Terminal);
        settle(&mut rt);
        assert!(rect(&rt, "pins-zone").is_none());
    }

    #[test]
    fn the_browser_opens_in_a_tile_and_closes_with_it() {
        let mut rt = runtime(AppState::demo());
        rt.state.open_browser_peek(None);
        settle(&mut rt);
        assert!(rt.state.browser.is_open());
        assert!(rect(&rt, "browser-peek-panel").is_some() && rect(&rt, "browser-peek").is_none());
        // Behind another tab it stops streaming.
        rt.state.pin_as_tab(PinKind::Todos);
        settle(&mut rt);
        assert!(!rt.state.browser.is_open());
        rt.state.locate_pin(&PinKind::Browser);
        settle(&mut rt);
        assert!(rt.state.browser.is_open());
        rt.state.unpin(&PinKind::Browser);
        settle(&mut rt);
        assert!(!rt.state.browser.is_open() && rect(&rt, "browser-peek").is_none());
    }

    fn frame(pty: &str, ch: char) -> Vec<u8> {
        let mut bytes = vec![3, 0, 0];
        for number in [1_u32, 1, u32::MAX] {
            bytes.extend(number.to_le_bytes());
        }
        bytes.extend((pty.len() as u16).to_le_bytes());
        bytes.extend(pty.as_bytes());
        for number in [1_u16, 1, 0, 0] {
            bytes.extend(number.to_le_bytes());
        }
        bytes.extend([0, 0]);
        for number in [1_u16, 0, 0, 1] {
            bytes.extend(number.to_le_bytes());
        }
        bytes.extend(u32::from(ch).to_le_bytes());
        bytes.extend(0_u16.to_le_bytes());
        for _ in 0..2 {
            bytes.push(0);
            bytes.extend(0_u32.to_le_bytes());
        }
        // No links.
        bytes.extend(0_u16.to_le_bytes());
        bytes
    }

    #[test]
    fn pinned_terminals_stream_side_by_side() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let sink = sent.clone();
        let net = NetClient::connect(
            "http://127.0.0.1:9".into(),
            Arc::new(move |event| {
                if let NetEvent::RpcReply { id, .. } = event {
                    sink.lock().unwrap().push(id);
                }
            }),
        );
        net.block_writes(true);
        let mut state = AppState::demo();
        let project_id = state.selected_project_id.clone().unwrap();
        state.processes = ["one", "two", "three"]
            .map(|pty| super::super::ProcessEntry {
                id: format!("process-{pty}"),
                owner_process_id: None,
                project_id: project_id.clone(),
                name: pty.into(),
                command: String::new(),
                status: "running".into(),
                activity: "idle".into(),
                pty_process_id: pty.into(),
                worktree_id: None,
                host: None,
            })
            .into();
        state.selected_pty_id = Some("one".into());
        let mut rt = runtime(state);
        rt.state.net = Some(net);
        rt.state.conn = ConnState::Live;
        rt.state.toggle_terminal_drawer();
        settle(&mut rt);
        let pin = |pty: &str| PinKind::Terminal(pty.into());
        // The drawer's own terminal moves to a tile, so the drawer shows another.
        rt.state.pin(pin("one"));
        settle(&mut rt);
        rt.state.pin(pin("three"));
        settle(&mut rt);
        assert_eq!(rt.state.drawer_pty(), Some("two"));
        let look = |rt: &Runtime<AppState>, pty: &str| {
            let look = rt.state.terminal_look(Some(pty)).unwrap();
            (look.terminal.screen.with(|grid| grid.cells[0].ch), look.shared)
        };
        let tx = &mut Tx::default();
        for (pty, ch) in [("one", 'a'), ("two", 'b'), ("three", 'c')] {
            assert!(rt.state.terminal_feeds.apply(&frame(pty, ch)));
        }
        for (pty, ch) in [("one", 'a'), ("two", 'b'), ("three", 'c')] {
            assert_eq!(look(&rt, pty), (ch, false), "{pty}");
        }
        let control = |pty: &str, controlling: bool| NetEvent::ServerPush {
            kind: "terminal-control".into(),
            payload: json!({ "processId": pty, "controlling": controlling }),
        };
        rt.state.on_net_event(control("one", true), tx);
        rt.state.on_net_event(control("three", false), tx);
        assert_eq!((look(&rt, "one").1, look(&rt, "three").1), (false, true));
        assert!(!rt.state.terminal_controlling);
        assert!(rt.state.on_terminal(Some("one"), |s| s.terminal_controlling));

        // Selecting a pinned terminal takes its screen along, and hiding one stops it.
        rt.state.select_pty("one");
        settle(&mut rt);
        assert_eq!(rt.state.terminal.screen.with(|grid| grid.cells[0].ch), 'a');
        assert!(rt.state.terminal_controlling);
        assert_eq!(
            sent.lock().unwrap().iter().filter(|id| *id == "terminal_unsub:three").count(),
            1
        );
        assert!(!sent.lock().unwrap().contains(&"terminal_unsub:one".to_owned()));

        // Choosing a pinned terminal for the drawer points at its tile, which keeps its size.
        rt.state.open_tab(Tab::Conversation);
        rt.state.select_drawer_pty("two");
        settle(&mut rt);
        let size = |s: &mut AppState, pty| s.on_terminal(Some(pty), |s| s.terminal_cols_rows);
        let (tile, drawer) = (size(&mut rt.state, "one"), size(&mut rt.state, "two"));
        assert_ne!(tile, drawer);
        rt.state.select_drawer_pty("one");
        settle(&mut rt);
        assert_eq!(rt.state.drawer_pty(), Some("two"));
        assert_eq!(size(&mut rt.state, "one"), tile);
        assert_eq!(size(&mut rt.state, "two"), drawer);

        // Dragging the drawer's edge up and down for a second resizes its terminal a few
        // times, not once a row, and leaves it at the size of its final pane.
        rt.state.on_net_event(control("two", true), tx);
        let before = rt.state.terminal_resize_seq;
        let edge = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("term-drawer-resize"));
        let [x, y, w, h] = edge.unwrap().target;
        let (x, y) = (x + w * 0.5, y + h * 0.5);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        for step in 1..=60 {
            let up = (step % 30_i32 - 15).abs() - 15;
            rt.pointer_move(x, y + up as f32 * 16.0);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_move(x, y - 200.0);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(x, y - 200.0);
        settle(&mut rt);
        let sent_resizes = rt.state.terminal_resize_seq - before;
        assert!((2..=13).contains(&sent_resizes), "{sent_resizes} resizes");
        assert_eq!(rt.state.shell.drawer_height, 480.0);
        let (cell_w, cell_h) = crate::terminal::cell_metrics_pt(rt.state.terminal_size(false));
        let canvas = crate::state::shortcuts::DRAWER_CANVAS;
        let pane = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(canvas));
        let [_, _, w, h] = pane.unwrap().target;
        let fits = (
            ((w - 2.0 * crate::terminal::PAD_X) / cell_w) as u16,
            ((h - 2.0 * crate::terminal::PAD_Y) / cell_h) as u16,
        );
        assert_eq!(size(&mut rt.state, "two"), fits);
        assert!(fits.1 > drawer.1 + 8);
        assert_eq!(size(&mut rt.state, "one"), tile, "the tiles keep theirs");
        // So does one selected because the drawer's own closed.
        let two = rt.state.processes.remove(1);
        rt.state.bind_pty("one");
        assert_eq!(rt.state.terminal_cols_rows, tile);
        rt.state.processes.insert(1, two);
        settle(&mut rt);

        // The selected terminal stops with its tile when nothing else shows it.
        rt.state.shell.terminal_drawer_open = false;
        rt.state.bind_pty("one");
        settle(&mut rt);
        assert_eq!(rt.state.subscribed_pty_process.as_deref(), Some("one"));
        rt.state.unpin(&pin("one"));
        assert_eq!(rt.state.subscribed_pty_process, None);

        // A new terminal waits for the agent it was opened beside.
        let here = rt.state.selected_session_id.clone().unwrap();
        let elsewhere = ("elsewhere".to_owned(), "two".to_owned());
        rt.state.pins.pending_terminals = vec![elsewhere.clone(), (here, "one".into())];
        settle(&mut rt);
        assert_eq!(rt.state.pins.pending_terminals, [elsewhere]);
        assert!(rt.state.pins.holds(&pin("one")) && !rt.state.pins.holds(&pin("two")));

        // A terminal that closes takes its tile with it.
        rt.state.processes.retain(|p| p.pty_process_id != "three");
        settle(&mut rt);
        assert_eq!(kinds(&rt.state), [[vec![pin("one")]]]);
    }
}
