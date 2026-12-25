//! Bottom terminal drawer docked inside the desktop workspace card (`TerminalDrawer.vue`):
//! a `h-9` tab strip of the project's processes with `+`, pop-out and hide actions, over the
//! GPU terminal surface.

use rune::{Color, Cursor, Drag, El, Orientation, Phase, TextStyle, Tx, col, el, icon, row, text};

use crate::components;
use crate::ds::{self, icons, r, ty};
use crate::state::AppState;
use crate::state::drawer_height;
use crate::state::palette::command_port;
use crate::state::shortcuts::DRAWER_CANVAS;
use crate::state::tiling::PinKind;

/// `card_h` is the height of the workspace card it docks in.
pub fn view(s: &AppState, touch: bool, card_h: f32) -> El {
    let c = ds::c();
    let height = s.shown_drawer_height(card_h);
    let procs = s.project_processes();
    let active_pty = s.drawer_pty();
    let active = procs.iter().find(|p| active_pty == Some(p.pty_process_id.as_str())).copied();

    let tabs = row()
        .key("term-drawer-tabs")
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .children(procs.iter().map(|p| {
            let selected = active.is_some_and(|a| a.id == p.id);
            let pty = p.pty_process_id.clone();
            let close_id = p.id.clone();
            let menu_id = p.id.clone();
            // The agent that started it, by name (`ownerOf`).
            let owner = p
                .owner_process_id
                .as_deref()
                .and_then(|owner| s.sessions.iter().find(|x| x.process_id == owner))
                .map(|x| x.title.clone());
            let kind = PinKind::Terminal(p.pty_process_id.clone());
            let tab = row()
                .key(format!("term-drawer-tab-{}", p.id))
                .hover_group()
                .role("tab")
                .label(p.name.clone())
                .checked(selected)
                .focusable(true)
                .h(28.0)
                .max_w(224.0)
                .min_w(0.0)
                .pl(8.0)
                .pr(24.0)
                .gap(6.0)
                .radius(r::TAB)
                .center_y()
                .fill(if selected {
                    c.primary.alpha(0.10)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if selected {
                    c.primary.alpha(0.10)
                } else {
                    c.muted.alpha(0.50)
                })
                .on_secondary_press_local(move |st: &mut AppState, ev, _| {
                    st.open_sidebar_process_menu(&menu_id, ev.window(), ev.touch());
                })
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.select_drawer_pty(&pty);
                })
                .child(components::status_dot(p.activity))
                .child(
                    text(p.name.clone())
                        .font(TextStyle::new(12.5, 400.0).lh(17.0))
                        .color(if selected { c.primary } else { c.text_muted })
                        .group_color(c.primary)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .children(command_port(&p.command).map(|port| {
                    // `font-mono text-[11px]`.
                    text(format!(":{port}"))
                        .font(TextStyle::new(11.0, 400.0).mono().lh(16.0))
                        .color(c.text_muted)
                        .single_line()
                }))
                .children(owner.map(|owner| {
                    text(format!("· {owner}"))
                        .font(TextStyle::new(11.0, 400.0).lh(16.0))
                        .color(c.text_muted)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                }))
                .children(p.host.as_deref().map(components::host_badge))
                .child(
                    row()
                        .key(format!("term-drawer-close-{}", p.id))
                        .pin(None, Some(5.0), Some(2.0), None)
                        .role("button")
                        .label(format!("Close {}", p.name))
                        .help("Close terminal")
                        .focusable(true)
                        .w(18.0)
                        .h(18.0)
                        .radius(r::BASE)
                        .center()
                        .group_opacity(if selected { 0.7 } else { 0.0 }, 1.0)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(c.chip_hover)
                        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                            tx.instant();
                            st.ask_close_process(&close_id);
                        })
                        .child(icon(&icons::CLOSE, 12.0).color(c.text_muted)),
                );
            super::tiling::draggable(s, tab, kind)
        }))
        .child(drawer_btn(
            "term-drawer-new",
            &icons::PLUS,
            "New terminal",
            14.0,
            |st| {
                st.spawn_drawer_terminal();
            },
        ));

    let header = row()
        .key("term-drawer-header")
        .w_full()
        .h(36.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(tabs)
        .children(active.map(|_| {
            drawer_btn("term-drawer-find", &icons::SEARCH, "Find in terminal", 14.0, |st| {
                let open = !st.terminal.ui.search.open;
                st.terminal.toggle_search(open);
            })
        }))
        .children(active.filter(|_| s.pins_available()).map(|p| {
            let kind = PinKind::Terminal(p.pty_process_id.clone());
            drawer_btn(
                "term-drawer-pin",
                &icons::PIN,
                "Pin beside the conversation",
                14.0,
                move |st| st.pin(kind.clone()),
            )
        }))
        .children(active.map(|_| {
            drawer_btn(
                "term-drawer-popout",
                &icons::MAXIMIZE_2,
                "Open terminal full page",
                14.0,
                |st| st.pop_out_drawer_terminal(),
            )
        }))
        .child(drawer_btn(
            "term-drawer-hide",
            &icons::CHEVRON_DOWN,
            "Hide terminals",
            16.0,
            |st| st.shell.terminal_drawer_open = false,
        ));

    let away = active_pty.and_then(|pty| s.away_terminal_host(pty));
    let body_inner = if active.is_some() || away.is_some() {
        super::terminal::canvas(s, DRAWER_CANVAS, None, false, touch)
    } else {
        col()
            .key("term-drawer-empty")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .padding(16.0)
            .gap(10.0)
            .center()
            .child(
                text("No terminals running in this view.")
                    .font(TextStyle::new(13.0, 400.0).lh(18.0))
                    .color(c.text_muted)
                    .single_line(),
            )
            .children(s.selected_project_id.is_some().then(|| {
                row()
                    .key("term-drawer-open")
                    .role("button")
                    .label("Open a terminal")
                    .focusable(true)
                    .h(32.0)
                    .px(12.0)
                    .gap(6.0)
                    .radius(r::MD)
                    .center_y()
                    .fill(Color::TRANSPARENT)
                    .border(1.0, c.border)
                    .hover_fill(c.muted)
                    .press_scale(0.98)
                    .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                        tx.instant();
                        st.spawn_drawer_terminal();
                    })
                    .child(icon(&icons::SQUARE_TERMINAL, 14.0).color(c.primary))
                    .child(
                        text("Open a terminal").font(ty::compact()).color(c.primary).single_line(),
                    )
            }))
    };

    let search_open = active.is_some() && s.terminal.ui.search.open;
    let body = col()
        .key("term-drawer-body")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .children(away.map(super::terminal::away_notice))
        .children(
            search_open.then(|| super::terminal::search_bar(s, None, crate::ds::patterm_kit())),
        )
        .child(body_inner)
        .children(
            (touch && s.terminal_controlling && active.is_some() && !search_open)
                .then(|| super::terminal_touch::bar(s, crate::ds::patterm_kit())),
        );

    col()
        .key("terminal-drawer")
        .animated_changes()
        .transition(rune::Transition::offset(0.0, 40.0).combined(rune::Transition::opacity()))
        .transition_motion(crate::motion::SHELF_GLIDE, crate::motion::sheet_exit())
        .enter_in_instant()
        .role("region")
        .label("Terminals")
        .w_full()
        .h(height)
        .min_h(height)
        .fill(c.surface)
        // `TerminalDrawer.vue:4`: `border-t border-white/[0.08]`.
        .border_sides([1.0, 0.0, 0.0, 0.0], Color::WHITE.alpha(0.08))
        .child(header)
        .child(body)
        .child(resize_handle(s, card_h))
}

/// `TerminalDrawer.vue`'s resize handle on the drawer's top edge: drag it, step it with the
/// arrow keys, Home and End, or double-click it to reset. Escape puts the height back.
fn resize_handle(s: &AppState, card_h: f32) -> El {
    let line = Color::WHITE.alpha(if s.shell.drawer_refit_at.is_some() {
        0.25
    } else {
        0.0
    });
    row()
        .key("term-drawer-resize")
        .role("separator")
        .orientation(Orientation::Horizontal)
        .label("Resize terminals drawer")
        .range_value(
            f64::from(s.shown_drawer_height(card_h)),
            f64::from(drawer_height::MIN),
            f64::from(drawer_height::MAX),
        )
        .pin(Some(0.0), Some(-4.0), Some(0.0), None)
        .h(8.0)
        .center_y()
        .cursor(Cursor::ResizeRow)
        .hover_group()
        .instant_changes()
        .on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| {
            resize_drag(st, d, tx.clock(), card_h);
        })
        .on_step(move |st: &mut AppState, steps: i32, tx: &mut Tx| {
            tx.instant();
            let from = st.shown_drawer_height(card_h);
            let to = from + steps as f32 * drawer_height::STEP;
            st.set_drawer_height(to.min(drawer_height::fit(card_h)));
        })
        .on_step_limit(move |st: &mut AppState, to_max: bool, tx: &mut Tx| {
            tx.instant();
            let to = if to_max {
                drawer_height::MAX
            } else {
                drawer_height::MIN
            };
            st.set_drawer_height(to);
        })
        .child(
            el().w_full()
                .h(1.0)
                .fill(line)
                .group_fill(if s.shell.drawer_refit_at.is_some() {
                    line
                } else {
                    Color::WHITE.alpha(0.15)
                })
                .a11y_hidden(),
        )
}

fn resize_drag(st: &mut AppState, d: &mut Drag, now: f64, card_h: f32) {
    match d.phase {
        Phase::Down => {
            d.data = st.shell.drawer_height;
            st.begin_drawer_resize(now);
        }
        Phase::Move => {
            let from = d.data.min(drawer_height::fit(card_h));
            st.drag_drawer_height(from - d.dy, card_h, now);
        }
        Phase::Up => {
            let dragged = st.shown_drawer_height(card_h);
            if d.cancelled() {
                st.set_drawer_height(d.data);
            } else if d.clicks >= 2 && d.dy.abs() < 4.0 {
                st.set_drawer_height(drawer_height::DEFAULT);
            }
            st.end_drawer_resize();
            // Otherwise the new height's layout sizes the terminal.
            if st.shown_drawer_height(card_h) == dragged {
                st.refit_terminal();
            }
        }
    }
}

/// A 28×28 `rounded-tab` ghost action in the drawer header.
fn drawer_btn(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    glyph_size: f32,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .w(28.0)
        .h(28.0)
        .radius(r::TAB)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.50))
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(glyph, glyph_size).color(c.text_muted))
}
