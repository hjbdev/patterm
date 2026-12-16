//! Image paste in the Linux desktop shell (`patterm-shell`). WebKitGTK gives a page's
//! `paste` event no data when the system clipboard holds only an image, so Rune sees an empty
//! paste and the composer attaches nothing. After such a paste, the composer asks the shell for
//! the clipboard image through `window.pattermShell.readClipboardImage`, which only answers
//! inside a trusted paste on a Rune page (`crates/patterm-shell/src/bridge.js`).
//!
//! The shell answers asynchronously, so the image joins a per-thread queue, the app wakes, and
//! `AppState::poll` attaches it only if the composer that asked is still the one showing.
//! Other browsers have no `pattermShell` and keep their own paste data.

use std::cell::RefCell;
use std::collections::VecDeque;

/// What the shell found on the clipboard for one request.
#[derive(Debug)]
pub enum Pasted {
    Image {
        mime: String,
        bytes: Vec<u8>,
    },
    /// Over the shell's limit, so nothing was copied.
    TooLarge,
}

/// The composer an image paste was asked for, and which request it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub seq: u64,
    pub tab: crate::state::Tab,
    /// The agent the thread composer sends to, or `<host>:new-conversation` for a paired
    /// new-conversation draft; `None` for this host's new-conversation draft.
    pub route: Option<String>,
    /// The selected project, which owns the new-conversation draft.
    pub project: Option<String>,
}

thread_local! {
    static RESULTS: RefCell<VecDeque<(u64, Pasted)>> = const { RefCell::new(VecDeque::new()) };
    static WAKER: RefCell<Option<rune::Waker>> = const { RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

pub fn set_waker(waker: rune::Waker) {
    WAKER.with(|slot| slot.replace(Some(waker)));
}

/// Every answer since the last drain, oldest first.
pub fn drain() -> Vec<(u64, Pasted)> {
    RESULTS.with(|queue| queue.borrow_mut().drain(..).collect())
}

#[cfg(target_arch = "wasm32")]
fn push(seq: u64, pasted: Pasted) {
    RESULTS.with(|queue| queue.borrow_mut().push_back((seq, pasted)));
    if let Some(waker) = WAKER.with(|slot| slot.borrow().clone()) {
        waker();
    }
}

/// Asks the shell for the clipboard image, returning the request's number, or `None` outside
/// the desktop shell.
#[cfg(target_arch = "wasm32")]
pub fn request() -> Option<u64> {
    use base64::Engine as _;
    use wasm_bindgen::JsCast;

    let window = web_sys::window()?;
    let shell = js_sys::Reflect::get(&window, &"pattermShell".into()).ok()?;
    let read = js_sys::Reflect::get(&shell, &"readClipboardImage".into())
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    let promise = read
        .call0(&shell)
        .ok()?
        .dyn_into::<js_sys::Promise>()
        .ok()?;
    let seq = NEXT.with(|next| next.replace(next.get() + 1));
    wasm_bindgen_futures::spawn_local(async move {
        let Ok(answer) = wasm_bindgen_futures::JsFuture::from(promise).await else {
            return;
        };
        let field = |name: &str| js_sys::Reflect::get(&answer, &name.into()).ok();
        if field("tooLarge").is_some_and(|v| v.is_truthy()) {
            push(seq, Pasted::TooLarge);
            return;
        }
        let mime = field("mime").and_then(|v| v.as_string());
        let data = field("data").and_then(|v| v.as_string());
        if let (Some(mime), Some(data)) = (mime, data)
            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
            && !bytes.is_empty()
        {
            push(seq, Pasted::Image { mime, bytes });
        }
    });
    Some(seq)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn request() -> Option<u64> {
    None
}

/// The file name a pasted image takes, by type.
pub fn file_name(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "image.jpg",
        "image/webp" => "image.webp",
        "image/gif" => "image.gif",
        _ => "image.png",
    }
}
