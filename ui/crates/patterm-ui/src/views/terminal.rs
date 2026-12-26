//! Live GPU-composited terminal view backed by `TERM_SLOT` and v3 binary PTY frames.

use std::rc::Rc;

use rune::{
    ClipboardContent, Cursor, El, Ime, ImePurpose, Key, KeyEvent, Phase, PointerButton, Tx, col,
    el, icon, row, spacer, text,
};
use rune_kit::{ControlSize, FindBar, FindBarAppearance, Kit};

use crate::activity::AgentActivity;
use crate::components::{self, forms};
use crate::ds::{self, icons, r, sz, ty};
use crate::net::UploadFile;
use crate::state::AppState;
use crate::state::browser::BROWSER_FRAME;
use crate::state::shortcuts::{DRAWER_CANVAS, PAGE_CANVAS};
use crate::state::terminal::{MousePhase, terminal_tag};
use crate::state::tiling::{PINNED_TERMINAL, PinKind};
use crate::terminal::{PAD_X, PAD_Y, TERM_SLOT, Terminal, cell_metrics_pt};
use crate::views::message_text;

/// `touch` shows the touch bar, whose line takes the typing instead of the terminal.
pub fn view(s: &AppState, k: &Kit, mobile: bool, touch: bool) -> El {
    let c = ds::c();
    let active_pty = s.selected_pty_id.as_deref();
    let active_proc = s.processes.iter().find(|p| active_pty == Some(p.pty_process_id.as_str()));

    // Vue `TerminalPage.vue:37-40` & Penpot Page 04: `h-9` (36px), `border-b white/[0.06]`,
    // RowStatus + `14/500` name + right ghost `h-7` (28px) action buttons with 14px icons.
    let mut header = row()
        .key("term-header")
        .w_full()
        .min_w(0.0)
        .h(if mobile { 44.0 } else { sz::TERMINAL_HEADER_H })
        .px(if mobile { 8.0 } else { 14.0 })
        .gap(8.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell);

    if mobile {
        header = header.child(super::mobile_back_btn());
    }

    if let Some(proc_item) = active_proc {
        header = header.child(components::status_dot(AgentActivity::Idle)).child(
            text(proc_item.name.clone())
                .font(ty::ui_control())
                .color(c.primary)
                .shrink()
                .truncate(),
        );
    }

    let proj_procs: Vec<_> = s
        .processes
        .iter()
        .filter(|p| s.selected_project_id.as_deref().is_none_or(|pid| p.project_id == pid))
        .take(if mobile { 2 } else { 5 })
        .collect();
    if proj_procs.len() > 1 {
        let pty_chips =
            row().gap(4.0).min_w(0.0).center_y().children(proj_procs.into_iter().map(|p| {
                let selected = active_pty == Some(p.pty_process_id.as_str());
                let pty_id = p.pty_process_id.clone();
                row()
                    .key(format!("term-tab-{}", p.id))
                    .role("tab")
                    .label(p.name.clone())
                    .focusable(true)
                    .h(24.0)
                    .px(8.0)
                    .radius(r::TAB)
                    .center_y()
                    .fill(if selected {
                        c.row_active
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover_fill(if selected { c.row_active } else { c.row_hover })
                    .on_press(move |st: &mut AppState| st.select_pty(&pty_id))
                    .child(
                        text(p.name.clone())
                            .font(ty::caption_medium())
                            .color(if selected { c.primary } else { c.text_muted })
                            .single_line(),
                    )
            }));
        header = header.child(pty_chips);
    }

    let search_open = s.terminal.ui.search.open;
    header = header.child(
        row()
            .key("term-find-btn")
            .role("button")
            .label("Find in terminal")
            .checked(search_open)
            .focusable(true)
            .h(28.0)
            .px(8.0)
            .gap(5.0)
            .radius(r::MD)
            .center_y()
            .fill(if search_open {
                c.row_active
            } else {
                rune::Color::TRANSPARENT
            })
            .hover_fill(c.row_hover)
            .press_fill(c.row_active)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| toggle_search(st, None, tx))
            .child(icon(&icons::SEARCH, 14.0).color(if search_open {
                c.primary
            } else {
                c.text_muted
            })),
    );

    header = header.child(spacer()).children((!mobile).then(|| {
        let (cols, rows) = s.terminal.screen.size();
        text(format!("{cols}×{rows}"))
            .font(ty::mono_xs())
            .color(c.text_muted)
            .single_line()
    }));

    if let Some(proc_item) = active_proc {
        let close_id = proc_item.id.clone();
        header = header.child(
            row()
                .key("term-close-btn")
                .role("button")
                .label("Close terminal")
                .focusable(true)
                .h(28.0)
                .px(8.0)
                .gap(5.0)
                .radius(r::MD)
                .center_y()
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press(move |st: &mut AppState| st.ask_close_process(&close_id))
                .child(icon(&icons::CLOSE, 14.0).color(c.text_muted))
                .child(text("Close").font(ty::caption_medium()).color(c.text_soft).single_line()),
        );
    }

    // Vue browser-only shared terminal banner (Penpot Page 05).
    let away = s.missing_terminal_host();
    let shared_banner = (s.terminal_shared && away.is_none()).then(|| shared_banner(None, k));

    let canvas_frame = col()
        .key("term-frame")
        .max_w(if s.settings.appearance.terminal_container {
            960.0
        } else {
            f32::MAX
        })
        .self_center()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(c.surface)
        .child(canvas(s, PAGE_CANVAS, None, mobile, touch));

    col()
        .key("term-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header)
        .children(super::browser::phone_server_card(s, mobile))
        .children(away.map(away_notice))
        .children(shared_banner)
        .children(search_open.then(|| search_bar(s, None, k)))
        .child(canvas_frame)
        .children(
            (touch && s.terminal_controlling && active_pty.is_some() && !search_open)
                .then(|| super::terminal_touch::bar(s, k)),
        )
}

/// Offers control of a terminal that another client controls. The terminal is the selected one,
/// or a pinned one by its PTY.
pub(super) fn shared_banner(pty: Option<&str>, k: &Kit) -> El {
    let c = ds::c();
    let pty = pty.map(str::to_owned);
    row()
        .key("term-shared-banner")
        .w_full()
        .px(14.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .fill(c.muted.alpha(0.40))
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(
            text("View only. Take control to type here.")
                .font(ty::caption())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(forms::xs_secondary_button(
            "Take control",
            false,
            move |st: &mut AppState| {
                st.on_terminal(pty.as_deref(), AppState::claim_terminal_control);
            },
            k,
        ))
}

/// Says the terminal's paired host is away, over the last screen it sent.
pub(super) fn away_notice(host: &str) -> El {
    let c = ds::c();
    row()
        .key("term-away-notice")
        .w_full()
        .px(14.0)
        .py(6.0)
        .fill(c.muted.alpha(0.40))
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(
            text(format!("{host} is unavailable. This is the last screen it sent."))
                .font(ty::caption())
                .color(c.text_muted)
                .min_w(0.0)
                .truncate(),
        )
}

/// The in-pane find bar (`FindBar`), matching the Vue pane's selection-preserving search.
pub(crate) fn search_bar(s: &AppState, pty: Option<&str>, k: &Kit) -> El {
    let terminal = s.terminal_look(pty).map_or(&s.terminal, |look| look.terminal);
    let search = &terminal.ui.search;
    let input = search_input(pty);
    let pty: Option<Rc<str>> = pty.map(Into::into);
    let edit = pty.clone();
    // Each handler finds the terminal again, since it may have been selected or pinned since.
    let on = move || {
        let pty = pty.clone();
        move |st: &mut AppState, f: &dyn Fn(&mut Terminal)| {
            f(st.terminal_mut(pty.as_deref()));
        }
    };
    let (change, step, close, case) = (on(), on(), on(), on());
    let mut bar = FindBar::new(&search.edit)
        .appearance(FindBarAppearance::Inline)
        .width(None)
        .control_size(ControlSize::Small)
        .input_key(input)
        .placeholder("Find in terminal")
        .input_label("Find in terminal")
        .label("Find in terminal")
        .matches(search.active(), search.matches.len())
        .autofocus()
        .on_edit(move |st: &mut AppState| &mut st.terminal_mut(edit.as_deref()).ui.search.edit)
        .on_change(move |st: &mut AppState, _| change(st, &|t| t.refresh_search()))
        .on_step(move |st: &mut AppState, forward, _| step(st, &|t| t.step_search(forward)))
        .on_close(move |st: &mut AppState, _| close(st, &|t| t.toggle_search(false)));

    let case_sensitive = search.case_sensitive;
    bar = bar.option(
        row()
            .key("term-search-case")
            .role("button")
            .label("Match case")
            .checked(case_sensitive)
            .focusable(true)
            .h(24.0)
            .px(7.0)
            .radius(r::SM)
            .center_y()
            .fill(if case_sensitive {
                ds::c().row_active
            } else {
                rune::Color::TRANSPARENT
            })
            .hover_fill(ds::c().row_hover)
            .on_press(move |st: &mut AppState| {
                case(st, &|t| t.set_search_case_sensitive(!case_sensitive));
            })
            .child(
                text("Aa")
                    .font(ty::caption_medium())
                    .color(if case_sensitive {
                        ds::c().primary
                    } else {
                        ds::c().text_muted
                    })
                    .single_line(),
            ),
    );

    bar.build(k).key("term-search")
}

/// The key of a terminal's find field.
fn search_input(pty: Option<&str>) -> String {
    pty.map_or("term-search-input".into(), |pty| format!("term-search-input-{pty}"))
}

/// Opens or closes a terminal's find bar.
pub(crate) fn toggle_search(st: &mut AppState, pty: Option<&str>, tx: &mut Tx) {
    let terminal = st.terminal_mut(pty);
    let open = !terminal.ui.search.open;
    terminal.toggle_search(open);
    if open {
        tx.focus(search_input(pty), false);
    }
    tx.instant();
}

/// The GPU surface of the selected terminal, or of a pinned one by its PTY, with its keyboard
/// and pointer. `touch_bar` says a touch bar types into it.
pub(super) fn canvas(
    s: &AppState,
    key: &str,
    pty: Option<&str>,
    mobile: bool,
    touch_bar: bool,
) -> El {
    let target: Option<Rc<str>> = pty.map(Into::into);
    let (laid_out, typed, dropped) = (target.clone(), target.clone(), target.clone());
    let canvas = follow_typing(el(), key)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .focusable(true)
        .focus_on_press()
        .role("region")
        .label("Interactive terminal surface")
        .effect(TERM_SLOT)
        .effect_data([terminal_tag(pty), 0.0, 0.0, 0.0])
        .effect_fallback(ds::c().surface)
        .on_layout(move |st: &mut AppState, rect| {
            if laid_out.is_none() && st.shell.drawer_refit_at.is_some() {
                // The drag sizes the grid when it is due.
                st.terminal_pane = Some((rect[2], rect[3], mobile));
                return;
            }
            st.on_terminal(laid_out.as_deref(), |st| st.fit_terminal(rect[2], rect[3], mobile));
        })
        .on_drop_file_handles(move |st: &mut AppState, files, _| {
            let files = files.iter().cloned().map(UploadFile::Handle).collect();
            st.on_terminal(dropped.as_deref(), |st| st.upload_to_terminal(files));
        })
        .on_key(move |st: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            st.on_terminal(typed.as_deref(), |st| {
                handle_terminal_key(st, ev, tx, typed.as_deref())
            })
        });
    let shown = pty.or(s.selected_pty_id.as_deref());
    let offered = s.context.capture.as_ref().is_some_and(|c| Some(c.pty.as_str()) == shown);
    let look = s.terminal_look(pty).filter(|look| {
        TAKES_IME && !touch_bar && look.controlling && s.typing_into.as_deref() == Some(key)
    });
    pointer(s, canvas, target, mobile)
        .children(look.map(|look| input_caret(s, look.terminal, mobile)))
        .children(offered.then(capture_offer))
}

/// A browser hands over accents, composed text, a phone keyboard's typing and copied files only
/// while a caret asks for them. The desktop apps read the keyboard and clipboard themselves.
pub(super) const TAKES_IME: bool = cfg!(any(target_arch = "wasm32", test));

/// Keys an element that takes typing, and keeps [`AppState::typing_into`] up to date with it.
pub(super) fn follow_typing(el: El, key: &str) -> El {
    let focus_key: Rc<str> = key.into();
    el.key(key.to_owned()).on_focus_change(move |st: &mut AppState, focused, _| {
        if focused {
            st.typing_into = Some(focus_key.clone());
        } else if st.typing_into.as_ref() == Some(&focus_key) {
            st.typing_into = None;
        }
    })
}

/// The invisible caret that asks for them, over the terminal's cursor.
fn input_caret(s: &AppState, terminal: &Terminal, mobile: bool) -> El {
    let (cell_w, cell_h) = cell_metrics_pt(s.terminal_size(mobile));
    let cursor = terminal.screen.with(|grid| grid.cursor);
    el().key("term-caret")
        .pin(
            Some(PAD_X + f32::from(cursor.col) * cell_w),
            Some(PAD_Y + f32::from(cursor.row) * cell_h),
            None,
            None,
        )
        .w(1.0)
        .h(cell_h)
        .ime_cursor()
        .ime_purpose(ImePurpose::Terminal)
}

/// Text from the input method, for the focused terminal or agent's browser.
pub(crate) fn on_ime(st: &mut AppState, ime: &Ime, tx: &mut Tx) -> bool {
    let Ime::Commit(typed) = ime else {
        return false;
    };
    if tx.focused() == Some(BROWSER_FRAME) {
        st.browser_paste(typed);
        return true;
    }
    let Some(pty) = focused_terminal(tx) else {
        return false;
    };
    st.on_terminal(pty.as_deref(), |st| {
        st.send_terminal_bytes(&typed.replace('\n', "\r"))
    });
    true
}

/// The terminal with keyboard focus: the selected one as `None`, or a pinned one's PTY.
fn focused_terminal(tx: &Tx) -> Option<Option<String>> {
    match tx.focused()? {
        PAGE_CANVAS | DRAWER_CANVAS => Some(None),
        key => key.strip_prefix(PINNED_TERMINAL).map(|pty| Some(pty.to_owned())),
    }
}

/// Pastes into the terminal or agent's browser with keyboard focus, if one has it. An image
/// pasted somewhere else, before focus moved here, is dropped.
pub(super) fn paste_into_focused(st: &mut AppState, content: &ClipboardContent, tx: &mut Tx) {
    if content.image().is_some()
        && let Some(began) = &st.paste_began
        && *began != tx.focused().and_then(|key| st.typing_target(key))
    {
        return;
    }
    if tx.focused() == Some(BROWSER_FRAME) {
        st.browser_paste(content.text());
        return;
    }
    if let Some(pty) = focused_terminal(tx) {
        st.on_terminal(pty.as_deref(), |st| paste(st, content));
        tx.instant();
    }
}

/// Pastes plain text, or the stored paths of pasted files. An empty clipboard falls back to the
/// terminal's own paste key (`\x16`).
fn paste(st: &mut AppState, content: &ClipboardContent) {
    let text = content.text();
    if !st.terminal_controlling || st.mcp_intercept_callback_paste(text) {
        return;
    }
    let files = UploadFile::from_clipboard(content);
    if !files.is_empty() {
        st.upload_to_terminal(files);
    } else if !text.is_empty() {
        st.send_terminal_paste(text);
    } else {
        st.send_terminal_bytes("\u{16}");
    }
}

/// Saves the text just copied from this terminal to a scratchpad.
fn capture_offer() -> El {
    let c = ds::c();
    row()
        .key("term-capture")
        .pin(None, None, Some(12.0), Some(12.0))
        .h(32.0)
        .pr(2.0)
        .center_y()
        .radius(r::MD)
        .fill(c.popover)
        .border(1.0, c.border)
        .child(
            row()
                .key("term-capture-save")
                .role("button")
                .label("Save selection to scratchpad")
                .focusable(true)
                .h_full()
                .px(12.0)
                .center_y()
                .radius(r::MD)
                .hover_fill(c.muted)
                .on_press(|st: &mut AppState| st.save_terminal_capture())
                .child(
                    text("Save selection to scratchpad")
                        .font(ty::caption())
                        .color(c.primary)
                        .single_line(),
                ),
        )
        .child(components::icon_button(
            "term-capture-dismiss",
            &icons::CLOSE,
            "Dismiss",
            28.0,
            |st: &mut AppState| st.dismiss_terminal_capture(),
        ))
}

/// Canvas keyboard: copy, paste, find, then the VT encoder. The
/// find bar's own field handles Enter/Shift+Enter/Escape while it has focus. `st` has the
/// terminal selected; `pty` names it if it is a pinned one.
fn handle_terminal_key(st: &mut AppState, ev: &KeyEvent, tx: &mut Tx, pty: Option<&str>) -> bool {
    let plain_shift = !ev.mods.alt && !ev.mods.ctrl && !ev.mods.logo;
    if ev.key == Key::Escape && st.terminal.ui.search.open && ev.mods == rune::Mods::default() {
        st.terminal.toggle_search(false);
        tx.instant();
        return true;
    }

    if is_key(ev, 'f') && ev.mods.cmd && !ev.mods.alt {
        st.terminal.toggle_search(true);
        tx.focus(search_input(pty), false);
        tx.instant();
        return true;
    }

    // Ctrl+Shift+C (Cmd+Shift+C on macOS) copies the selection instead of interrupting.
    let copy_chord = (ev.mods.ctrl && ev.mods.shift && !ev.mods.alt)
        || (ev.mods.cmd && !ev.mods.ctrl && ev.mods.shift && !ev.mods.alt);
    if copy_chord && is_key(ev, 'c') {
        if let Some(text) = st.take_terminal_selection() {
            st.offer_terminal_capture(&text);
            tx.copy(text);
        }
        tx.instant();
        return true;
    }

    // Cmd+C on macOS copies; Ctrl+C stays the interrupt byte.
    if ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && is_key(ev, 'c')
        && let Some(text) = st.take_terminal_selection()
    {
        st.offer_terminal_capture(&text);
        tx.copy(text);
        tx.instant();
        return true;
    }

    // Ctrl/Cmd+V and Shift+Insert paste. A browser sends Ctrl/Cmd+V as a paste event instead,
    // which `paste_into_focused` takes; this read would offer it no copied files.
    let paste_chord = (is_key(ev, 'v') && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt)
        || (ev.key == Key::Insert && ev.mods.shift && plain_shift);
    if paste_chord {
        if !st.terminal_controlling {
            return true;
        }
        let subscription = st.terminal_subscribe_seq;
        let selected = st.selected_pty_id.clone();
        let pinned = pty.map(str::to_owned);
        tx.read_clipboard(move |st: &mut AppState, content, tx| {
            let shown = match &pinned {
                Some(pty) => st.pin_shown(&PinKind::Terminal(pty.clone())),
                None => st.tab == crate::state::Tab::Terminal || st.shell.terminal_drawer_open,
            };
            if !shown || st.has_blocking_modal() {
                return;
            }
            st.on_terminal(pinned.as_deref(), |st| {
                if st.terminal_subscribe_seq == subscription && st.selected_pty_id == selected {
                    paste(st, content);
                    tx.instant();
                }
            });
        });
        return true;
    }

    if let Some(seq) = encode_key_to_vt(ev) {
        st.send_terminal_bytes(&seq);
        true
    } else {
        false
    }
}

fn is_key(ev: &KeyEvent, ch: char) -> bool {
    match &ev.key {
        Key::Command(c) => *c == ch,
        Key::Text(t) => t.eq_ignore_ascii_case(&ch.to_string()),
        _ => false,
    }
}

/// The canvas's pointer and wheel. A program that asked for the mouse
/// gets it, unless Shift is down when the press starts, which keeps it for selecting text, or
/// Ctrl or Cmd is down on a link, which opens it. Touch always selects or opens a link.
fn pointer(s: &AppState, canvas: El, pty: Option<Rc<str>>, mobile: bool) -> El {
    let look = s.terminal_look(pty.as_deref());
    let (dragged, scrolled) = (pty.clone(), pty.clone());
    let mut canvas = canvas
        .on_drag(move |st: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx| {
            st.on_terminal(dragged.as_deref(), |st| {
                let primary = tx.button() == PointerButton::Primary;
                let on_link = drag.phase == Phase::Down && primary && {
                    let at = st.terminal_cell_at(drag.start_x, drag.start_y, mobile);
                    st.press_terminal_link(at, drag.press_mods(), drag.touch())
                };
                if (on_link || !program_drag(st, drag, tx, mobile)) && primary {
                    selection_drag(st, drag, tx, mobile);
                }
            });
        })
        .on_wheel(move |st: &mut AppState, ev: rune::WheelEvent, _tx: &mut Tx| {
            st.on_terminal(scrolled.as_deref(), |st| wheel_scroll(st, &ev, mobile))
        })
        .on_pointer_move_local(move |st: &mut AppState, ev: rune::PointerEvent, tx: &mut Tx| {
            st.on_terminal(pty.as_deref(), |st| {
                let free = !ev.pressing && !ev.touch();
                let at = st.terminal_cell_at(ev.x, ev.y, mobile);
                if !free || !st.hover_terminal_link(at, tx.mods()) {
                    tx.live_only();
                }
                if free && st.terminal_takes_hover() && !tx.mods().shift {
                    let at = st.nearest_terminal_cell(ev.x, ev.y, mobile);
                    st.send_terminal_mouse(MousePhase::Move, PointerButton::Primary, at, tx.mods());
                }
            });
        });
    if let Some(link) = look.and_then(|look| look.hovered_link) {
        canvas = canvas.cursor(Cursor::Pointer).help(link);
    }
    // Otherwise the other buttons keep doing what they do elsewhere.
    if look.is_some_and(|look| look.takes_mouse) {
        canvas = canvas.pointer_buttons([PointerButton::Middle, PointerButton::Secondary]);
    }
    canvas
}

/// Sends a press and its drag to the terminal's program. False when the program doesn't get
/// this one.
fn program_drag(st: &mut AppState, drag: &rune::Drag, tx: &mut Tx, mobile: bool) -> bool {
    let phase = match drag.phase {
        Phase::Down => {
            if !st.terminal_takes_mouse() || drag.touch() || drag.press_mods().shift {
                return false;
            }
            st.terminal.clear_selection();
            MousePhase::Down
        }
        _ if !st.terminal_mouse_held() => return false,
        Phase::Move => MousePhase::Move,
        // Sent for a cancelled drag too, so the program isn't left with a button down.
        Phase::Up => MousePhase::Up,
    };
    let at = st.nearest_terminal_cell(drag.x, drag.y, mobile);
    st.send_terminal_mouse(phase, tx.button(), at, tx.mods());
    tx.instant();
    true
}

/// Primary-button drag selects whole cells; release copies the selection, like Vue's
/// `handleMouseUp` → `terminalSelect` → `selectionText` → clipboard path. A press on a link
/// that never becomes a drag opens it.
fn selection_drag(st: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx, mobile: bool) {
    let dragged = drag.dx.hypot(drag.dy) >= 4.0;
    if dragged || drag.phase == Phase::Up {
        let at = st.nearest_terminal_cell(drag.x, drag.y, mobile);
        if let Some(link) = st.take_pressed_terminal_link(at, tx.mods(), drag.touch())
            && !dragged
            && !drag.cancelled()
        {
            st.terminal.clear_selection();
            message_text::open_link(st, &link, tx);
            return;
        }
    }
    let Some(point) = st.terminal_cell_at(drag.x, drag.y, mobile) else {
        if drag.phase == Phase::Up {
            st.terminal.collapse_empty_selection();
        }
        return;
    };
    match drag.phase {
        Phase::Down => {
            let anchor = st.terminal_cell_at(drag.start_x, drag.start_y, mobile).unwrap_or(point);
            st.terminal.begin_selection(anchor.row, anchor.col);
            if dragged && anchor != point {
                st.terminal.extend_selection(point.row, point.col);
                tx.instant();
            }
        }
        Phase::Move => {
            if dragged {
                st.terminal.extend_selection(point.row, point.col);
                tx.instant();
            }
        }
        Phase::Up => {
            st.terminal.extend_selection(point.row, point.col);
            if let Some(text) = st.take_terminal_selection() {
                st.offer_terminal_capture(&text);
                tx.copy(text);
            } else {
                st.terminal.collapse_empty_selection();
            }
            tx.instant();
        }
    }
}

/// Wheel → line delta and cell, then the host's `wheel` op, which chooses scrollback or the
/// program's mouse / alternate-screen scroll mode. Matches `handleWheel` in `TerminalPane.vue`.
fn wheel_scroll(st: &mut AppState, ev: &rune::WheelEvent, mobile: bool) -> bool {
    let (_, cell_h) = cell_metrics_pt(st.terminal_size(mobile));
    if cell_h <= 0.0 {
        return false;
    }
    let mut lines = (ev.dy / cell_h).trunc() as i64;
    if lines == 0 && ev.dy.abs() >= 0.5 {
        lines = if ev.dy > 0.0 { 1 } else { -1 };
    }
    if lines == 0 {
        return false;
    }
    let (col, row) = st.terminal_cell_at(ev.x, ev.y, mobile).map_or((0, 0), |p| (p.col, p.row));
    // Rune reports content motion. The PTY expects the browser wheel delta.
    st.send_terminal_wheel(-lines, col, row)
}

pub(crate) fn encode_key_to_vt(ev: &KeyEvent) -> Option<String> {
    // AltGr arrives as text with Ctrl+Alt held on Windows and Linux; it must insert the
    // character rather than turn into a control code.
    if let Key::Text(t) = &ev.key
        && ev.mods.ctrl
        && ev.mods.alt
    {
        return Some(t.clone());
    }

    // Some hosts report a control chord as text; encode it like Vue's `controlKeyInput`.
    if let Key::Text(t) = &ev.key
        && ev.mods.ctrl
        && !ev.mods.alt
    {
        let mut chars = t.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && let Some(control) = control_input(ch)
        {
            return Some(with_alt(ev, control));
        }
    }

    if let Key::Command(c) = &ev.key {
        if (ev.mods.ctrl || ev.mods.cmd)
            && let Some(control) = control_input(*c)
        {
            return Some(with_alt(ev, control));
        }
        // A Command key without the control modifier still types its character.
        if !ev.mods.ctrl && !ev.mods.cmd {
            return Some(with_alt(ev, c.to_string()));
        }
    }

    if let Some(navigation) = navigation_input(ev) {
        return Some(with_alt(ev, navigation.to_owned()));
    }

    if let Key::Text(t) = &ev.key {
        if ev.mods.alt && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.logo {
            return Some(format!("\x1b{t}"));
        }
        return Some(t.clone());
    }

    if let Key::Function(n) = &ev.key {
        return function_key_input(*n).map(str::to_owned);
    }

    None
}

fn control_input(c: char) -> Option<String> {
    let key = c.to_ascii_lowercase();
    if key.is_ascii_lowercase() {
        return Some(((key as u8 - b'a' + 1) as char).to_string());
    }
    let byte = match c {
        '[' => '\u{1b}',
        '\\' => '\u{1c}',
        ']' => '\u{1d}',
        '^' => '\u{1e}',
        '_' => '\u{1f}',
        ' ' => '\0',
        _ => return None,
    };
    Some(byte.to_string())
}

fn navigation_input(ev: &KeyEvent) -> Option<&'static str> {
    let seq = match &ev.key {
        Key::Enter => "\r",
        Key::Backspace => "\x7f",
        Key::Tab => {
            if ev.mods.shift {
                "\x1b[Z"
            } else {
                "\t"
            }
        }
        Key::Escape => "\x1b",
        Key::Up => {
            if ev.mods.ctrl {
                "\x1b[1;5A"
            } else {
                "\x1b[A"
            }
        }
        Key::Down => {
            if ev.mods.ctrl {
                "\x1b[1;5B"
            } else {
                "\x1b[B"
            }
        }
        Key::Right => {
            if ev.mods.ctrl {
                "\x1b[1;5C"
            } else {
                "\x1b[C"
            }
        }
        Key::Left => {
            if ev.mods.ctrl {
                "\x1b[1;5D"
            } else {
                "\x1b[D"
            }
        }
        Key::Home => "\x1b[H",
        Key::End => "\x1b[F",
        Key::Delete => "\x1b[3~",
        Key::Insert => "\x1b[2~",
        Key::PageUp => "\x1b[5~",
        Key::PageDown => "\x1b[6~",
        _ => return None,
    };
    Some(seq)
}

fn function_key_input(n: u8) -> Option<&'static str> {
    Some(match n {
        1 => "\x1bOP",
        2 => "\x1bOQ",
        3 => "\x1bOR",
        4 => "\x1bOS",
        5 => "\x1b[15~",
        6 => "\x1b[17~",
        7 => "\x1b[18~",
        8 => "\x1b[19~",
        9 => "\x1b[20~",
        10 => "\x1b[21~",
        11 => "\x1b[23~",
        12 => "\x1b[24~",
        _ => return None,
    })
}

fn with_alt(ev: &KeyEvent, text: String) -> String {
    if ev.mods.alt {
        format!("\x1b{text}")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ConnState, MobileScreen, Tab};
    use rune::{Env, KeyEvent, Mods, Runtime};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn mcp_callback_paste_never_reaches_the_terminal() {
        let mut state = AppState::demo();
        state.tab = Tab::Terminal;
        state.mobile_screen = MobileScreen::Detail;
        state.conn = ConnState::Live;
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        let canvas = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("term-canvas") && !e.exiting)
            .expect("terminal canvas");
        let [x, y, w, h] = canvas.target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);

        let callback = "http://localhost:61234/callback?state=s1&code=terminal-secret";
        clipboard.set_text(callback);
        rt.key(KeyEvent {
            key: Key::Command('v'),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        });
        settle(&mut rt);
        assert_eq!(rt.state.settings.mcp.pending_callback_pastes.len(), 1);

        // Ordinary terminal clipboard text stays an ordinary paste, not a callback.
        clipboard.set_text("echo ordinary");
        rt.key(KeyEvent {
            key: Key::Command('v'),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        });
        settle(&mut rt);
        assert_eq!(rt.state.settings.mcp.pending_callback_pastes.len(), 1);
        assert!(rt.state.shell.feedback.is_none());
    }
}
