//! The agent's managed browser beside its conversation (`PeekBrowser.vue`): an address
//! bar, the tab list, the agent's request for help with Done and Decline, and the
//! streamed page. The user's pointer, wheel, keys and paste go to the page, so they
//! can solve a CAPTCHA or sign in for the agent. On a phone the peek fills the screen;
//! elsewhere it opens as a sheet on the right, as Vue does without room to pin it.

use patterm_protocol::browser::{BrowserInput, KeyEventType, MouseButton, MouseEventType};
use rune::{Color, Cx, El, Icon, Key, KeyEvent, Phase, SurfaceFit, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Placement, SelectOption, TextInput};

use crate::components;
use crate::ds::{r, ty};
use crate::state::AppState;
use crate::state::browser::{placeholder, short_url};
use crate::theme::{self, icons};

pub static GLOBE: Icon = Icon {
    name: "globe",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/></g>"#,
};

pub static EXTERNAL_LINK: Icon = Icon {
    name: "external-link",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></g>"#,
};

/// The Browser chip in the context strip (`ContextHeader.vue`): shown once the selected
/// agent's browser runs, with a dot while it needs the user.
pub fn chip(s: &AppState, mobile: bool) -> Option<El> {
    let state = s.browser_state()?;
    if !state.running {
        return None;
    }
    let open = s.browser.is_open();
    let mut trigger = components::chips::context_chip_state(
        &GLOBE,
        "Browser",
        open,
        false,
        |st: &mut AppState| {
            if st.browser.is_open() {
                st.close_browser_peek();
            } else {
                st.open_browser_peek(None);
            }
        },
    )
    .key("conv-chip-browser");
    if mobile {
        trigger = trigger.h(32.0).radius(r::LG).px(12.0);
    }
    if state.help.is_some() {
        trigger = trigger.child(
            el().key("conv-chip-browser-help")
                .w(6.0)
                .h(6.0)
                .radius(r::FULL)
                .fill(theme::c().primary)
                .label("needs you"),
        );
    }
    Some(trigger)
}

/// A server opened on a phone (`PhoneServerCard.vue`): its page, which opens in the
/// browser of the agent that started it, beside that agent; then that agent. The
/// terminal below is its log, and the terminal header keeps its own controls.
pub fn phone_server_card(s: &AppState, mobile: bool) -> Option<El> {
    if !mobile {
        return None;
    }
    let card = s.browser.card.as_ref()?;
    let c = theme::c();
    let button = |key: &'static str, label: String| {
        row()
            .key(key)
            .role("button")
            .focusable(true)
            .label(label)
            .w_full()
            .min_w(0.0)
            .min_h(44.0)
            .px(12.0)
            .gap(10.0)
            .radius(r::LG)
            .center_y()
            .fill(Color::WHITE.alpha(0.04))
            .hover_fill(Color::WHITE.alpha(0.08))
            .press_scale(0.98)
    };
    let page = card.url.as_ref().filter(|_| card.browser).map(|url| {
        let address = url
            .split_once("://")
            .map_or(url.as_str(), |(_, rest)| rest)
            .trim_end_matches('/')
            .to_owned();
        button(
            "browser-card-page",
            format!("Open {address} in the agent's browser"),
        )
        .on_press(|st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            st.open_server_card_page();
        })
        .child(icon(&GLOBE, 16.0).color(c.text_muted))
        .child(
            text(address)
                .font(ty::mono_sm())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
    });
    let owner = card.owner_session.clone();
    let started_by = button(
        "browser-card-owner",
        format!("Started by {}", card.owner_label),
    )
    .on_press(move |st: &mut AppState, tx: &mut Tx| {
        tx.instant();
        st.select_session(&owner);
    })
    .child(
        text("Started by")
            .font(ty::body())
            .color(c.text_muted)
            .single_line(),
    )
    .child(
        text(card.owner_label.clone())
            .font(ty::body())
            .color(c.primary)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    )
    .child(icon(&icons::CHEVRON_RIGHT, 16.0).color(c.text_muted));
    Some(
        col()
            .key("browser-card")
            .w_full()
            .px(12.0)
            .pt(4.0)
            .pb(12.0)
            .gap(10.0)
            .children(page)
            .child(started_by),
    )
}

/// The peek, mounted into the root layer while it is open.
pub fn peek(
    s: &AppState,
    k: &Kit,
    cx: &mut Cx<AppState>,
    mobile: bool,
    layer: &mut Vec<El>,
) -> Option<El> {
    // Only beside the agent or bot it belongs to, such as not under a phone's bot picker.
    if !s.browser.is_open() || s.browser.process != s.browser_owner() {
        return None;
    }
    let c = theme::c();
    let (window_w, _) = cx.window_size();
    let width = if mobile {
        window_w
    } else {
        (window_w * 0.85).min(896.0)
    };
    let browser = &s.browser;
    let state = browser.state.as_ref();

    let address = row().key("browser-address").grow(1.0).min_w(0.0).child(
        TextInput::new(&browser.address)
            .placeholder("Enter an address")
            .label("Address")
            .width(None)
            .on_edit(|st: &mut AppState| &mut st.browser.address)
            .on_submit(|st: &mut AppState, _| st.browser_go())
            .build(k),
    );
    let mut header = row()
        .key("browser-header")
        .w_full()
        .min_w(0.0)
        .h(44.0)
        .pl(16.0)
        .pr(8.0)
        .gap(4.0)
        .center_y()
        .child(address);
    let tabs = state.map(|s| s.tabs.as_slice()).unwrap_or_default();
    if tabs.len() > 1 {
        let options: Vec<SelectOption> = tabs
            .iter()
            .map(|tab| {
                let title = if tab.title.is_empty() {
                    "Untitled"
                } else {
                    tab.title.as_str()
                };
                SelectOption::new(tab.target_id.clone(), title)
                    .detail(short_url(&tab.url).to_owned())
            })
            .collect();
        let choose_tab = |st: &mut AppState, id: &str, _tx: &mut Tx| st.browser_select_tab(id);
        header = header.child(if mobile {
            components::select::inline_select_mobile(
                "browser-tabs",
                &browser.tabs_select,
                &options,
                |st: &mut AppState| &mut st.browser.tabs_select,
                state.and_then(|s| s.active_target_id.as_deref()),
                format!("{} tabs", tabs.len()),
                Placement::BottomEnd,
                choose_tab,
                k,
                layer,
                s.sheet_bottom_inset(),
            )
        } else {
            components::select::inline_select(
                "browser-tabs",
                &browser.tabs_select,
                &options,
                |st: &mut AppState| &mut st.browser.tabs_select,
                state.and_then(|s| s.active_target_id.as_deref()),
                format!("{} tabs", tabs.len()),
                Placement::BottomEnd,
                choose_tab,
                k,
                layer,
            )
        });
    }
    if let Some(url) = browser.page_url().map(str::to_owned) {
        let button = action(
            "browser-open-external",
            &EXTERNAL_LINK,
            "Open in your browser",
        );
        header = header.child(
            components::overlay::link_hold(button, &url, mobile).on_press(
                move |_: &mut AppState, tx: &mut Tx| {
                    let _ = tx.open_url_then(&url, |_: &mut AppState, _res, _tx| {});
                },
            ),
        );
    }
    header = header.child(
        action("browser-close", &icons::CLOSE, "Close peek").on_press(
            |st: &mut AppState, tx: &mut Tx| {
                tx.animated();
                st.close_browser_peek();
            },
        ),
    );

    let help = state.and_then(|s| s.help.as_ref()).map(|help| {
        let decline = Button::new("Decline")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .disabled(browser.finishing)
            .on_press(|st: &mut AppState| st.browser_finish_help(false))
            .build(k)
            .key("browser-help-decline");
        let done = Button::new("Done")
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Small)
            .disabled(browser.finishing)
            .on_press(|st: &mut AppState| st.browser_finish_help(true))
            .build(k)
            .key("browser-help-done");
        row()
            .key("browser-help")
            .role("status")
            .mx(12.0)
            .mb(8.0)
            .py(6.0)
            .pl(12.0)
            .pr(6.0)
            .gap(12.0)
            .radius(r::MD)
            .fill(Color::WHITE.alpha(0.06))
            .center_y()
            .child(
                text(format!("Needs you: {}", help.reason))
                    .font(ty::body())
                    .color(c.primary)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(decline)
            .child(done)
    });

    let [sw, sh] = browser.stage;
    let [fw, fh] = browser.frame_size;
    let frame = browser
        .frame
        .as_ref()
        .filter(|_| sw > 0.0 && sh > 0.0)
        .map(|image| {
            let scale = (sw / fw as f32).min(sh / fh as f32).min(1.0);
            el().key("browser-frame")
                .role("img")
                .label("The agent's browser")
                .focusable(true)
                .focus_on_press()
                .self_center()
                .w((fw as f32 * scale).floor().max(1.0))
                .h((fh as f32 * scale).floor().max(1.0))
                .pixels_fit(image.pixels(), SurfaceFit::Fit)
                .on_drag(|st: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx| {
                    pointer_drag(st, drag, tx)
                })
                .on_pointer_move_local(|st: &mut AppState, ev: rune::PointerEvent, _tx: &mut Tx| {
                    // Touches scroll or tap through the drag handler; only a hovering mouse moves.
                    if !ev.pressing && !ev.touch() {
                        let (x, y) = st.browser_point(ev.x, ev.y, ev.w, ev.h);
                        st.browser_input(
                            mouse(MouseEventType::Moved, x, y, MouseButton::None, None),
                            true,
                        );
                    }
                })
                .on_wheel(|st: &mut AppState, ev: rune::WheelEvent, _tx: &mut Tx| {
                    let [w, h] = st.browser.stage;
                    let (x, y) = st.browser_point(ev.x, ev.y, w, h);
                    // Rune reports content motion; CDP takes the page's scroll delta.
                    let mut input = mouse(MouseEventType::Wheel, x, y, MouseButton::None, None);
                    if let BrowserInput::Mouse {
                        delta_x,
                        delta_y,
                        modifiers,
                        ..
                    } = &mut input
                    {
                        *delta_x = Some(f64::from(-ev.dx).clamp(-10_000.0, 10_000.0));
                        *delta_y = Some(f64::from(-ev.dy).clamp(-10_000.0, 10_000.0));
                        *modifiers = Some(modifier_bits(&ev.mods));
                    }
                    st.browser_input(input, true)
                })
                .on_key(|st: &mut AppState, ev: &KeyEvent, _tx: &mut Tx| {
                    // Paste arrives as its own event, carrying the clipboard's text.
                    if ev.is_command('v') {
                        return false;
                    }
                    let events = key_events(ev);
                    if events.is_empty() {
                        return false;
                    }
                    for input in events {
                        st.browser_input(input, false);
                    }
                    true
                })
                .on_paste(|st: &mut AppState, pasted: &str, _tx: &mut Tx| st.browser_paste(pasted))
        });
    let showing = frame.is_some();
    let stage = col()
        .key("browser-stage")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .on_layout(|st: &mut AppState, rect: [f32; 4]| {
            st.browser.stage = [rect[2], rect[3]];
        })
        .children(frame)
        .children((!showing).then(|| {
            let line = browser
                .frame_error
                .clone()
                .unwrap_or_else(|| placeholder(state));
            col()
                .key("browser-placeholder")
                .w_full()
                .px(24.0)
                .pt(sh.max(0.0) / 3.0)
                .center()
                .child(text(line).font(ty::body()).color(c.text_muted).wrap())
        }));

    let panel = col()
        .key("browser-peek-panel")
        .role("dialog")
        .label("Peek: browser")
        .w(width)
        .h_full()
        .min_h(0.0)
        .fill(c.surface)
        .border(1.0, c.border)
        .child(header)
        .children(help)
        .child(stage)
        .children(browser.error.as_ref().map(|error| {
            text(error.clone())
                .key("browser-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .px(16.0)
                .py(8.0)
                .wrap()
        }));

    Some(
        crate::motion::apply_backdrop(row())
            .key("browser-peek")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .w_full()
            .h_full()
            .fill(Color::BLACK.alpha(if mobile { 0.0 } else { 0.5 }))
            .focusable(true)
            .autofocus()
            .on_escape(|st: &mut AppState, tx| {
                tx.animated();
                st.close_browser_peek();
            })
            .child(el().key("browser-peek-scrim").grow(1.0).h_full().on_press(
                |st: &mut AppState, tx: &mut Tx| {
                    tx.animated();
                    st.close_browser_peek();
                },
            ))
            .child(panel),
    )
}

fn action(key: &'static str, glyph: &'static Icon, label: &'static str) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .w(28.0)
        .h(28.0)
        .radius(r::MD)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.60))
        .child(icon(glyph, 14.0).color(c.text_muted))
}

fn mouse(
    event: MouseEventType,
    x: f64,
    y: f64,
    button: MouseButton,
    clicks: Option<u8>,
) -> BrowserInput {
    BrowserInput::Mouse {
        event,
        x,
        y,
        button: Some(button),
        click_count: clicks,
        delta_x: None,
        delta_y: None,
        modifiers: None,
    }
}

/// A press, drag and release on the page. A touch that moves scrolls the page; one that
/// doesn't is a click (`pointerDown`/`pointerMove`/`pointerUp` in `PeekBrowser.vue`).
fn pointer_drag(st: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx) {
    let (x, y) = st.browser_point(drag.x, drag.y, drag.w, drag.h);
    let clicks = Some(drag.clicks.clamp(1, 3) as u8);
    if drag.touch() {
        match drag.phase {
            Phase::Down => {
                st.browser.touch_scrolling = false;
                st.browser.last_drag = [drag.x, drag.y];
            }
            Phase::Move => {
                if !st.browser.touch_scrolling && drag.dx.hypot(drag.dy) < 8.0 {
                    return;
                }
                // The first scroll step measures from where the finger went down.
                let [lx, ly] = if st.browser.touch_scrolling {
                    st.browser.last_drag
                } else {
                    [drag.start_x, drag.start_y]
                };
                let (dx, dy) = (lx - drag.x, ly - drag.y);
                st.browser.touch_scrolling = true;
                st.browser.last_drag = [drag.x, drag.y];
                let mut input = mouse(MouseEventType::Wheel, x, y, MouseButton::None, None);
                if let BrowserInput::Mouse {
                    delta_x, delta_y, ..
                } = &mut input
                {
                    *delta_x = Some(f64::from(dx * 2.0).clamp(-10_000.0, 10_000.0));
                    *delta_y = Some(f64::from(dy * 2.0).clamp(-10_000.0, 10_000.0));
                }
                st.browser_input(input, true);
                tx.instant();
            }
            Phase::Up => {
                let tapped = !st.browser.touch_scrolling && !drag.cancelled();
                st.browser.touch_scrolling = false;
                if tapped {
                    st.browser_input(
                        mouse(MouseEventType::Pressed, x, y, MouseButton::Left, Some(1)),
                        false,
                    );
                    st.browser_input(
                        mouse(MouseEventType::Released, x, y, MouseButton::Left, Some(1)),
                        false,
                    );
                }
            }
        }
        return;
    }
    match drag.phase {
        Phase::Down => {
            st.browser_input(
                mouse(MouseEventType::Pressed, x, y, MouseButton::Left, clicks),
                false,
            );
        }
        Phase::Move => {
            st.browser_input(
                mouse(MouseEventType::Moved, x, y, MouseButton::Left, None),
                true,
            );
            tx.instant();
        }
        Phase::Up => {
            st.browser_input(
                mouse(MouseEventType::Released, x, y, MouseButton::Left, clicks),
                false,
            );
        }
    }
}

/// CDP's modifier bits: Alt 1, Ctrl 2, Meta 4, Shift 8.
fn modifier_bits(mods: &rune::Mods) -> u8 {
    u8::from(mods.alt)
        | u8::from(mods.ctrl) << 1
        | u8::from(mods.logo) << 2
        | u8::from(mods.shift) << 3
}

/// The CDP key events for one key press (`keyEvents` in `lib/browser.ts`). Printable keys
/// carry their text; shortcuts and editing keys go as raw keys. Text longer than one
/// character, such as an IME commit, goes as inserted text.
pub(crate) fn key_events(ev: &KeyEvent) -> Vec<BrowserInput> {
    let modifiers = modifier_bits(&ev.mods);
    let shortcut = ev.mods.ctrl || ev.mods.logo;
    let (key, vk, text): (String, Option<u8>, Option<String>) = match &ev.key {
        Key::Text(t) if t.chars().count() > 1 => {
            return vec![BrowserInput::Text { text: t.clone() }];
        }
        Key::Text(t) => {
            let vk = t.chars().next().and_then(|ch| {
                if ch == ' ' {
                    Some(32)
                } else if ch.is_ascii_alphanumeric() {
                    Some(ch.to_ascii_uppercase() as u8)
                } else {
                    None
                }
            });
            (t.clone(), vk, (!shortcut).then(|| t.clone()))
        }
        Key::Command(ch) => (
            ch.to_string(),
            ch.is_ascii_alphanumeric()
                .then(|| ch.to_ascii_uppercase() as u8),
            None,
        ),
        Key::Enter => ("Enter".into(), Some(13), Some("\r".into())),
        Key::Backspace => ("Backspace".into(), Some(8), None),
        Key::Tab => ("Tab".into(), Some(9), None),
        Key::Escape => ("Escape".into(), Some(27), None),
        Key::PageUp => ("PageUp".into(), Some(33), None),
        Key::PageDown => ("PageDown".into(), Some(34), None),
        Key::End => ("End".into(), Some(35), None),
        Key::Home => ("Home".into(), Some(36), None),
        Key::Left => ("ArrowLeft".into(), Some(37), None),
        Key::Up => ("ArrowUp".into(), Some(38), None),
        Key::Right => ("ArrowRight".into(), Some(39), None),
        Key::Down => ("ArrowDown".into(), Some(40), None),
        Key::Delete => ("Delete".into(), Some(46), None),
        Key::Function(n) if (1..=24).contains(n) => (format!("F{n}"), Some(111 + n), None),
        _ => return Vec::new(),
    };
    // The server bounds key names and text; anything longer is not a key press.
    if key.encode_utf16().count() > 32
        || text.as_ref().is_some_and(|t| t.encode_utf16().count() > 8)
    {
        return Vec::new();
    }
    let down = BrowserInput::Key {
        event: if text.is_some() {
            KeyEventType::Down
        } else {
            KeyEventType::RawDown
        },
        key: Some(key.clone()),
        code: None,
        text,
        windows_virtual_key_code: vk,
        modifiers: Some(modifiers),
    };
    let up = BrowserInput::Key {
        event: KeyEventType::Up,
        key: Some(key),
        code: None,
        text: None,
        windows_virtual_key_code: vk,
        modifiers: Some(modifiers),
    };
    vec![down, up]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn press(key: Key, mods: Mods) -> Vec<serde_json::Value> {
        key_events(&KeyEvent { key, mods })
            .into_iter()
            .map(|input| serde_json::to_value(input).unwrap())
            .collect()
    }

    #[test]
    fn keys_map_to_cdp_events_like_vue() {
        let typed = press(Key::Text("a".into()), Mods::default());
        assert_eq!(typed[0]["type"], "keyDown");
        assert_eq!(typed[0]["text"], "a");
        assert_eq!(typed[0]["windowsVirtualKeyCode"], 65);
        assert_eq!(typed[1]["type"], "keyUp");
        assert!(typed[1].get("text").is_none());

        // '.' is character 46, but virtual key 46 is Delete: no code for punctuation.
        let dot = press(Key::Text(".".into()), Mods::default());
        assert!(dot[0].get("windowsVirtualKeyCode").is_none());

        let enter = press(Key::Enter, Mods::default());
        assert_eq!(enter[0]["type"], "keyDown");
        assert_eq!(enter[0]["text"], "\r");

        let ctrl = Mods {
            ctrl: true,
            cmd: true,
            ..Mods::default()
        };
        let select_all = press(Key::Command('a'), ctrl);
        assert_eq!(select_all[0]["type"], "rawKeyDown");
        assert_eq!(select_all[0]["modifiers"], 2);
        assert!(select_all[0].get("text").is_none());

        let left = press(
            Key::Left,
            Mods {
                shift: true,
                ..Mods::default()
            },
        );
        assert_eq!(left[0]["key"], "ArrowLeft");
        assert_eq!(left[0]["windowsVirtualKeyCode"], 37);
        assert_eq!(left[0]["modifiers"], 8);

        let committed = press(Key::Text("日本".into()), Mods::default());
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0]["kind"], "text");
    }
}
