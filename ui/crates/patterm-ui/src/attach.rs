//! Where a composer's attachment can come from, and the system screen each place opens. Those
//! screens hand over only what the user chose, so none of them needs an app permission.

use rune::FileDialogOptions;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachSource {
    Camera,
    Photos,
    Files,
}

/// Phones and browsers take whole media families. Desktop dialogs get extensions: Windows and
/// macOS match nothing else, and KDE before Frameworks 6.20 hides every file under `image/*`.
const PHOTO_TYPES: &[&str] = if cfg!(any(target_os = "android", target_arch = "wasm32")) {
    &["image/*", "video/*"]
} else {
    &[
        "png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "avif", "bmp", "tif", "tiff", "mp4",
        "m4v", "mov", "webm",
    ]
};

/// `MainActivity.kt` opens the camera when Rune's picker asks for this type.
const CAMERA_TYPE: &str = if cfg!(target_os = "android") {
    "image/vnd.patterm.camera"
} else {
    "image/*"
};

impl AttachSource {
    /// The places this device can offer, in menu order. A desktop has no system screen that
    /// takes a photo and hands it back, so it goes without the camera.
    pub fn available() -> impl Iterator<Item = Self> {
        has_camera()
            .then_some(Self::Camera)
            .into_iter()
            .chain([Self::Photos, Self::Files])
    }

    /// The picker to open. Call it just before opening one: a browser learns here whether the
    /// next picker is the camera.
    pub(crate) fn dialog(self) -> FileDialogOptions {
        #[cfg(target_arch = "wasm32")]
        web::use_camera(self == Self::Camera);
        match self {
            Self::Camera => FileDialogOptions {
                title: "Take a photo".into(),
                ..FileDialogOptions::default()
            }
            .filter("Photos", &[CAMERA_TYPE]),
            Self::Photos => FileDialogOptions {
                title: "Attach photos".into(),
                directory: pictures_folder(),
                ..FileDialogOptions::default()
            }
            .filter("Photos and videos", PHOTO_TYPES),
            // Any file: the server checks its content and says why it refuses one.
            Self::Files => FileDialogOptions {
                title: "Attach files".into(),
                ..FileDialogOptions::default()
            },
        }
    }
}

fn has_camera() -> bool {
    #[cfg(target_os = "android")]
    {
        crate::android::has_camera()
    }
    #[cfg(target_arch = "wasm32")]
    {
        web::has_camera()
    }
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    {
        false
    }
}

/// Where a desktop keeps its photos. Phones and browsers have their own library, and no such folder.
fn pictures_folder() -> Option<std::path::PathBuf> {
    std::env::home_dir()
        .map(|home| home.join("Pictures"))
        .filter(|folder| folder.is_dir())
}

#[cfg(target_arch = "wasm32")]
mod web {
    use wasm_bindgen::prelude::wasm_bindgen;

    // Rune's picker clicks a file input it adds to the page, and has no option for `capture`.
    // That click passes through the document before the browser opens anything.
    #[wasm_bindgen(inline_js = r#"
export function pattermHasCamera() {
  // Only phones and tablets have this property. Desktop browsers ignore the attribute.
  return 'capture' in HTMLInputElement.prototype;
}

export function pattermUseCamera(on) {
  document.removeEventListener('click', capture, true);
  if (on) document.addEventListener('click', capture, true);
}

function capture({ target }) {
  if (target?.type !== 'file') return;
  target.setAttribute('capture', 'environment');
  document.removeEventListener('click', capture, true);
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = pattermHasCamera)]
        pub fn has_camera() -> bool;
        #[wasm_bindgen(js_name = pattermUseCamera)]
        pub fn use_camera(on: bool);
    }
}
