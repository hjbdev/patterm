//! `CommandPalette.vue` (Penpot Page 05 §3): a top-placed `Cmd+K` dialog over a `bg-black/65`
//! scrim with a 62px search row, grouped rows (`min-h-11`, highlighted `bg-muted`), right hints
//! and drill chevrons, and a `↑ ↓ Navigate · ↵ Select · Esc Close` footer.
//!
//! Built on `rune_kit::headless::Dialog` (modal focus trap, Escape and outside-click dismissal)
//! with a top-anchored layer box, `rune_kit::TextInput::plain()` for the query, and `ds` tokens.

use rune::{Color, El, Icon, KeyEvent, ScrollSpec, Shadow, Tx, col, el, icon, row, spacer, text};
use rune_kit::{Kit, TextInput, headless};

use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::palette::{PaletteGlyph, PaletteGroup, PalettePage, PaletteRow};

/// `max-h-[26rem]` result list.
pub const PALETTE_LIST_MAX_H: f32 = 416.0;
/// `max-w-[45%]` right-hand hint.
pub const PALETTE_HINT_MAX_W: f32 = 288.0;
/// `h-[62px]` search row.
const SEARCH_ROW_H: f32 = 62.0;

/// `max-w-[55%]` back chip of the 640px search row.
const BACK_CHIP_MAX_W: f32 = 352.0;

/// Lucide `sparkles` (`SELECTOR_ICONS.model`).
static SPARKLES: Icon = Icon {
    name: "sparkles",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/><path d="M20 3v4"/><path d="M22 5h-4"/><path d="M4 17v2"/><path d="M5 18H3"/></g>"#,
};

/// Lucide `brain` (`SELECTOR_ICONS.effort`).
static BRAIN: Icon = Icon {
    name: "brain",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5a3 3 0 1 0-5.997.125 4 4 0 0 0-2.526 5.77 4 4 0 0 0 .556 6.588A4 4 0 1 0 12 18Z"/><path d="M12 5a3 3 0 1 1 5.997.125 4 4 0 0 1 2.526 5.77 4 4 0 0 1-.556 6.588A4 4 0 1 1 12 18Z"/><path d="M15 13a4.5 4.5 0 0 1-3-4 4.5 4.5 0 0 1-3 4"/><path d="M17.599 6.5a3 3 0 0 0 .399-1.375"/><path d="M6.003 5.125A3 3 0 0 0 6.401 6.5"/><path d="M3.477 10.896a4 4 0 0 1 .585-.396"/><path d="M19.938 10.5a4 4 0 0 1 .585.396"/><path d="M6 18a4 4 0 0 1-1.967-.516"/><path d="M19.967 17.484A4 4 0 0 1 18 18"/></g>"#,
};

/// Lucide `shield-check` (`SELECTOR_ICONS.mode`).
static SHIELD_CHECK: Icon = Icon {
    name: "shield-check",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/></g>"#,
};

/// Lucide `zap` (`SELECTOR_ICONS.speed`).
static ZAP: Icon = Icon {
    name: "zap",
    view: 24.0,
    body: r#"<path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Lucide `sliders-horizontal`, for selectors without their own icon.
static SLIDERS_HORIZONTAL: Icon = Icon {
    name: "sliders-horizontal",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 4h-7"/><path d="M10 4H3"/><path d="M21 12h-9"/><path d="M8 12H3"/><path d="M21 20h-5"/><path d="M12 20H3"/><path d="M14 2v4"/><path d="M8 10v4"/><path d="M16 18v4"/></g>"#,
};

/// `SELECTOR_ICONS`, with the harnesses' reasoning selector names.
fn selector_icon(id: &str) -> &'static Icon {
    match id {
        "model" => &SPARKLES,
        "effort" | "reasoning" | "variant" | "thought_level" => &BRAIN,
        "mode" => &SHIELD_CHECK,
        "speed" => &ZAP,
        _ => &SLIDERS_HORIZONTAL,
    }
}

fn glyph_icon(glyph: &PaletteGlyph) -> Option<&'static Icon> {
    Some(match glyph {
        PaletteGlyph::Harness(h) => icons::harness_icon(h),
        PaletteGlyph::Status(_) | PaletteGlyph::None => return None,
        PaletteGlyph::Selector(id) => selector_icon(id),
        PaletteGlyph::Rename => &icons::PENCIL,
        PaletteGlyph::Copy => &icons::COPY,
        PaletteGlyph::Close => &icons::CLOSE,
        PaletteGlyph::Stop => &icons::CIRCLE_STOP,
        PaletteGlyph::NewConversation => &icons::MESSAGE_SQUARE_PLUS,
        PaletteGlyph::Review => &icons::GIT_COMPARE,
        PaletteGlyph::SessionContext => &icons::PANEL_RIGHT,
        PaletteGlyph::Rocket => &icons::ROCKET,
        PaletteGlyph::Todo => &icons::LIST_TODO,
        PaletteGlyph::Scratchpad => &icons::NOTEBOOK_PEN,
        PaletteGlyph::Worktree => &icons::GIT_BRANCH,
        PaletteGlyph::History => &icons::HISTORY,
        PaletteGlyph::Media => &icons::IMAGE,
        PaletteGlyph::Folder => &icons::FOLDER,
        PaletteGlyph::Terminal => &icons::SQUARE_TERMINAL,
        PaletteGlyph::GoTo => &icons::ARROW_UP_RIGHT,
        PaletteGlyph::Arrow => &icons::ARROW_RIGHT,
        PaletteGlyph::Settings => &icons::SETTINGS,
        PaletteGlyph::Usage => &icons::GAUGE,
        PaletteGlyph::Routines => &icons::CALENDAR_CLOCK,
        PaletteGlyph::Timer => &icons::TIMER,
        PaletteGlyph::Restart => &icons::ROTATE_CW,
    })
}

/// Palette keyboard with scroll-follow for the highlighted row.
pub fn handle_key(st: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let was_open = st.nav.palette.open;
    let consumed = st.palette_key(ev);
    if consumed {
        tx.instant();
        flush_copy(st, tx);
        if was_open && st.nav.palette.open {
            tx.scroll_into_view(format!("palette-row-{}", st.nav.palette.highlighted));
        }
    }
    consumed
}

/// Hands text a row asked to copy (Copy process ID) to the clipboard.
fn flush_copy(st: &mut AppState, tx: &mut Tx) {
    if let Some(text) = st.nav.palette.pending_copy.take() {
        tx.copy(text);
    }
}

/// How the rows of the visible list lay out their icon and trailing columns.
#[derive(Clone, Copy)]
struct RowLayout {
    /// Lists of plain choices, such as models, leave out the icon column.
    show_icons: bool,
    /// In a list of choices the current one is checked and the values line up.
    choice_list: bool,
}

fn palette_row(
    row_data: &PaletteRow,
    index: usize,
    highlighted: bool,
    armed: bool,
    layout: RowLayout,
) -> El {
    let c = ds::c();
    let label_color = if armed { c.danger } else { c.primary };
    let icon_color = if armed { c.danger } else { c.text_muted };

    let mut body = col().grow(1.0).min_w(0.0).child(
        // `rowLabel`: only rows that drill into a page drop their trailing ellipsis.
        text(if row_data.drills {
            row_data.label.trim_end_matches('…').to_owned()
        } else {
            row_data.label.clone()
        })
        .font(ty::ui_control())
        .color(label_color)
        .w_full()
        .truncate(),
    );
    if armed {
        body = body.child(
            text(
                row_data
                    .confirmation
                    .clone()
                    .unwrap_or_else(|| "Press Enter again to confirm. Esc to cancel.".into()),
            )
            .font(ty::caption())
            .color(c.text_muted)
            .wrap(),
        );
    } else if row_data.hint_below {
        if let Some(hint) = &row_data.hint {
            body = body.child(
                text(hint.clone())
                    .font(ty::meta_11())
                    .color(c.text_muted_80)
                    .w_full()
                    .truncate(),
            );
        }
    }

    let glyph = glyph_icon(&row_data.glyph).map(|g| {
        let color = if matches!(row_data.glyph, PaletteGlyph::Harness(_)) {
            c.text_soft
        } else {
            icon_color
        };
        icon(g, 16.0).color(color)
    });

    let mut r = row()
        .key(format!("palette-row-{index}"))
        .role("option")
        .label(row_data.label.clone())
        .w_full()
        .min_h(sz::TOUCH_MIN_H)
        .px(8.0)
        .py(6.0)
        .gap(10.0)
        .radius(r::MD)
        .center_y()
        .fill(if armed {
            c.danger.alpha(0.10)
        } else if highlighted {
            c.muted
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if highlighted {
            c.muted
        } else {
            c.muted.alpha(0.5)
        })
        .on_hover(move |st: &mut AppState| st.palette_hover(index))
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.palette_run_index(index);
            flush_copy(st, tx);
        })
        .children(
            layout
                .show_icons
                .then(|| col().w(16.0).h(16.0).center().children(glyph)),
        )
        .child(body);

    if !armed {
        if let Some(hint) = row_data.hint.as_ref().filter(|_| !row_data.hint_below) {
            r = r.child(
                text(hint.clone())
                    .font(ty::caption())
                    .color(c.text_muted)
                    // `max-w-[45%]` of the 640px row.
                    .max_w(PALETTE_HINT_MAX_W)
                    .truncate(),
            );
        }
        if highlighted {
            // `row.command.primary` on the highlighted row, such as Switch or Restart.
            if let Some(primary) = &row_data.primary {
                r = r.child(
                    text(primary.clone())
                        .font(ty::meta_11())
                        .color(c.text_muted)
                        .single_line(),
                );
            }
        }
        if row_data.current {
            r = r.child(
                icon(&icons::CHECK, 16.0)
                    .key(format!("palette-check-{index}"))
                    .label("Current")
                    .color(c.primary),
            );
        } else if row_data.actions && !row_data.drills {
            let command = row_data.id.clone();
            let title = row_data.label.trim_end_matches('…').trim().to_owned();
            r = r.child(
                row()
                    .key(format!("palette-actions-{index}"))
                    .role("button")
                    .label(format!("Actions for {title}"))
                    .w(sz::TOUCH_MIN_H)
                    .h(sz::TOUCH_MIN_H)
                    .center()
                    .radius(r::MD)
                    .hover_fill(c.muted)
                    .child(text("⋯").font(ty::ui_control()).color(c.primary))
                    .on_press(move |st: &mut AppState| {
                        st.palette_push(PalettePage::Actions {
                            command: command.clone(),
                            title: title.clone(),
                        });
                    }),
            );
        } else if row_data.drills {
            r = r.child(icon(&icons::CHEVRON_RIGHT, 16.0).color(c.text_muted.alpha(0.60)));
        } else if layout.choice_list {
            r = r.child(el().w(16.0).h(16.0));
        }
    }
    r
}

fn group_el(
    group: PaletteGroup,
    highlighted: usize,
    armed: Option<&str>,
    gi: usize,
    layout: RowLayout,
) -> El {
    let c = ds::c();
    let mut g = col().key(format!("palette-group-{gi}")).w_full().gap(0.0);
    if group.divider {
        // `mt-1 border-t border-border/60 pt-1`.
        g = g
            .mt(4.0)
            .pt(4.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], c.border.alpha(0.60));
    }
    if let Some(title) = group.title {
        g = g.child(
            text(title)
                .font(ty::label_11())
                .color(c.text_muted_80)
                .px(8.0)
                .pt(12.0)
                .pb(4.0)
                .w_full()
                .truncate(),
        );
    }
    g.children(group.rows.into_iter().map(|(i, row_data)| {
        let is_armed = armed == Some(row_data.id.as_str());
        palette_row(&row_data, i, i == highlighted, is_armed, layout)
    }))
}

/// One layer of Tailwind's `shadow-lg` (`0 10px 15px -3px`, `0 4px 6px -4px`, black at 10%).
fn shadow_lg(y: f32, blur: f32, spread: f32) -> Shadow {
    Shadow {
        x: 0.0,
        y,
        blur,
        spread,
        color: Color::BLACK.alpha(0.10),
        inset: false,
    }
}

/// Mounts the palette dialog into `layer` while open.
pub fn mount(s: &AppState, k: &Kit, vh: f32, mobile: bool, layer: &mut Vec<El>) {
    if !s.nav.palette.open {
        return;
    }
    let c = ds::c();
    let p = &s.nav.palette;
    let groups = s.palette_groups();
    let total: usize = groups.iter().map(|g| g.rows.len()).sum();
    let highlighted = p.highlighted.min(total.saturating_sub(1));
    let armed = p.armed.as_deref();

    let page = p.page();
    let on_page = p.on_page();
    // A page swaps the search glyph for its back chip (`bg-muted/60 py-1 pl-1.5 pr-2 text-xs`).
    let lead = if on_page {
        let title = page.title().to_owned();
        let parent = p
            .parent_page()
            .map(|page| page.title().to_owned())
            .filter(|title| !title.is_empty());
        let mut chip = row()
            .key("palette-back")
            .role("button")
            .label(format!("Back from {title}"))
            .min_w(0.0)
            .max_w(BACK_CHIP_MAX_W)
            .shrink()
            .gap(4.0)
            .py(4.0)
            .pl(6.0)
            .pr(8.0)
            .radius(r::MD)
            .center_y()
            .fill(c.muted.alpha(0.60))
            .hover_fill(c.muted)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.palette_pop();
            })
            .child(icon(&icons::CHEVRON_LEFT, 14.0).color(c.primary));
        if let Some(parent) = parent {
            chip = chip
                .child(
                    text(parent)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(icon(&icons::CHEVRON_RIGHT, 12.0).color(c.text_muted.alpha(0.60)));
        }
        chip.child(
            text(title)
                .font(ty::caption())
                .color(c.primary)
                .min_w(0.0)
                .truncate(),
        )
    } else {
        // The row is `text-muted-foreground`, so the search glyph is full muted, not dimmed.
        icon(&icons::SEARCH, 16.0)
            .key("palette-search-icon")
            .color(c.text_muted)
    };
    let placeholder = match page {
        PalettePage::Root => "Search or jump to…".to_owned(),
        PalettePage::Rename => "Agent name".to_owned(),
        PalettePage::Launch => "First message (optional)…".to_owned(),
        PalettePage::Entry(entry) => entry.placeholder.clone(),
        _ => "Filter…".to_owned(),
    };
    let input_label = if on_page {
        page.title().to_owned()
    } else {
        "Search or jump to".to_owned()
    };
    let search = row()
        .key("palette-search-row")
        .w_full()
        .h(SEARCH_ROW_H)
        .px(20.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border.alpha(0.70))
        .child(lead)
        .child(
            TextInput::new(&p.query)
                .plain()
                .placeholder(placeholder)
                .label(input_label)
                .text_style(ty::ui_row())
                .width(None)
                .height(SEARCH_ROW_H - 2.0)
                .autofocus()
                .spellcheck(false)
                .on_edit(|st: &mut AppState| &mut st.nav.palette.query)
                .on_change(|st: &mut AppState, _| st.palette_query_changed())
                .build(k)
                .key("palette-input")
                .grow(1.0)
                .min_w(0.0),
        );

    let visible = s.palette_visible();
    let layout = RowLayout {
        show_icons: visible.iter().any(|r| glyph_icon(&r.glyph).is_some()),
        choice_list: visible.iter().any(|r| r.current),
    };
    let mut list = col()
        .key("palette-list")
        .w_full()
        .min_h(0.0)
        .shrink()
        .max_h(PALETTE_LIST_MAX_H)
        .padding(8.0)
        .role("listbox")
        .label("Commands")
        .scroll(ScrollSpec::default());
    if total == 0 {
        let msg = if p.loading {
            "Loading commands…"
        } else {
            "No matching commands."
        };
        list = list.child(
            text(msg)
                .font(ty::ui_row())
                .color(c.text_muted)
                .padding(16.0)
                .wrap(),
        );
    } else {
        list = list.children(
            groups
                .into_iter()
                .enumerate()
                .map(|(gi, g)| group_el(g, highlighted, armed, gi, layout)),
        );
    }

    let enter_label = if armed.is_some() {
        "Confirm"
    } else if page.is_entry() {
        page.enter_verb()
    } else if visible.get(highlighted).is_some_and(|r| r.drills) {
        "Open"
    } else {
        "Select"
    };
    let row_actions = visible
        .get(highlighted)
        .is_some_and(|row| row.actions && armed.is_none());
    let hint = |label: String| {
        text(label)
            .font(ty::meta_11())
            .color(c.text_muted_80)
            .single_line()
    };
    let mut footer = row()
        .key("palette-footer")
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border.alpha(0.70))
        .child(hint("↑ ↓ Navigate".into()))
        .child(hint(format!("↵ {enter_label}")));
    if row_actions {
        footer = footer.child(hint("Tab Actions".into()));
    }
    let footer = footer.child(spacer()).child(hint(
        if armed.is_some() {
            "Esc Cancel"
        } else if on_page {
            "Esc Back"
        } else {
            "Esc Close"
        }
        .into(),
    ));

    let error = p.error.clone().map(|err| {
        row()
            .w_full()
            .px(20.0)
            .py(12.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], c.border.alpha(0.70))
            .child(text(err).font(ty::ui_row()).color(c.danger).wrap())
    });

    let max_h = (vh * 0.85 - 24.0).max(200.0);
    // `DialogContent`: `border bg-background shadow-lg`, so the `bg-muted` highlight stands
    // out against the darker `#151515` surface.
    let panel = col()
        .key("palette-panel")
        .w_full()
        .max_w(sz::COMMAND_PALETTE_W)
        .max_h(max_h)
        .min_h(0.0)
        .shrink()
        .radius(r::XL)
        .clip_soft(0.0)
        .fill(c.surface)
        .border(1.0, c.border)
        .box_shadow(shadow_lg(10.0, 15.0, -3.0))
        .box_shadow(shadow_lg(4.0, 6.0, -4.0))
        .on_any_press(crate::state::telemetry::observe_press)
        .on_key_preview(handle_key)
        .child(search)
        .child(list)
        .children(error)
        .child(footer)
        .token_motion(k.motion.overlay);

    let top = if mobile { 12.0 } else { (vh * 0.15).round() };
    headless::Dialog::new("palette")
        .open(true)
        .label("Search or jump to")
        .scrim(
            el().fill(Color::BLACK.alpha(0.65))
                .token_motion(k.motion.overlay),
        )
        .layer_box(col().items_center().px(12.0).pt(top).pb(12.0))
        .content(panel)
        .on_close(|st: &mut AppState| st.close_palette())
        .build(layer);
}

#[cfg(test)]
mod tests {
    use patterm_protocol::conversation::{ControlOption, ControlSelector};
    use rune::{Env, Key, Mods, Runtime};

    use super::*;
    use crate::state::conversation::ConversationUiState;
    use crate::state::palette::{PaletteAction, ServerCommand, ServerInput, ServerTarget};
    use crate::state::{MobileScreen, Tab};

    /// The demo agent with its conversation's Model, Reasoning and Mode selectors, and the
    /// palette open over it.
    fn palette_over_conversation() -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.mobile_screen = MobileScreen::Detail;
        state.tab = Tab::Conversation;
        state.conversation = ConversationUiState::demo_interactive();
        if let Some(snapshot) = state.conversation.snapshot.as_mut() {
            snapshot.controls.selectors.push(ControlSelector {
                id: "mode".into(),
                label: "Mode".into(),
                value: "ask".into(),
                options: [("ask", "Ask first"), ("auto", "Auto-accept")]
                    .into_iter()
                    .map(|(value, label)| ControlOption {
                        value: value.into(),
                        label: label.into(),
                        description: None,
                    })
                    .collect(),
            });
        }
        state.open_palette();
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        rt
    }

    fn press(rt: &mut Runtime<AppState>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        settle(rt);
    }

    fn row_index(rt: &Runtime<AppState>, label: &str) -> usize {
        rt.state
            .palette_visible()
            .iter()
            .position(|r| r.label == label)
            .unwrap_or_else(|| panic!("{label} row"))
    }

    fn shown(rt: &Runtime<AppState>, text: &str) -> bool {
        rt.elements()
            .into_iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(text))
    }

    #[test]
    fn conversation_catalogue_lists_settings_and_session_actions() {
        let rt = palette_over_conversation();
        let rows = rt.state.palette_rows();
        let current: Vec<&str> = rows
            .iter()
            .filter(|r| r.section == crate::state::palette::PaletteSection::Current)
            .map(|r| r.label.as_str())
            .collect();
        for label in [
            "Open session context",
            "Model",
            "Reasoning",
            "Mode",
            "Rename agent…",
            "Copy process ID",
            "Close agent",
        ] {
            assert!(current.contains(&label), "{label} in {current:?}");
        }
        let model = rows.iter().find(|r| r.label == "Model").expect("model row");
        assert!(model.drills, "selectors drill into their choices");
        assert_eq!(model.hint.as_deref(), Some("gpt-5.4"));
        let mode = rows.iter().find(|r| r.label == "Mode").expect("mode row");
        assert_eq!(mode.hint.as_deref(), Some("Ask first"));
        let close = rows
            .iter()
            .find(|r| r.label == "Close agent")
            .expect("close row");
        assert_eq!(
            close.action,
            PaletteAction::CloseAgent("sess_rune_spike".into())
        );
        let pos = |l: &str| current.iter().position(|x| *x == l).unwrap();
        assert!(
            pos("Model") < pos("Rename agent…"),
            "selectors sit before Rename"
        );
        assert!(
            pos("Copy process ID") < pos("Close agent"),
            "Close comes last"
        );

        // The selectors and Close sit behind `border-border/60` dividers.
        let groups = rt.state.palette_groups();
        assert!(
            groups
                .iter()
                .any(|g| g.divider && g.rows.iter().any(|(_, r)| r.label == "Model"))
        );
        assert!(
            groups
                .iter()
                .any(|g| g.divider && g.rows.iter().any(|(_, r)| r.label == "Close agent"))
        );
        for row in ["Model", "Mode", "Close agent"] {
            assert!(shown(&rt, row), "{row} rendered");
        }
    }

    #[test]
    fn model_page_checks_the_current_choice_pops_back_and_applies() {
        let mut rt = palette_over_conversation();
        let model = row_index(&rt, "Model");
        rt.state.nav.palette.highlighted = model;
        press(&mut rt, Key::Enter);
        assert!(matches!(
            rt.state.nav.palette.page(),
            PalettePage::Selector { id, .. } if id.as_str() == "model"
        ));
        assert!(rt.state.nav.palette.open);
        assert!(
            find(&rt, "palette-back").is_some(),
            "breadcrumb chip replaces the search glyph"
        );
        assert!(find(&rt, "palette-search-icon").is_none());
        // The page opens on the current model, checked.
        let current = rt.state.palette_visible();
        assert_eq!(current[rt.state.nav.palette.highlighted].label, "gpt-5.4");
        let check = format!("palette-check-{}", rt.state.nav.palette.highlighted);
        assert!(find(&rt, &check).is_some(), "current model checked");
        assert_eq!(
            current.iter().filter(|r| r.current).count(),
            1,
            "only the current choice is checked"
        );

        // Backspace in an empty query pops back, restoring the highlight.
        press(&mut rt, Key::Backspace);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Root);
        assert_eq!(rt.state.nav.palette.highlighted, model);
        assert!(find(&rt, "palette-search-icon").is_some());

        // Escape pops a page too, and only then closes the palette.
        press(&mut rt, Key::Enter);
        assert_ne!(rt.state.nav.palette.page(), &PalettePage::Root);
        press(&mut rt, Key::Escape);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Root);
        assert!(rt.state.nav.palette.open);

        // Pressing the chip goes back as well.
        press(&mut rt, Key::Enter);
        let [x, y, w, h] = find(&rt, "palette-back").expect("chip").target;
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Root);

        // Enter on another model applies it and closes the palette.
        press(&mut rt, Key::Enter);
        let sonnet = row_index(&rt, "sonnet");
        rt.state.nav.palette.highlighted = sonnet;
        press(&mut rt, Key::Enter);
        assert!(!rt.state.nav.palette.open);
        let model = rt
            .state
            .conversation
            .selectors()
            .iter()
            .find(|s| s.id == "model")
            .expect("model selector");
        assert_eq!(model.value, "sonnet");

        // Escape on the catalogue closes it.
        rt.state.open_palette();
        settle(&mut rt);
        press(&mut rt, Key::Escape);
        assert!(!rt.state.nav.palette.open);
    }

    #[test]
    fn rename_page_takes_the_new_title() {
        let mut rt = palette_over_conversation();
        rt.state.nav.palette.highlighted = row_index(&rt, "Rename agent…");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Rename);
        assert_eq!(rt.state.nav.palette.query.text, "Rune Frontend Spike");
        rt.state.nav.palette.query = rune::TextEdit::new("Palette pass");
        settle(&mut rt);
        assert!(shown(&rt, "Rename to “Palette pass”"));
        press(&mut rt, Key::Enter);
        assert!(!rt.state.nav.palette.open);
        assert_eq!(
            rt.state
                .sessions
                .iter()
                .find(|s| s.id == "sess_rune_spike")
                .map(|s| s.title.as_str()),
            Some("Palette pass")
        );
    }

    #[test]
    fn tab_opens_a_drill_row_and_shift_tab_returns_to_the_catalogue() {
        let mut rt = palette_over_conversation();
        let model = row_index(&rt, "Model");
        rt.state.nav.palette.highlighted = model;
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(
            matches!(rt.state.nav.palette.page(), PalettePage::Selector { id, .. } if id.as_str() == "model"),
            "Tab opens the highlighted selector without running an ordinary row"
        );

        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        settle(&mut rt);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Root);
        assert!(rt.state.nav.palette.open);
        assert_eq!(
            rt.state.nav.palette.highlighted, model,
            "the row keeps focus"
        );

        // Tab on an ordinary row leaves the page alone.
        let ordinary = row_index(&rt, "Open session context");
        rt.state.nav.palette.highlighted = ordinary;
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Root);
        assert!(rt.state.nav.palette.open);
        assert_eq!(rt.state.nav.palette.highlighted, ordinary);
    }

    #[test]
    fn second_ctrl_k_passes_through_to_a_visible_terminal() {
        let mut state = AppState::demo();
        state.mobile_screen = MobileScreen::Detail;
        state.tab = Tab::Terminal;
        state.selected_pty_id = Some("pty_demo".into());
        state.open_palette();
        let ctrl_k = KeyEvent {
            key: Key::Command('k'),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        };
        assert!(state.palette_key(&ctrl_k));
        assert!(
            !state.nav.palette.open,
            "Ctrl+K on the empty catalogue leaves it open over the terminal"
        );

        // Meta/Command+K never passes through, even with a terminal visible.
        state.open_palette();
        let cmd_k = KeyEvent {
            key: Key::Command('k'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert!(state.palette_key(&cmd_k));
        assert!(!state.nav.palette.open);
    }

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    #[test]
    fn panel_uses_background_surface_full_muted_search_and_vue_hints() {
        let mut state = AppState::demo();
        state.mobile_screen = MobileScreen::Detail;
        state.open_palette();
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        let c = ds::c();
        let panel = find(&rt, "palette-dialog").expect("palette panel");
        assert_eq!(panel.fill, c.surface, "bg-background, not popover");
        let glyph = find(&rt, "palette-search-icon").expect("search glyph");
        assert_eq!(glyph.text_color.unwrap_or(glyph.fill), c.text_muted);

        let rows = rt.state.palette_rows();
        let context = rows
            .iter()
            .find(|r| r.label == "Open session context")
            .expect("session context row");
        assert_eq!(
            context.hint.as_deref(),
            Some("Worktrees, todos, scratchpads, and links")
        );
        let hint = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.text.as_deref() == context.hint.as_deref())
            .expect("hint shown");
        assert!(hint.target[2] <= PALETTE_HINT_MAX_W + 0.5);
    }

    #[test]
    fn catalogue_offers_app_destinations_launch_entries_and_restart() {
        let rt = palette_over_conversation();
        let rows = rt.state.palette_rows();
        for label in [
            "Launch agent…",
            "Resume conversation…",
            "New todo",
            "New scratchpad",
            "New project",
            "Usage",
            "Automations",
            "Settings",
            "Set timer…",
            "Restart agent",
        ] {
            assert!(rows.iter().any(|r| r.label == label), "{label} row");
        }
        let launch = rows.iter().find(|r| r.label == "Launch agent…").unwrap();
        assert!(launch.drills, "the launch row opens its page");
        assert!(matches!(&launch.action, PaletteAction::OpenLaunch));
        let settings = rows.iter().find(|r| r.label == "Settings").unwrap();
        assert!(matches!(&settings.action, PaletteAction::OpenSettings));
        // The demo agent is at a permission prompt, so restarting it asks first.
        let restart = rows.iter().find(|r| r.label == "Restart agent").unwrap();
        assert!(
            restart.confirmation.is_some(),
            "a responding agent confirms before restarting"
        );
    }

    #[test]
    fn settings_row_opens_settings() {
        let mut rt = palette_over_conversation();
        rt.state.nav.palette.highlighted = row_index(&rt, "Settings");
        press(&mut rt, Key::Enter);
        assert!(!rt.state.nav.palette.open);
        assert_eq!(rt.state.tab, Tab::Settings);
    }

    #[test]
    fn launch_page_chooses_a_harness_and_takes_a_first_message() {
        let mut rt = palette_over_conversation();
        rt.state.nav.palette.highlighted = row_index(&rt, "Launch agent…");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Launch);
        for label in ["Agent", "Preset", "Runs in"] {
            assert!(shown(&rt, label), "{label} setting row");
        }

        rt.state.nav.palette.highlighted = row_index(&rt, "Agent");
        press(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.nav.palette.page(),
            &PalettePage::LaunchField(crate::state::palette::PaletteLaunchField::Harness)
        );
        rt.state.nav.palette.highlighted = row_index(&rt, "Codex");
        press(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.nav.palette.page(),
            &PalettePage::Launch,
            "a choice returns to the launch page"
        );
        assert!(shown(&rt, "Launch Codex"), "the launch follows the harness");

        // The input is the first message, not a filter.
        rt.state.nav.palette.query = rune::TextEdit::new("port the palette");
        settle(&mut rt);
        let visible = rt.state.palette_visible();
        assert!(visible.iter().any(|r| r.label == "Launch Codex"));
        assert!(visible.iter().any(|r| r.label == "Agent"));

        rt.state.shell.launch_prompt = rune::TextEdit::new("separate composer draft");
        rt.state.nav.palette.highlighted = row_index(&rt, "Launch Codex");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.shell.launch_prompt.text, "separate composer draft");
        assert!(
            rt.state
                .sessions
                .iter()
                .any(|s| s.title == "port the palette")
        );
    }

    #[test]
    fn timer_page_parses_a_duration_and_keeps_a_typo_inline() {
        let mut rt = palette_over_conversation();
        rt.state.nav.palette.highlighted = row_index(&rt, "Set timer…");
        press(&mut rt, Key::Enter);
        assert!(matches!(
            rt.state.nav.palette.page(),
            PalettePage::Entry(entry) if entry.kind == crate::state::palette::PaletteEntryKind::Timer
        ));
        let presets = rt.state.palette_visible();
        assert_eq!(presets.len(), 5, "30s, 1m, 5m, 15m and 1h presets");
        assert!(presets.iter().any(|r| r.label == "5 minutes"));

        rt.state.nav.palette.query = rune::TextEdit::new("nope");
        settle(&mut rt);
        press(&mut rt, Key::Enter);
        assert!(rt.state.nav.palette.open, "a typo stays on the page");
        assert_eq!(
            rt.state.nav.palette.error.as_deref(),
            Some("Enter a duration like 30s, 5m, or 1h.")
        );

        rt.state.nav.palette.query = rune::TextEdit::new("10m check the build");
        settle(&mut rt);
        assert!(shown(&rt, "Set timer for 10 minutes"));
        press(&mut rt, Key::Enter);
        assert!(!rt.state.nav.palette.open);
    }

    #[test]
    fn conversations_page_lists_saved_conversations() {
        let mut rt = palette_over_conversation();
        rt.state.nav.palette.highlighted = row_index(&rt, "Resume conversation…");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.nav.palette.page(), &PalettePage::Conversations);
        let rows = rt.state.palette_visible();
        assert!(
            !rows.is_empty(),
            "the demo project's history has conversations"
        );
        assert!(
            rows.iter()
                .all(|row| matches!(&row.action, PaletteAction::ResumeConversation(_))),
            "each row resumes one conversation"
        );
    }

    #[test]
    fn server_rows_open_actions_and_their_entry_pages() {
        let mut rt = palette_over_conversation();
        rt.state.nav.palette.server_commands = vec![ServerCommand {
            id: "navigate:process:proj_patterm:proc_dev".into(),
            label: "Dev server".into(),
            group: "process".into(),
            kind: "navigate".into(),
            target: Some(ServerTarget {
                kind: "process".into(),
                project_id: "proj_patterm".into(),
                process_id: Some("proc_dev".into()),
            }),
            actions: vec![
                ServerCommand {
                    id: "process:rename:proc_dev".into(),
                    label: "Rename process…".into(),
                    group: "process".into(),
                    kind: "backend".into(),
                    input: Some(ServerInput {
                        kind: "text".into(),
                        title: "Rename process".into(),
                        placeholder: Some("Process name".into()),
                        value: Some("Dev server".into()),
                    }),
                    ..ServerCommand::default()
                },
                ServerCommand {
                    id: "process:close:proc_dev".into(),
                    label: "Close process".into(),
                    confirmation: Some("This stops the process.".into()),
                    confirm_verb: Some("close it".into()),
                    group: "process".into(),
                    kind: "backend".into(),
                    ..ServerCommand::default()
                },
            ],
            ..ServerCommand::default()
        }];
        settle(&mut rt);

        rt.state.nav.palette.highlighted = row_index(&rt, "Dev server");
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(matches!(
            rt.state.nav.palette.page(),
            PalettePage::Actions { command, .. } if command.as_str() == "navigate:process:proj_patterm:proc_dev"
        ));
        assert!(shown(&rt, "Rename process"), "drill rows drop the ellipsis");
        assert!(shown(&rt, "Close process"));

        // A text action opens its entry page, seeded with the current value.
        rt.state.nav.palette.highlighted = row_index(&rt, "Rename process…");
        press(&mut rt, Key::Enter);
        assert!(matches!(
            rt.state.nav.palette.page(),
            PalettePage::Entry(entry) if entry.command == "process:rename:proc_dev"
        ));
        assert_eq!(rt.state.nav.palette.query.text, "Dev server");
        rt.state.nav.palette.query = rune::TextEdit::new("Build server");
        settle(&mut rt);
        press(&mut rt, Key::Enter);
        assert!(!rt.state.nav.palette.open, "the action runs and closes");

        // Destructive actions arm first and disarm on Escape.
        rt.state.open_palette();
        settle(&mut rt);
        rt.state.nav.palette.highlighted = row_index(&rt, "Dev server");
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        settle(&mut rt);
        rt.state.nav.palette.highlighted = row_index(&rt, "Close process");
        press(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.nav.palette.armed.as_deref(),
            Some("process:close:proc_dev")
        );
        assert!(rt.state.nav.palette.open);
        assert!(shown(
            &rt,
            "This stops the process. Press Enter again to close it. Esc to cancel."
        ));
        press(&mut rt, Key::Escape);
        assert!(rt.state.nav.palette.open, "Escape only disarms");
        assert!(rt.state.nav.palette.armed.is_none());
    }
}
