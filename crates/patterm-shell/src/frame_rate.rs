//! WebKitGTK 2.42 and later pace page rendering near 60 fps on faster displays (the
//! `PreferPageRenderingUpdatesNear60FPS` feature, on by default), so a Rune page on a 120 Hz or
//! 360 Hz display animates at 60. While a Rune page (`/experimental/`) shows, the shell turns
//! that preference off so Rune keeps the display's rate. Every other page keeps the value WebKit
//! started with, and on a 60 Hz display nothing changes either way.
//!
//! The feature API is newer than the oldest WebKitGTK the shell runs on, and the webkit2gtk crate
//! doesn't wrap it, so its functions are looked up in the loaded library at start. Without them,
//! or without the feature, the shell leaves rendering as it was.

use std::ffi::{CStr, c_char, c_void};

use gtk::glib;
use gtk::glib::prelude::*;
use wry::WebViewExtUnix;

const FEATURE: &CStr = c"PreferPageRenderingUpdatesNear60FPS";

type GetSettings = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type GetAllFeatures = unsafe extern "C" fn() -> *mut c_void;
type ListLength = unsafe extern "C" fn(*mut c_void) -> usize;
type ListGet = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
type ListUnref = unsafe extern "C" fn(*mut c_void);
type Identifier = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type SetEnabled = unsafe extern "C" fn(*mut c_void, *mut c_void, glib::ffi::gboolean);
type GetEnabled = unsafe extern "C" fn(*mut c_void, *mut c_void) -> glib::ffi::gboolean;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// Looks `name` up among the libraries already loaded (`RTLD_DEFAULT`).
///
/// # Safety
/// `T` must be the function pointer type of the C function `name`.
unsafe fn symbol<T: Copy>(name: &CStr) -> Option<T> {
    const { assert!(size_of::<T>() == size_of::<*mut c_void>()) };
    // SAFETY: a null handle is glibc's RTLD_DEFAULT; the name is NUL-terminated.
    let found = unsafe { dlsym(std::ptr::null_mut(), name.as_ptr()) };
    // SAFETY: the caller names the symbol's type, and a function pointer is pointer-sized.
    (!found.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, T>(&found) })
}

/// The feature, held for the life of the web view, and the setter for it.
struct Preference {
    settings: glib::Object,
    list: *mut c_void,
    feature: *mut c_void,
    unref: ListUnref,
    set_enabled: SetEnabled,
    get_enabled: GetEnabled,
    /// Whether WebKit paced this view when the shell found it; pages other than Rune get it back.
    initial: bool,
    /// Whether WebKit's 60 fps pacing is on, as last set or as WebKit started it.
    paced: std::cell::Cell<bool>,
}

impl Preference {
    fn find(view: &glib::Object) -> Option<Self> {
        // SAFETY: each type matches the WebKitGTK 2.42 declaration of the function it names.
        let (settings_of, all, length, get, unref, identifier, set_enabled, get_enabled) = unsafe {
            (
                symbol::<GetSettings>(c"webkit_web_view_get_settings")?,
                symbol::<GetAllFeatures>(c"webkit_settings_get_all_features")?,
                symbol::<ListLength>(c"webkit_feature_list_get_length")?,
                symbol::<ListGet>(c"webkit_feature_list_get")?,
                symbol::<ListUnref>(c"webkit_feature_list_unref")?,
                symbol::<Identifier>(c"webkit_feature_get_identifier")?,
                symbol::<SetEnabled>(c"webkit_settings_set_feature_enabled")?,
                symbol::<GetEnabled>(c"webkit_settings_get_feature_enabled")?,
            )
        };
        // SAFETY: the list is returned owned and released below or in Drop; the features it
        // holds live as long as it does, and identifiers are NUL-terminated strings it owns.
        unsafe {
            // The view's settings, borrowed and then held by a new reference.
            let settings = settings_of(view.as_ptr().cast());
            if settings.is_null() {
                return None;
            }
            let settings: glib::Object =
                glib::translate::from_glib_none(settings.cast::<glib::gobject_ffi::GObject>());
            let list = all();
            if list.is_null() {
                return None;
            }
            let feature = (0..length(list))
                .map(|index| get(list, index))
                .find(|&feature| {
                    let id = identifier(feature);
                    !id.is_null() && CStr::from_ptr(id) == FEATURE
                });
            let Some(feature) = feature else {
                unref(list);
                return None;
            };
            let paced = get_enabled(settings.as_ptr().cast(), feature) != 0;
            Some(Self {
                settings,
                list,
                feature,
                unref,
                set_enabled,
                get_enabled,
                initial: paced,
                paced: std::cell::Cell::new(paced),
            })
        }
    }

    /// Rune pages render unpaced; every other page keeps the value WebKit started with.
    fn follow(&self, uri: Option<&str>) {
        self.set_paced(!is_rune(uri) && self.initial);
    }

    fn set_paced(&self, paced: bool) {
        if self.paced.replace(paced) == paced {
            return;
        }
        let settings = self.settings.as_ptr().cast();
        // SAFETY: `settings` is a live WebKitSettings and `feature` belongs to the held list.
        let now = unsafe {
            (self.set_enabled)(settings, self.feature, glib::ffi::gboolean::from(paced));
            (self.get_enabled)(settings, self.feature) != 0
        };
        tracing::info!(paced = now, "WebKit's 60 fps pacing changed for this page");
    }
}

impl Drop for Preference {
    fn drop(&mut self) {
        // SAFETY: the list was returned owned by webkit_settings_get_all_features.
        unsafe { (self.unref)(self.list) };
    }
}

fn is_rune(uri: Option<&str>) -> bool {
    uri.and_then(|uri| url::Url::parse(uri).ok())
        .is_some_and(|url| url.path().starts_with("/experimental/"))
}

/// Lets Rune pages in `webview` render at the display's rate; call before its first page shows.
pub fn follow_rune(webview: &wry::WebView) {
    let view = webview.webview();
    let Some(preference) = Preference::find(view.upcast_ref()) else {
        tracing::info!("WebKitGTK has no 60 fps pacing preference to change");
        return;
    };
    let uri = view.property::<Option<String>>("uri");
    preference.follow(uri.as_deref());
    view.connect_notify_local(Some("uri"), move |view, _| {
        let uri = view.property::<Option<String>>("uri");
        preference.follow(uri.as_deref());
    });
}
