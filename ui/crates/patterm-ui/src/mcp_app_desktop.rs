//! Lazy out-of-process CEF OSR desktop client for inline MCP Apps in Rune.
//!
//! Zero Chromium runs at desktop startup: `patterm-browser-engine` is
//! discovered and spawned only when a desktop MCP App card needs to render,
//! renders BGRA->RGBA frames into a private double-buffered shared-memory file,
//! and shuts down cleanly when idle or when the app exits.
//!
//! On `wasm32` and `android` every function is a no-op (`mcp_app_web.rs` and
//! `mcp_app_android.rs` handle those targets).

/// Events pushed from the `patterm-browser-engine` sidecar back into `AppState`.
#[derive(Clone, Debug)]
pub enum DesktopAppEvent {
    FrameUpdated {
        slot_key: String,
    },
    SizeChanged {
        slot_key: String,
        height: f32,
    },
    DisplayModeChanged {
        slot_key: String,
        fullscreen: bool,
    },
    Message {
        slot_key: String,
        text: String,
        token: u32,
    },
    OpenLink {
        url: String,
    },
    Error {
        slot_key: Option<String>,
        message: String,
    },
}

/// Availability of the lazy `patterm-browser-engine` sidecar on desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopEngineStatus {
    /// Not yet needed (zero Chromium spawned).
    Idle,
    /// Running and ready to render views.
    Running,
    /// `patterm-browser-engine` binary was not found on this machine.
    Unavailable,
    /// Sidecar failed to start or exited unexpectedly.
    Failed(String),
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver};
    use std::sync::{Mutex, OnceLock};

    use patterm_protocol::figures::{
        McpAppEngineCommand, McpAppEngineEvent, McpAppKeyKind, McpAppMouseButton,
    };
    use rune::Pixels;

    use super::{DesktopAppEvent, DesktopEngineStatus};

    const MAX_FRAME_DIM: u32 = 4096;
    const MAX_FRAME_BYTES: usize = (MAX_FRAME_DIM as usize) * (MAX_FRAME_DIM as usize) * 4;

    struct SlotEntry {
        sha256: String,
        url: String,
        shm_base: PathBuf,
        width: u32,
        height: u32,
        scale_factor: f32,
        last_seq: u64,
        pixels: Option<Pixels>,
        frame_size: [u32; 2],
        error: Option<String>,
        figure_state: Option<(HashMap<String, String>, bool)>,
    }

    struct RunningEngine {
        child: Child,
        stdin: ChildStdin,
        rx: Receiver<McpAppEngineEvent>,
    }

    struct Manager {
        status: DesktopEngineStatus,
        engine: Option<RunningEngine>,
        slots: HashMap<String, SlotEntry>,
        waker: Option<rune::Waker>,
        shm_dir: Option<PathBuf>,
        next_shm_id: AtomicU64,
        pending_events: Vec<DesktopAppEvent>,
    }

    impl Default for Manager {
        fn default() -> Self {
            Self {
                status: DesktopEngineStatus::Idle,
                engine: None,
                slots: HashMap::new(),
                waker: None,
                shm_dir: None,
                next_shm_id: AtomicU64::new(1),
                pending_events: Vec::new(),
            }
        }
    }

    impl Drop for Manager {
        fn drop(&mut self) {
            self.shutdown_engine();
        }
    }

    impl Manager {
        fn ensure_shm_dir(&mut self) -> Option<PathBuf> {
            if let Some(dir) = &self.shm_dir {
                return Some(dir.clone());
            }
            let base = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(std::env::temp_dir);
            let dir = base.join(format!("patterm-mcp-apps-{}", std::process::id()));
            if fs::create_dir_all(&dir).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
                }
                self.shm_dir = Some(dir.clone());
                Some(dir)
            } else {
                None
            }
        }

        fn ensure_engine(&mut self) -> bool {
            if let Some(running) = &mut self.engine {
                if running.child.try_wait().ok().flatten().is_none() {
                    return true;
                }
                self.engine = None;
            }
            let Some(binary) = locate_engine_binary() else {
                self.status = DesktopEngineStatus::Unavailable;
                return false;
            };
            let mut cmd = Command::new(&binary);
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            // On Linux, ensure sibling `libcef.so` is found and preloaded before
            // `libc.so.6` (required by CEF's `dlsym(RTLD_NEXT, "close")` hook).
            #[cfg(target_os = "linux")]
            if let Some(parent) = binary.parent() {
                let mut paths = vec![parent.to_path_buf()];
                if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
                    paths.extend(std::env::split_paths(&existing));
                }
                if let Ok(joined) = std::env::join_paths(paths) {
                    cmd.env("LD_LIBRARY_PATH", joined);
                }
                let libcef = parent.join("libcef.so");
                if libcef.is_file() {
                    let mut preloads = vec![libcef];
                    if let Some(existing) = std::env::var_os("LD_PRELOAD") {
                        preloads.extend(std::env::split_paths(&existing));
                    }
                    if let Ok(joined) = std::env::join_paths(preloads) {
                        cmd.env("LD_PRELOAD", joined);
                    }
                }
            }
            let mut child = match cmd.spawn() {
                Ok(child) => child,
                Err(err) => {
                    self.status = DesktopEngineStatus::Failed(format!(
                        "Could not start browser engine: {err}"
                    ));
                    return false;
                }
            };
            let Some(stdin) = child.stdin.take() else {
                let _ = child.kill();
                self.status =
                    DesktopEngineStatus::Failed("Browser engine stdin unavailable".into());
                return false;
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                self.status =
                    DesktopEngineStatus::Failed("Browser engine stdout unavailable".into());
                return false;
            };
            let (tx, rx) = mpsc::channel();
            let waker = self.waker.clone();
            let _ = std::thread::Builder::new().name("mcp-app-engine-rx".into()).spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(event) = serde_json::from_str::<McpAppEngineEvent>(trimmed) {
                        if tx.send(event).is_err() {
                            break;
                        }
                        if let Some(waker) = &waker {
                            waker();
                        }
                    }
                }
            });
            self.engine = Some(RunningEngine { child, stdin, rx });
            self.status = DesktopEngineStatus::Running;
            true
        }

        fn send(&mut self, cmd: &McpAppEngineCommand) {
            let Ok(line) = serde_json::to_string(cmd) else {
                return;
            };
            if let Some(running) = &mut self.engine
                && (writeln!(running.stdin, "{line}").is_err() || running.stdin.flush().is_err())
            {
                self.status = DesktopEngineStatus::Failed("Browser engine pipe closed".into());
                self.engine = None;
            }
        }

        fn shutdown_engine(&mut self) {
            if let Some(mut running) = self.engine.take() {
                if let Ok(line) = serde_json::to_string(&McpAppEngineCommand::Shutdown) {
                    let _ = writeln!(running.stdin, "{line}");
                    let _ = running.stdin.flush();
                }
                drop(running.stdin);
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
                while std::time::Instant::now() < deadline {
                    if running.child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                if running.child.try_wait().ok().flatten().is_none() {
                    let _ = running.child.kill();
                    let _ = running.child.wait();
                }
            }
            for (_, slot) in self.slots.drain() {
                cleanup_slot_shm(&slot.shm_base);
            }
            if let Some(dir) = self.shm_dir.take() {
                let _ = fs::remove_dir_all(dir);
            }
            self.status = DesktopEngineStatus::Idle;
        }
    }

    fn cleanup_slot_shm(base: &Path) {
        for suffix in [0u8, 1u8] {
            let _ = fs::remove_file(format!("{}.{suffix}", base.display()));
        }
    }

    pub fn locate_engine_binary() -> Option<PathBuf> {
        if let Some(explicit) = std::env::var_os("PATTERM_BROWSER_ENGINE") {
            let path = PathBuf::from(explicit);
            if path.is_file() {
                return Some(path);
            }
        }
        let bin_name = if cfg!(windows) {
            "patterm-browser-engine.exe"
        } else {
            "patterm-browser-engine"
        };
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            for candidate in [
                dir.join("../Helpers/patterm-browser-engine.app/Contents/MacOS").join(bin_name),
                dir.join(bin_name),
                dir.join("browser-engine").join(bin_name),
                dir.join("browser-engine/Contents/MacOS").join(bin_name),
            ] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
        if let Some(root) = data_home {
            for candidate in [
                root.join("patterm-ui/browser-engine").join(bin_name),
                root.join("patterm-ui/browser-engine/Contents/MacOS").join(bin_name),
            ] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn manager() -> &'static Mutex<Manager> {
        static MANAGER: OnceLock<Mutex<Manager>> = OnceLock::new();
        MANAGER.get_or_init(|| Mutex::new(Manager::default()))
    }

    pub fn set_waker(waker: rune::Waker) {
        manager().lock().unwrap_or_else(|e| e.into_inner()).waker = Some(waker);
    }

    pub fn status() -> DesktopEngineStatus {
        manager().lock().unwrap_or_else(|e| e.into_inner()).status.clone()
    }

    pub fn is_available() -> bool {
        let mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        matches!(mgr.status, DesktopEngineStatus::Running) || locate_engine_binary().is_some()
    }

    pub fn ensure_slot(
        slot_key: &str,
        sha256: &str,
        url: &str,
        host_origin: &str,
        cookie: Option<String>,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let w = width.clamp(64, MAX_FRAME_DIM);
        let h = height.clamp(64, MAX_FRAME_DIM);
        let scale = scale_factor.clamp(0.5, 4.0);

        if let Some(slot) = mgr.slots.get_mut(slot_key)
            && slot.sha256 == sha256
            && slot.url == url
        {
            if slot.width != w || slot.height != h || (slot.scale_factor - scale).abs() > 0.01 {
                slot.width = w;
                slot.height = h;
                slot.scale_factor = scale;
                mgr.send(&McpAppEngineCommand::Resize {
                    slot_key: slot_key.to_owned(),
                    width: w,
                    height: h,
                    scale_factor: scale,
                });
            }
            return;
        }

        if !mgr.ensure_engine() {
            return;
        }
        let Some(shm_dir) = mgr.ensure_shm_dir() else {
            return;
        };
        if let Some(old) = mgr.slots.remove(slot_key) {
            cleanup_slot_shm(&old.shm_base);
        }
        let id = mgr.next_shm_id.fetch_add(1, Ordering::Relaxed);
        let shm_base = shm_dir.join(format!("slot-{id}.rgba"));
        let shm_path = shm_base.to_string_lossy().into_owned();
        mgr.slots.insert(
            slot_key.to_owned(),
            SlotEntry {
                sha256: sha256.to_owned(),
                url: url.to_owned(),
                shm_base,
                width: w,
                height: h,
                scale_factor: scale,
                last_seq: 0,
                pixels: None,
                frame_size: [w, h],
                error: None,
                figure_state: None,
            },
        );
        mgr.send(&McpAppEngineCommand::Open {
            slot_key: slot_key.to_owned(),
            url: url.to_owned(),
            host_origin: host_origin.to_owned(),
            cookie,
            shm_path,
            width: w,
            height: h,
            scale_factor: scale,
        });
    }

    pub fn retain_slots(active: &HashSet<String>) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let stale: Vec<String> =
            mgr.slots.keys().filter(|k| !active.contains(*k)).cloned().collect();
        for key in stale {
            if let Some(slot) = mgr.slots.remove(&key) {
                mgr.send(&McpAppEngineCommand::Close { slot_key: key });
                cleanup_slot_shm(&slot.shm_base);
            }
        }
    }

    pub fn clear() {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<String> = mgr.slots.keys().cloned().collect();
        for key in keys {
            if let Some(slot) = mgr.slots.remove(&key) {
                mgr.send(&McpAppEngineCommand::Close { slot_key: key });
                cleanup_slot_shm(&slot.shm_base);
            }
        }
    }

    pub fn slot_frame(slot_key: &str) -> Option<(Pixels, [u32; 2])> {
        let mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let slot = mgr.slots.get(slot_key)?;
        Some((slot.pixels.clone()?, slot.frame_size))
    }

    pub fn slot_error(slot_key: &str) -> Option<String> {
        let mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        mgr.slots.get(slot_key).and_then(|s| s.error.clone())
    }

    pub fn set_display_mode(slot_key: &str, fullscreen: bool) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::SetDisplayMode {
                slot_key: slot_key.to_owned(),
                fullscreen,
            });
        }
    }

    pub fn sync_figure_state(slot_key: &str, answers: &HashMap<String, String>, can_answer: bool) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = mgr.slots.get_mut(slot_key) else {
            return;
        };
        let unchanged = slot.figure_state.as_ref().is_some_and(|(prev_answers, prev_can)| {
            *prev_can == can_answer && prev_answers == answers
        });
        if unchanged {
            return;
        }
        slot.figure_state = Some((answers.clone(), can_answer));
        mgr.send(&McpAppEngineCommand::SetFigureState {
            slot_key: slot_key.to_owned(),
            answers: answers.clone(),
            can_answer,
        });
    }

    pub fn resolve_message(slot_key: &str, token: u32, accepted: bool) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::ResolveMessage {
                slot_key: slot_key.to_owned(),
                token,
                accepted,
            });
        }
    }

    pub fn send_mouse_move(slot_key: &str, x: i32, y: i32, leave: bool, modifiers: u32) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::MouseMove {
                slot_key: slot_key.to_owned(),
                x,
                y,
                leave,
                modifiers,
            });
        }
    }

    pub fn send_mouse_button(
        slot_key: &str,
        x: i32,
        y: i32,
        button: McpAppMouseButton,
        up: bool,
        click_count: i32,
        modifiers: u32,
    ) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::MouseButton {
                slot_key: slot_key.to_owned(),
                x,
                y,
                button,
                up,
                click_count,
                modifiers,
            });
        }
    }

    pub fn send_wheel(slot_key: &str, x: i32, y: i32, delta_x: i32, delta_y: i32, modifiers: u32) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::Wheel {
                slot_key: slot_key.to_owned(),
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            });
        }
    }

    pub fn send_key(
        slot_key: &str,
        kind: McpAppKeyKind,
        windows_key_code: i32,
        character: Option<char>,
        modifiers: u32,
    ) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::Key {
                slot_key: slot_key.to_owned(),
                kind,
                windows_key_code,
                character,
                modifiers,
            });
        }
    }

    pub fn send_text(slot_key: &str, text: String) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::Text {
                slot_key: slot_key.to_owned(),
                text,
            });
        }
    }

    pub fn send_focus(slot_key: &str, focused: bool) {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        if mgr.slots.contains_key(slot_key) {
            mgr.send(&McpAppEngineCommand::Focus {
                slot_key: slot_key.to_owned(),
                focused,
            });
        }
    }

    pub fn poll_events() -> Vec<DesktopAppEvent> {
        let mut mgr = manager().lock().unwrap_or_else(|e| e.into_inner());
        let mut incoming = Vec::new();
        if let Some(running) = &mgr.engine {
            while let Ok(ev) = running.rx.try_recv() {
                incoming.push(ev);
            }
        }
        for ev in incoming {
            match ev {
                McpAppEngineEvent::Ready { .. } => {
                    mgr.status = DesktopEngineStatus::Running;
                }
                McpAppEngineEvent::Frame {
                    slot_key,
                    width,
                    height,
                    seq,
                    byte_len,
                } => {
                    if width == 0
                        || height == 0
                        || width > MAX_FRAME_DIM
                        || height > MAX_FRAME_DIM
                        || byte_len > MAX_FRAME_BYTES
                    {
                        continue;
                    }
                    let expected =
                        (width as usize).saturating_mul(height as usize).saturating_mul(4);
                    if byte_len != expected {
                        continue;
                    }
                    if let Some(slot) = mgr.slots.get_mut(&slot_key) {
                        if seq <= slot.last_seq {
                            continue;
                        }
                        let path = format!("{}.{}", slot.shm_base.display(), seq % 2);
                        if let Ok(bytes) = fs::read(&path)
                            && bytes.len() == expected
                        {
                            slot.last_seq = seq;
                            slot.frame_size = [width, height];
                            slot.pixels = Some(Pixels::from_rgba(width, height, bytes));
                            slot.error = None;
                            mgr.pending_events.push(DesktopAppEvent::FrameUpdated { slot_key });
                        }
                    }
                }
                McpAppEngineEvent::SizeChanged { slot_key, height } => {
                    mgr.pending_events.push(DesktopAppEvent::SizeChanged { slot_key, height });
                }
                McpAppEngineEvent::DisplayModeChanged {
                    slot_key,
                    fullscreen,
                } => {
                    mgr.pending_events.push(DesktopAppEvent::DisplayModeChanged {
                        slot_key,
                        fullscreen,
                    });
                }
                McpAppEngineEvent::Message {
                    slot_key,
                    text,
                    token,
                } => {
                    mgr.pending_events.push(DesktopAppEvent::Message {
                        slot_key,
                        text,
                        token,
                    });
                }
                McpAppEngineEvent::OpenLink { url, .. } => {
                    mgr.pending_events.push(DesktopAppEvent::OpenLink { url });
                }
                McpAppEngineEvent::Closed { slot_key } => {
                    if let Some(slot) = mgr.slots.remove(&slot_key) {
                        cleanup_slot_shm(&slot.shm_base);
                    }
                }
                McpAppEngineEvent::Error { slot_key, message } => {
                    if let Some(key) = &slot_key
                        && let Some(slot) = mgr.slots.get_mut(key)
                    {
                        slot.error = Some(message.clone());
                    }
                    mgr.pending_events.push(DesktopAppEvent::Error { slot_key, message });
                }
            }
        }
        std::mem::take(&mut mgr.pending_events)
    }

    pub fn shutdown() {
        manager().lock().unwrap_or_else(|e| e.into_inner()).shutdown_engine();
    }
}

#[cfg(any(target_arch = "wasm32", target_os = "android"))]
mod imp {
    use std::collections::HashSet;

    use patterm_protocol::figures::{McpAppKeyKind, McpAppMouseButton};

    use super::{DesktopAppEvent, DesktopEngineStatus};

    pub fn set_waker(_waker: rune::Waker) {}
    pub fn status() -> DesktopEngineStatus {
        DesktopEngineStatus::Unavailable
    }
    pub fn is_available() -> bool {
        false
    }
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_slot(
        _slot_key: &str,
        _sha256: &str,
        _url: &str,
        _host_origin: &str,
        _cookie: Option<String>,
        _width: u32,
        _height: u32,
        _scale_factor: f32,
    ) {
    }
    pub fn retain_slots(_active: &HashSet<String>) {}
    pub fn clear() {}
    pub fn slot_frame(_slot_key: &str) -> Option<(rune::Pixels, [u32; 2])> {
        None
    }
    pub fn slot_error(_slot_key: &str) -> Option<String> {
        None
    }
    pub fn set_display_mode(_slot_key: &str, _fullscreen: bool) {}
    pub fn sync_figure_state(
        _slot_key: &str,
        _answers: &std::collections::HashMap<String, String>,
        _can_answer: bool,
    ) {
    }
    pub fn resolve_message(_slot_key: &str, _token: u32, _accepted: bool) {}
    pub fn send_mouse_move(_slot_key: &str, _x: i32, _y: i32, _leave: bool, _modifiers: u32) {}
    pub fn send_mouse_button(
        _slot_key: &str,
        _x: i32,
        _y: i32,
        _button: McpAppMouseButton,
        _up: bool,
        _click_count: i32,
        _modifiers: u32,
    ) {
    }
    pub fn send_wheel(
        _slot_key: &str,
        _x: i32,
        _y: i32,
        _delta_x: i32,
        _delta_y: i32,
        _modifiers: u32,
    ) {
    }
    pub fn send_key(
        _slot_key: &str,
        _kind: McpAppKeyKind,
        _windows_key_code: i32,
        _character: Option<char>,
        _modifiers: u32,
    ) {
    }
    pub fn send_text(_slot_key: &str, _text: String) {}
    pub fn send_focus(_slot_key: &str, _focused: bool) {}
    pub fn poll_events() -> Vec<DesktopAppEvent> {
        Vec::new()
    }
    pub fn shutdown() {}
}

pub use imp::{
    clear, ensure_slot, is_available, poll_events, resolve_message, retain_slots, send_focus,
    send_key, send_mouse_button, send_mouse_move, send_text, send_wheel, set_display_mode,
    set_waker, shutdown, slot_error, slot_frame, status, sync_figure_state,
};
