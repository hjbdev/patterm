//! The page-level host picker, on desktop and phone.

use rune::{El, Tx};
use rune_kit::Kit;
use rune_kit::headless::Placement;

use crate::components::{inline_select, inline_select_mobile};
use crate::state::AppState;
use crate::state::hosts::{HostList, HostScope, THIS_HOST, host_from_value};

/// A page's host picker (`SettingsChoice aria-label="Host"` on Vue's Usage, Routines and
/// Settings pages): This host, each host `list` offers, and the chosen host marked offline.
/// `None` when there is nothing to choose. `on_choose` gets the host (`None` is this host)
/// only when it changes; the page then clears its data and reloads.
#[allow(clippy::too_many_arguments)]
pub fn host_picker(
    key: impl Into<String>,
    s: &AppState,
    list: HostList,
    scope: &HostScope,
    access: impl for<'a> Fn(&'a mut AppState) -> &'a mut HostScope + Clone + 'static,
    on_choose: impl Fn(&mut AppState, Option<String>, &mut Tx) + Clone + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) -> Option<El> {
    let options = s.host_options(list, scope.selected());
    if options.is_empty() {
        return None;
    }
    let picker_access = access.clone();
    Some(inline_select(
        key,
        &scope.picker,
        &options,
        move |st: &mut AppState| &mut picker_access(st).picker,
        Some(scope.selected().unwrap_or(THIS_HOST)),
        "Host",
        Placement::BottomEnd,
        move |st: &mut AppState, value: &str, tx: &mut Tx| {
            let host = host_from_value(value);
            if access(st).selected() != host.as_deref() {
                on_choose(st, host, tx);
            }
        },
        k,
        layer,
    ))
}

/// `host_picker` on a phone: the same host choices through the mobile bottom-sheet select.
#[allow(clippy::too_many_arguments)]
pub fn host_picker_mobile(
    key: impl Into<String>,
    s: &AppState,
    list: HostList,
    scope: &HostScope,
    access: impl for<'a> Fn(&'a mut AppState) -> &'a mut HostScope + Clone + 'static,
    on_choose: impl Fn(&mut AppState, Option<String>, &mut Tx) + Clone + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
    bottom_pad: f32,
) -> Option<El> {
    let options = s.host_options(list, scope.selected());
    if options.is_empty() {
        return None;
    }
    let picker_access = access.clone();
    Some(inline_select_mobile(
        key,
        &scope.picker,
        &options,
        move |st: &mut AppState| &mut picker_access(st).picker,
        Some(scope.selected().unwrap_or(THIS_HOST)),
        "Host",
        Placement::BottomEnd,
        move |st: &mut AppState, value: &str, tx: &mut Tx| {
            let host = host_from_value(value);
            if access(st).selected() != host.as_deref() {
                on_choose(st, host, tx);
            }
        },
        k,
        layer,
        bottom_pad,
    ))
}
