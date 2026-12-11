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
use crate::state::palette::{PaletteGlyph, PaletteGroup, PaletteRow};

/// `max-h-[26rem]` result list.
pub const PALETTE_LIST_MAX_H: f32 = 416.0;
/// `max-w-[45%]` right-hand hint.
pub const PALETTE_HINT_MAX_W: f32 = 288.0;
/// `h-[62px]` search row.
const SEARCH_ROW_H: f32 = 62.0;

fn glyph_icon(glyph: &PaletteGlyph) -> Option<&'static Icon> {
    Some(match glyph {
        PaletteGlyph::Harness(h) => icons::harness_icon(h),
        PaletteGlyph::Status(_) => return None,
        PaletteGlyph::Stop => &icons::CIRCLE_STOP,
        PaletteGlyph::NewConversation => &icons::MESSAGE_SQUARE_PLUS,
        PaletteGlyph::Review => &icons::GIT_COMPARE,
        PaletteGlyph::SessionContext => &icons::PANEL_RIGHT,
        PaletteGlyph::Rocket => &icons::ROCKET,
        PaletteGlyph::Todo => &icons::LIST_TODO,
        PaletteGlyph::Scratchpad => &icons::NOTEBOOK_PEN,
        PaletteGlyph::Worktree => &icons::GIT_BRANCH,
        PaletteGlyph::History => &icons::HISTORY,
        PaletteGlyph::Folder => &icons::FOLDER,
        PaletteGlyph::Terminal => &icons::SQUARE_TERMINAL,
        PaletteGlyph::GoTo => &icons::ARROW_UP_RIGHT,
        PaletteGlyph::Arrow => &icons::ARROW_RIGHT,
    })
}

/// Palette keyboard with scroll-follow for the highlighted row.
pub fn handle_key(st: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let was_open = st.nav.palette.open;
    let consumed = st.palette_key(ev);
    if consumed {
        tx.instant();
        if was_open && st.nav.palette.open {
            tx.scroll_into_view(format!("palette-row-{}", st.nav.palette.highlighted));
        }
    }
    consumed
}

fn palette_row(row_data: &PaletteRow, index: usize, highlighted: bool, armed: bool) -> El {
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
            text("Press Enter again to confirm. Esc to cancel.")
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
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.palette_run_index(index);
        })
        .child(col().w(16.0).h(16.0).center().children(glyph))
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
        if row_data.drills {
            r = r.child(icon(&icons::CHEVRON_RIGHT, 16.0).color(c.text_muted.alpha(0.60)));
        }
    }
    r
}

fn group_el(group: PaletteGroup, highlighted: usize, armed: Option<&str>, gi: usize) -> El {
    let c = ds::c();
    let mut g = col().key(format!("palette-group-{gi}")).w_full().gap(0.0);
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
        palette_row(&row_data, i, i == highlighted, is_armed)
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

    let search = row()
        .key("palette-search-row")
        .w_full()
        .h(SEARCH_ROW_H)
        .px(20.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border.alpha(0.70))
        // The row is `text-muted-foreground`, so the search glyph is full muted, not dimmed.
        .child(
            icon(&icons::SEARCH, 16.0)
                .key("palette-search-icon")
                .color(c.text_muted),
        )
        .child(
            TextInput::new(&p.query)
                .plain()
                .placeholder("Search or jump to…")
                .label("Search or jump to")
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
                .map(|(gi, g)| group_el(g, highlighted, armed, gi)),
        );
    }

    let enter_label = if armed.is_some() {
        "Confirm"
    } else if s
        .palette_visible()
        .get(highlighted)
        .is_some_and(|r| r.drills)
    {
        "Open"
    } else {
        "Select"
    };
    let hint = |label: String| {
        text(label)
            .font(ty::meta_11())
            .color(c.text_muted_80)
            .single_line()
    };
    let footer = row()
        .key("palette-footer")
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border.alpha(0.70))
        .child(hint("↑ ↓ Navigate".into()))
        .child(hint(format!("↵ {enter_label}")))
        .child(spacer())
        .child(hint(
            if armed.is_some() {
                "Esc Cancel"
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
    use rune::{Env, Runtime};

    use super::*;
    use crate::state::MobileScreen;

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
}
