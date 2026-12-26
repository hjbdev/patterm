//! Window-wide shortcuts that beat whatever has focus, so a terminal never also gets a key the
//! app took: new conversation, the terminal drawer, navigation mode and terminal text size.

use rune::{Key, KeyEvent, PhysicalKeyCode as Code, Tx};

use super::tiling::PINNED_TERMINAL;
use super::{AppState, SessionEntry, Tab};

pub(crate) const DRAWER_CANVAS: &str = "term-drawer-canvas";
pub(crate) const PAGE_CANVAS: &str = "term-canvas";
/// Agent composers keep navigation mode's Ctrl+Space, as terminals do; other fields don't.
const COMPOSERS: [&str; 2] = ["conv-composer-input-wrap", "bot-composer-input"];

/// What a key means to navigation mode while it's on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavigationKey {
    Agent(isize),
    Member(isize),
    Jump(usize),
    Done,
    /// Leaves the mode and still reaches the focused control.
    Leave,
    /// A modifier on its own.
    Ignore,
}

fn navigation_key(ev: &KeyEvent, code: Option<Code>) -> NavigationKey {
    if ev.key == Key::Escape || ev.key == Key::Enter {
        return NavigationKey::Done;
    }
    let mods = ev.mods;
    if mods.ctrl || mods.alt || mods.cmd || mods.logo {
        return NavigationKey::Leave;
    }
    // Physical keys keep WASD in place on other layouts.
    match code {
        Some(Code::KeyA) => NavigationKey::Agent(-1),
        Some(Code::KeyD) => NavigationKey::Agent(1),
        Some(Code::KeyW) => NavigationKey::Member(-1),
        Some(Code::KeyS) => NavigationKey::Member(1),
        Some(Code::Digit1 | Code::Numpad1) => NavigationKey::Jump(0),
        Some(Code::Digit2 | Code::Numpad2) => NavigationKey::Jump(1),
        Some(Code::Digit3 | Code::Numpad3) => NavigationKey::Jump(2),
        Some(Code::Digit4 | Code::Numpad4) => NavigationKey::Jump(3),
        Some(Code::Digit5 | Code::Numpad5) => NavigationKey::Jump(4),
        Some(Code::Digit6 | Code::Numpad6) => NavigationKey::Jump(5),
        Some(Code::Digit7 | Code::Numpad7) => NavigationKey::Jump(6),
        Some(Code::Digit8 | Code::Numpad8) => NavigationKey::Jump(7),
        Some(Code::Digit9 | Code::Numpad9) => NavigationKey::Jump(8),
        _ => NavigationKey::Leave,
    }
}

fn is_modifier(code: Option<Code>) -> bool {
    matches!(
        code,
        Some(
            Code::ControlLeft
                | Code::ControlRight
                | Code::ShiftLeft
                | Code::ShiftRight
                | Code::AltLeft
                | Code::AltRight
                | Code::SuperLeft
                | Code::SuperRight
                | Code::CapsLock
        )
    )
}

/// The character a key types or, with Ctrl or Cmd held, would type.
fn character(ev: &KeyEvent) -> Option<char> {
    match &ev.key {
        Key::Command(ch) => Some(ch.to_ascii_lowercase()),
        Key::Text(text) => text.chars().next().map(|ch| ch.to_ascii_lowercase()),
        _ => None,
    }
}

impl AppState {
    /// Runs before the focused control. Returns whether the key was taken.
    pub fn shortcut_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.show_sign_in() || self.waiting() && !self.startup.ready {
            return false;
        }
        let code = tx.physical_key();
        let mods = ev.mods;
        // Ctrl is Cmd off macOS.
        let command = (mods.ctrl || mods.cmd || mods.logo) && !mods.alt && !mods.shift;
        let taken = if command && code == Some(Code::Backquote) {
            self.terminal_drawer_key(tx)
        } else if command && character(ev) == Some('n') {
            self.new_conversation_key(tx)
        } else {
            self.terminal_size_key(ev, tx) || self.navigation_mode_key(ev, tx)
        };
        if taken {
            tx.instant();
        }
        taken
    }

    fn terminal_drawer_key(&mut self, tx: &mut Tx) -> bool {
        if self.startup.phone.get() == Some(true)
            || self.tab.is_standalone()
            || self.active_project().is_none()
            || self.has_blocking_modal()
            || self.nav.palette.open
        {
            return false;
        }
        if tx.key_repeat() {
            return true;
        }
        self.nav.navigating = false;
        if self.tab == Tab::Terminal {
            // The full page's terminal moves into the drawer.
            self.open_tab(Tab::Conversation);
        }
        self.toggle_terminal_drawer();
        if self.shell.terminal_drawer_open && self.drawer_pty().is_some() {
            tx.focus(DRAWER_CANVAS, false);
        }
        true
    }

    fn new_conversation_key(&mut self, tx: &Tx) -> bool {
        if self.projects.is_empty() || self.has_blocking_modal() {
            return false;
        }
        if !tx.key_repeat() {
            self.close_palette();
            self.nav.navigating = false;
            self.open_new_conversation();
        }
        true
    }

    /// Ctrl with `+` or `-` in a focused terminal changes its text size.
    fn terminal_size_key(&mut self, ev: &KeyEvent, tx: &Tx) -> bool {
        let in_terminal = tx.focused().is_some_and(|key| {
            key == DRAWER_CANVAS || key == PAGE_CANVAS || key.starts_with(PINNED_TERMINAL)
        });
        if !in_terminal || !ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }
        let step = match (character(ev), tx.physical_key()) {
            (Some('+' | '='), _) | (_, Some(Code::NumpadAdd)) => 1.0,
            (Some('-'), _) | (_, Some(Code::NumpadSubtract)) => -1.0,
            _ => return false,
        };
        let mobile = self.startup.phone.get() == Some(true);
        let size = self.terminal_size(mobile);
        let next = (size + step).clamp(10.0, 24.0);
        if next != size {
            self.settings_set_terminal_font_size(mobile, next as u8);
        }
        true
    }

    /// Ctrl+Space starts and ends a mode where single keys move between agents.
    fn navigation_mode_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let code = tx.physical_key();
        let mods = ev.mods;
        let toggle =
            mods.ctrl && !mods.alt && !mods.shift && !mods.logo && code == Some(Code::Space);
        if !self.nav.navigating {
            let typing = tx.text_focused() && !COMPOSERS.iter().any(|key| tx.focus_within(key));
            if !toggle || typing || self.has_blocking_modal() || self.nav.palette.open {
                return false;
            }
            self.nav.navigating = !tx.key_repeat();
            return true;
        }
        if toggle {
            self.nav.navigating = tx.key_repeat();
            return true;
        }
        let key = if is_modifier(code) {
            NavigationKey::Ignore
        } else {
            navigation_key(ev, code)
        };
        let target = match key {
            NavigationKey::Ignore => return false,
            NavigationKey::Leave | NavigationKey::Done => {
                self.nav.navigating = false;
                return key == NavigationKey::Done;
            }
            NavigationKey::Agent(delta) => self.agent_by_step(delta),
            NavigationKey::Member(delta) => self.member_by_step(delta),
            NavigationKey::Jump(index) => self.listed_agents().get(index).map(|s| s.id.clone()),
        };
        if let Some(id) = target {
            self.select_session(&id);
            tx.scroll_into_view(format!("sess-{id}"));
        }
        true
    }

    /// The lead agents on the sidebar's list, top to bottom, leaving out folded groups.
    fn listed_agents(&self) -> Vec<&SessionEntry> {
        let scope = self.sidebar_scope();
        self.sidebar_sections(&scope, self.nav.sidebar.all_agents)
            .into_iter()
            .filter(|section| {
                section
                    .group
                    .is_none_or(|group| !self.nav.sidebar.folded_groups.contains(group.id()))
            })
            .flat_map(|section| section.groups)
            .flat_map(|group| group.roots)
            .collect()
    }

    fn agent_by_step(&self, delta: isize) -> Option<String> {
        let agents = self.listed_agents();
        let current = self.selected_session_id.as_deref().map(|id| self.family_root_id(id));
        let at = agents.iter().position(|s| Some(&s.id) == current.as_ref());
        let next = step(at, delta, agents.len())?;
        Some(agents[next].id.clone())
    }

    /// The next member of the open agent's family, its lead first and each member's own
    /// subagents below it.
    fn member_by_step(&self, delta: isize) -> Option<String> {
        fn add<'a>(scope: &[&'a SessionEntry], id: &str, family: &mut Vec<&'a str>) {
            for member in scope.iter().filter(|s| s.parent_id.as_deref() == Some(id)) {
                family.push(&member.id);
                add(scope, &member.id, family);
            }
        }
        let current = self.selected_session_id.as_deref()?;
        let scope = self.sidebar_scope();
        let root = self.family_root_id(current);
        let mut family = vec![root.as_str()];
        add(&scope, &root, &mut family);
        let at = family.iter().position(|id| *id == current)?;
        step(Some(at), delta, family.len()).map(|next| family[next].to_owned())
    }
}

/// Moves by `delta` through `len` places, wrapping. From nowhere it starts at an end.
fn step(at: Option<usize>, delta: isize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let from = at.map_or(if delta > 0 { -1 } else { 0 }, |at| at as isize);
    Some((from + delta).rem_euclid(len as isize) as usize)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use rune::{Env, Mods, Runtime};

    use super::*;
    use crate::state::{ConnState, MobileScreen};

    const CTRL: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: true,
        logo: false,
        cmd: false,
    };

    thread_local! {
        /// Whether the app took each key, so the focused control never saw it.
        static TAKEN: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    }

    fn capture(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let taken = crate::app_on_key_capture(s, ev, tx);
        TAKEN.with_borrow_mut(|all| all.push(taken));
        taken
    }

    /// The app's capture hook, which `Runtime` keeps to itself, run before everything inside.
    fn view(s: &AppState, cx: &mut rune::Cx<AppState>) -> rune::El {
        rune::col()
            .w_full()
            .h_full()
            .on_key_preview(capture)
            .child(crate::views::view(s, cx))
    }

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);
        rt
    }

    /// Presses a key and returns whether the app took it.
    fn press(rt: &mut Runtime<AppState>, key: Key, code: Code, mods: Mods) -> bool {
        TAKEN.with_borrow_mut(Vec::clear);
        rt.key_with(KeyEvent { key, mods }, code, None);
        settle(rt);
        TAKEN.with_borrow(|all| all.contains(&true))
    }

    fn shows(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn focus(rt: &mut Runtime<AppState>, key: &str) {
        let target = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("{key} not shown"));
        let [x, y, w, h] = target.target;
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(rt);
    }

    /// The full terminal page with its canvas focused.
    fn terminal() -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Terminal;
        state.mobile_screen = MobileScreen::Detail;
        state.conn = ConnState::Live;
        let mut rt = runtime(state);
        focus(&mut rt, PAGE_CANVAS);
        rt
    }

    #[test]
    fn a_focused_terminal_keeps_every_key_the_app_does_not_take() {
        let mut rt = terminal();
        for (ch, code) in [('c', Code::KeyC), ('p', Code::KeyP), ('r', Code::KeyR)] {
            assert!(!press(&mut rt, Key::Command(ch), code, CTRL), "Ctrl+{ch}");
        }
        assert!(!press(&mut rt, Key::Text("n".into()), Code::KeyN, Mods::default()));
        assert!(!press(
            &mut rt,
            Key::Text("`".into()),
            Code::Backquote,
            Mods::default()
        ));
        assert!(!press(&mut rt, Key::Text(" ".into()), Code::Space, Mods::default()));

        assert!(press(&mut rt, Key::Command('n'), Code::KeyN, CTRL));
        assert_eq!(rt.state.tab, Tab::NewConversation);
    }

    #[test]
    fn the_drawer_key_moves_the_page_terminal_into_the_drawer_and_folds_it() {
        let mut rt = terminal();
        assert!(press(&mut rt, Key::Command('`'), Code::Backquote, CTRL));
        assert_eq!(rt.state.tab, Tab::Conversation);
        assert!(rt.state.shell.terminal_drawer_open);
        assert!(press(&mut rt, Key::Command('`'), Code::Backquote, CTRL));
        assert!(!rt.state.shell.terminal_drawer_open);
    }

    #[test]
    fn text_size_keys_only_work_in_a_terminal() {
        let mut rt = terminal();
        let size = |rt: &Runtime<AppState>| rt.state.terminal_size(false);
        let before = size(&rt);
        assert!(press(&mut rt, Key::Command('='), Code::Equal, CTRL));
        assert_eq!(size(&rt), before + 1.0);
        for _ in 0..30 {
            assert!(press(&mut rt, Key::Command('-'), Code::Minus, CTRL));
        }
        assert_eq!(size(&rt), 10.0);

        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        let mut rt = runtime(state);
        assert!(!press(&mut rt, Key::Command('='), Code::Equal, CTRL));
    }

    #[test]
    fn navigation_mode_moves_between_agents_until_it_is_left() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        let mut rt = runtime(state);
        let listed: Vec<String> = rt.state.listed_agents().iter().map(|s| s.id.clone()).collect();
        assert!(listed.len() >= 2);
        rt.update(|s, _| s.select_session(&listed[0].clone()));
        settle(&mut rt);

        // `view` hears keys only while something inside has focus; the window always does.
        let press = |rt: &mut Runtime<AppState>, key, code, mods| {
            rt.update(|_, tx| tx.focus(COMPOSERS[0], false));
            settle(rt);
            press(rt, key, code, mods)
        };
        // Single keys mean nothing until the mode is on.
        let plain = Mods::default();
        assert!(!press(&mut rt, Key::Text("d".into()), Code::KeyD, plain));
        assert!(press(&mut rt, Key::Command(' '), Code::Space, CTRL));
        assert!(shows(&rt, "navigation-hint"));
        assert!(press(&mut rt, Key::Text("d".into()), Code::KeyD, plain));
        assert_eq!(rt.state.selected_session_id.as_ref(), Some(&listed[1]));
        assert!(press(&mut rt, Key::Text("a".into()), Code::KeyA, plain));
        assert_eq!(rt.state.selected_session_id.as_ref(), Some(&listed[0]));
        assert!(press(&mut rt, Key::Text("2".into()), Code::Digit2, plain));
        assert_eq!(rt.state.selected_session_id.as_ref(), Some(&listed[1]));

        assert!(press(&mut rt, Key::Escape, Code::Escape, plain));
        assert!(!shows(&rt, "navigation-hint"));
        // Any other key leaves the mode and still does what it does.
        press(&mut rt, Key::Command(' '), Code::Space, CTRL);
        assert!(!press(&mut rt, Key::Text("x".into()), Code::KeyX, plain));
        assert!(!rt.state.nav.navigating);
    }
}
