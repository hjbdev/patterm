//! Responsive Patterm layout (`>= 640pt` desktop rail + sidebar + floating card; `< 640pt` phone F5 shell).

pub mod bots;
pub mod browser;
pub mod composer;
pub mod context_sidebar;
pub mod control_drawer;
pub mod conversation;
pub mod conversation_cards;
pub mod diff;
pub mod feed;
pub mod figure;
pub mod figures;
pub mod gallery;
pub mod get_started;
pub mod host_edit;
pub mod host_picker;
pub mod launch;
pub mod message_text;
pub mod mobile;
pub mod new_conversation;
pub mod notifications;
pub mod palette;
pub mod project_folders;
pub mod project_logo;
pub mod project_pages;
pub mod routines;
pub mod sandboxes;
pub mod sandboxes_dashboard;
pub mod sandboxes_git;
pub mod secrets;
pub mod settings;
pub mod sidebar;
pub mod sign_in;
pub mod task_drawer;
pub mod terminal;
pub mod terminal_drawer;
mod terminal_touch;
mod tiling;
mod todo_relations;
pub mod transcript;
pub mod usage;

use rune::{Color, Cursor, Cx, El, col, el, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::motion;
use crate::state::{AppState, Quit, SidebarMode, Tab};

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let kit = ds::patterm_kit();
    // Android already interpolates the keyboard inset. A second layout spring here
    // leaves focused fields behind the keyboard. Limit this to inset-change commits.
    let inset = cx.keyboard_inset();
    if s.shell.keyboard_inset.replace(inset) != inset {
        cx.reduced_motion(true);
    }
    #[cfg(target_os = "android")]
    if crate::android::reduced_motion() {
        cx.reduced_motion(true);
    }
    cx.foreground(kit.c.text_base);
    cx.press_cursor(Cursor::Pointer);
    cx.focus_ring(2.0, 1.0, kit.c.border_focus);

    if s.quit != Quit::No {
        return inset_page(quit_page(s), cx);
    }
    if s.show_sign_in() {
        return inset_page(sign_in::view(s, kit), cx);
    }

    let (w, h) = cx.window_size();
    let mobile = w < 640.0 || (cfg!(target_os = "android") && h < 480.0);
    s.startup.phone.set(Some(mobile));
    s.sheet_bottom.set(cx.safe_area()[2].max(cx.keyboard_inset()));
    let waiting = s.waiting();
    let phone = mobile || cfg!(target_os = "android");
    if waiting && (!s.startup.ready || s.startup.licences) {
        if phone {
            return inset_page(mobile::startup(s, kit), cx);
        }
        let c = ds::c();
        return inset_page(
            col()
                .key("reconnecting")
                .role("status")
                .w_full()
                .h_full()
                .fill(c.frame)
                .center()
                .gap(8.0)
                .padding(20.0)
                .child(
                    text(if s.workbench_retrying() {
                        "Workspace unavailable. Retrying…"
                    } else if s.conn == crate::state::ConnState::Connecting {
                        "Connecting…"
                    } else {
                        "Connection lost. Reconnecting…"
                    })
                    .color(c.primary)
                    .wrap(),
                )
                .child(
                    text(if cfg!(target_os = "android") && s.projects.is_empty() {
                        "Check your network and server address. Use Back to choose a server."
                    } else {
                        "Drafts are kept here. Pending messages won’t be resent automatically."
                    })
                    .color(c.text_muted)
                    .wrap(),
                )
                .children(
                    (s.conn == crate::state::ConnState::Disconnected)
                        .then(|| settings::offline_licences(s, kit)),
                ),
            cx,
        );
    }

    #[cfg(target_arch = "wasm32")]
    if !waiting {
        crate::history::sync_location(s);
    }
    let mut layer: Vec<El> = Vec::new();
    let root = if mobile {
        mobile::view(s, kit, cx, &mut layer)
    } else if s.tab == Tab::Feed {
        inset_page(feed_layout(s, kit, cx, &mut layer), cx)
    } else if s.tab.is_standalone() {
        inset_page(standalone_page(s, kit, cx, &mut layer), cx)
    } else {
        inset_page(desktop_layout(s, kit, cx, &mut layer), cx)
    };

    if let Some(version) = s.ui_build.installed.as_deref().filter(|_| !waiting) {
        // The server runs a newer release than this window; offer it without interrupting.
        let c = ds::c();
        let label = format!("Patterm {version} is installed.");
        let action = if cfg!(target_arch = "wasm32") {
            "Reload"
        } else {
            "Restart"
        };
        layer.push(
            row()
                .key("ui-build-installed")
                .role("status")
                .pin(
                    None,
                    Some(cx.safe_area()[0] + if phone { 48.0 } else { 12.0 }),
                    Some(cx.safe_area()[1] + 16.0),
                    None,
                )
                .radius(r::FULL)
                .fill(c.popover)
                .border(1.0, c.border)
                .pl(12.0)
                .pr(4.0)
                .py(4.0)
                .center_y()
                .gap(8.0)
                .child(text(label).font(ty::compact()).color(c.primary))
                .child(components::forms::xs_secondary_button(
                    action,
                    false,
                    AppState::ui_build_restart,
                    kit,
                )),
        );
    }

    if !cfg!(any(target_arch = "wasm32", target_os = "android"))
        && s.tab == Tab::Conversation
        && let Some((fs_key, fs_fig)) = s.mcp_app_fullscreen_entry()
    {
        layer.push(figures::desktop_mcp_app_fullscreen_layer(s, &fs_key, &fs_fig));
    }

    if s.show_waiting_notice() {
        // A connection notice is never a modal. Keep navigation, scrolling,
        // text selection and draft editing on the existing workspace.
        let c = ds::c();
        let label = if s.workbench_retrying() {
            "Retrying workspace…"
        } else {
            "Reconnecting…"
        };
        layer.push(
            row()
                .key("connection-status")
                .role("status")
                .label(label)
                .inert()
                .pin(
                    None,
                    Some(cx.safe_area()[0] + if phone { 48.0 } else { 12.0 }),
                    Some(cx.safe_area()[1] + 16.0),
                    None,
                )
                .radius(r::FULL)
                .fill(c.popover)
                .border(1.0, c.border)
                .px(12.0)
                .py(6.0)
                .child(text(label).font(ty::compact()).color(c.primary)),
        );
    }

    launch::mount_new_project(s, kit, mobile, &mut layer);
    launch::mount_new_agent(s, kit, mobile, &mut layer);
    sidebar::mount_project_dialogs(s, kit, mobile, &mut layer);
    launch::mount_confirm(s, kit, mobile, &mut layer);
    settings::mount_modals(s, kit, mobile, &mut layer);
    sandboxes::mount_modals(s, kit, mobile, &mut layer);
    routines::mount_dialogs(s, kit, mobile, &mut layer);
    secrets::mount_dialog(s, kit, mobile, &mut layer);
    context_sidebar::mount_link_edit(s, kit, mobile, &mut layer);
    palette::mount(s, kit, h, mobile, &mut layer);
    use crate::state::shell::Feedback;
    let notice = match &s.shell.feedback {
        Some((Feedback::LinkCopied, _)) => Some(("Link copied", &icons::CHECK)),
        Some((Feedback::Notice(notice), _)) => Some((notice.as_str(), &icons::CHECK)),
        Some((Feedback::ImportFailed(notice), _)) | Some((Feedback::ActionFailed(notice), _)) => {
            Some((notice.as_str(), &icons::ALERT_TRIANGLE))
        }
        Some((Feedback::GetStartedHidden(notice), _)) => Some((*notice, &icons::CHECK)),
        Some((Feedback::Saved, _)) if s.tab == Tab::Settings => Some(("Saved", &icons::CHECK)),
        _ => None,
    };
    if let Some((label, glyph)) = notice {
        let c = ds::c();
        let failed = matches!(
            s.shell.feedback,
            Some((Feedback::ImportFailed(_) | Feedback::ActionFailed(_), _))
        );
        let undo = matches!(s.shell.feedback, Some((Feedback::GetStartedHidden(_), _)));
        let toast = row();
        layer.push(motion::reveal(
            if undo { toast } else { toast.inert() }
                .key(format!("feedback-{label}"))
                .pin(
                    None,
                    Some(cx.safe_area()[0] + 12.0),
                    Some(cx.safe_area()[1] + 16.0),
                    None,
                )
                .role(if failed { "alert" } else { "status" })
                .label(label.to_owned())
                .radius(if failed { r::LG } else { r::FULL })
                .fill(c.popover)
                .border(1.0, c.border)
                .max_w((w - 32.0).min(420.0))
                .px(12.0)
                .py(6.0)
                .min_h(32.0)
                .center_y()
                .gap(6.0)
                .child(icon(glyph, 14.0).color(c.primary))
                .child(
                    text(label.to_owned()).font(ty::compact()).color(c.primary).min_w(0.0).wrap(),
                )
                .children(undo.then(|| {
                    components::forms::xs_ghost_button(
                        "Undo",
                        |st: &mut AppState| {
                            st.shell.feedback = None;
                            st.restore_get_started();
                        },
                        kit,
                    )
                    .key("feedback-undo")
                })),
            -3.0,
        ));
    }
    if s.nav.navigating {
        layer.push(navigation_hint(cx.safe_area()[2]));
    }
    let root = root.on_any_press(|st: &mut AppState, button, press, tx: &mut rune::Tx| {
        st.nav.navigating = false;
        crate::state::telemetry::observe_press(st, button, press, tx);
    });
    if let Some(url) = &s.link_menu {
        layer.push(message_text::link_sheet(url, s.sheet_bottom_inset()));
        return rune_kit::root(root, layer);
    }
    // `Cmd+K` / `Ctrl+K` reaches the palette even while a text field holds focus.
    // So do the keys that move between pinned panels, which come first.
    let keys = |st: &mut AppState, ev: &rune::KeyEvent, tx: &mut rune::Tx| {
        st.pins_key(ev, tx) || palette::handle_key(st, ev, tx)
    };
    // Only the outermost element hears a paste made outside a text field.
    rune_kit::root(root.on_key_preview(keys), layer).on_paste_content(
        |st: &mut AppState, content, tx: &mut rune::Tx| {
            terminal::paste_into_focused(st, content, tx);
        },
    )
}

/// What the keys do while Ctrl+Space's navigation mode is on.
fn navigation_hint(bottom_inset: f32) -> El {
    let c = ds::c();
    let hint = |keys: &'static str, does: &'static str| {
        row()
            .gap(6.0)
            .center_y()
            .child(text(keys).font(ty::mono_xs()).color(c.primary).single_line())
            .child(text(does).font(ty::caption()).color(c.text_muted).single_line())
    };
    row()
        .key("navigation-hint")
        .role("status")
        .label("Navigation mode. A and D move between agents, W and S between subagents, 1 to 9 jump, Escape is done.")
        .pin(Some(0.0), None, Some(0.0), Some(bottom_inset + 20.0))
        .justify_center()
        .inert()
        .child(
            row()
                .h(36.0)
                .px(16.0)
                .gap(16.0)
                .center_y()
                .radius(r::FULL)
                .fill(c.popover)
                .border(1.0, c.border)
                .child(text("Navigate").font(ty::compact()).color(c.primary).single_line())
                .child(hint("A D", "agents"))
                .child(hint("W S", "subagents"))
                .child(hint("1–9", "jump"))
                .child(hint("Esc", "done")),
        )
}

/// Keep a full-window layout inside the host's safe area, with the software keyboard's overlap
/// lifted too (`cx.safe_area()` is top/right/bottom/left). Phone layouts place these themselves
/// around their own parts so their sheets and tab bar can pad by the same values; desktop,
/// standalone and status pages get them here. Zero on desktop and an ordinary browser.
fn inset_page(root: El, cx: &mut Cx<AppState>) -> El {
    let safe = cx.safe_area();
    let bottom = safe[2].max(cx.keyboard_inset());
    if safe == [0.0; 4] && bottom == 0.0 {
        return root;
    }
    // Preserve the inner page's own padding.
    col()
        .w_full()
        .h_full()
        .fill(ds::c().frame)
        .pt(safe[0])
        .pr(safe[1])
        .pb(bottom)
        .pl(safe[3])
        .child(root)
}

/// Fills the window while Patterm stops, and until the server is back.
fn quit_page(s: &AppState) -> El {
    let c = ds::c();
    let page = col()
        .key("quit-page")
        .role("status")
        .w_full()
        .h_full()
        .fill(c.frame)
        .center()
        .gap(8.0)
        .padding(20.0);
    if s.quit == Quit::Stopping {
        return page
            .child(text("Stopping Patterm…").font(ty::dialog_title()).color(c.primary))
            .child(text("Stopping agents, commands and timers.").color(c.text_muted).wrap());
    }
    page.child(text("Patterm has stopped").font(ty::dialog_title()).color(c.primary))
        .child(
            text(
                "All agents, commands and timers have stopped. Saved conversations remain \
                 available to resume.",
            )
            .color(c.text_muted)
            .wrap(),
        )
        .child(
            text("Start Patterm on its machine and this page reconnects.")
                .color(c.text_muted)
                .wrap(),
        )
}

fn desktop_layout(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let window_w = cx.window_size().0;
    tiling::measure(s, cx);
    let mut workspace = row()
        .key("desktop-main-wrap")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .py(8.0)
        .pr(8.0)
        .child(workspace_card(s, k, cx, false, layer).h_full());
    if s.pins_tiled() {
        workspace = workspace.child(tiling::zone_gutter(s)).child(tiling::zone(s, k, cx, layer));
    }
    let mut root = row()
        .key("root-desktop")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .child(mode_rail(s))
        .children((!s.shell.sidebar_collapsed).then(|| sidebar::view(s, k, window_w, layer)))
        .child(workspace)
        .child(context_sidebar::view(s, k, cx))
        .children((!s.shell.sidebar_collapsed).then(|| sidebar::resize_handle(s, window_w)));
    if s.shell.notification_tray_open {
        root = root.child(notifications::desktop_panel(s));
    }
    root
}

/// The feed beside the rail. It covers every project, so no sidebar.
fn feed_layout(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let mut root = row()
        .key("root-desktop")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .child(mode_rail(s))
        .child(
            row()
                .key("desktop-main-wrap")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .h_full()
                .py(8.0)
                .pr(8.0)
                .child(card_chrome(
                    col()
                        .key("workspace-card")
                        .grow(1.0)
                        .min_w(0.0)
                        .min_h(0.0)
                        .h_full()
                        .instant_changes()
                        .fill(c.surface)
                        .child(feed::view(s, k, cx, false, layer)),
                    CardEdge::All,
                    c.border_shell,
                )),
        );
    if s.shell.notification_tray_open {
        root = root.child(notifications::desktop_panel(s));
    }
    root
}

/// `WorkbenchLayout.vue` `showStandalonePage`: Settings, Usage and Routines take the whole
/// window, without the rail or sidebar, under an `h-11` header with a back button.
fn standalone_page(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let content = match s.tab {
        Tab::Settings => settings::view(s, k, cx, false, layer),
        Tab::Usage => usage::view(s, k, false, layer),
        Tab::Sandboxes => sandboxes_dashboard::view(s, k, false, layer),
        _ => routines::view(s, k, false, layer),
    };
    let (title, subtitle, header_actions) = match s.tab {
        Tab::Settings => (s.tab.standalone_title(), None, Vec::new()),
        Tab::Usage => (
            s.tab.standalone_title(),
            usage::header_subtitle(s),
            usage::host_picker(s, k, layer, false).into_iter().collect(),
        ),
        Tab::Sandboxes => (
            s.tab.standalone_title(),
            sandboxes_dashboard::header_subtitle(s),
            sandboxes_dashboard::header_actions(s, k, layer, false),
        ),
        _ => (s.tab.standalone_title(), None, routines::header_actions(s, k, layer)),
    };
    let mut title_block = col().min_w(0.0).child(
        text(title)
            .font(rune::TextStyle::new(14.0, 600.0).lh(18.0))
            .color(c.primary)
            .single_line(),
    );
    if let Some(sub) = subtitle {
        title_block = title_block.child(
            text(sub)
                .key("standalone-subtitle")
                .font(ty::meta_11())
                .color(c.text_muted)
                .single_line(),
        );
    }
    let mut header = row()
        .key("standalone-header")
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .child(
            row()
                .key("standalone-back")
                .role("button")
                .label("Back to workbench")
                .help("Back  Esc")
                .focusable(true)
                .w(32.0)
                .h(32.0)
                .radius(r::TAB)
                .center()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.chip_bg)
                .press_fill(c.chip_hover)
                .press_scale(0.94)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.leave_standalone_page();
                })
                .child(icon(&icons::ARROW_LEFT, 16.0).color(c.text_muted)),
        )
        .child(title_block);
    if !header_actions.is_empty() {
        header = header
            .child(spacer())
            .child(row().key("standalone-actions").gap(8.0).center_y().children(header_actions));
    }
    let mut root = col()
        .key("standalone-page")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .child(header)
        .child(card_chrome(
            col()
                .key("workspace-card")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                // `mx-1.5 mb-1.5`.
                .mx(6.0)
                .mb(6.0)
                .instant_changes()
                .fill(c.surface)
                .child(content),
            CardEdge::Top,
            c.border_shell,
        ));
    if s.shell.notification_tray_open {
        root = root.child(notifications::desktop_panel(s));
    }
    root
}

/// `SidebarModeRail.vue`: the three sidebar modes and the feed, pinned bots, then Search, Notifications
/// and the app's own pages at the foot.
fn mode_rail(s: &AppState) -> El {
    let c = ds::c();
    let waiting = s.threads_waiting_count();
    let bots_dot = s.bots_attention();

    col()
        .key("mode-rail")
        .role("navigation")
        .label("Sidebar")
        .w(sz::RAIL_W)
        .h_full()
        .pt(10.0)
        .pb(8.0)
        .items_center()
        .instant_changes()
        .fill(c.frame)
        .child(
            col()
                .key("rail-modes")
                .gap(6.0)
                .w_full()
                .items_center()
                .child(mode_btn(
                    s,
                    SidebarMode::Threads,
                    &icons::MESSAGES_SQUARE,
                    (waiting > 0).then_some(RailBadge::Count(waiting)),
                ))
                .child(mode_btn(
                    s,
                    SidebarMode::Bots,
                    &icons::BOT,
                    bots_dot.map(RailBadge::Dot),
                ))
                .child(mode_btn(s, SidebarMode::Projects, &icons::FOLDERS, None))
                .child(feed_btn(s)),
        )
        .children(pinned_bots(s))
        .child(spacer().key("rail-spacer"))
        .child(
            col()
                .key("rail-utilities")
                .gap(4.0)
                .items_center()
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
                .children(s.onboarding.dismissed().then(|| {
                    utility_btn(
                        "rail-get-started",
                        &icons::LIST_CHECKS,
                        "Reopen Get started",
                        false,
                        AppState::restore_get_started,
                    )
                }))
                .children((s.shell.sidebar_collapsed && s.tab != Tab::Feed).then(|| {
                    utility_btn(
                        "rail-show-sidebar",
                        &icons::PANEL_LEFT,
                        "Show sidebar",
                        false,
                        |st| {
                            st.shell.sidebar_collapsed = false;
                        },
                    )
                }))
                .child(utility_btn(
                    "rail-search",
                    &icons::SEARCH,
                    "Search or jump to",
                    s.nav.palette.open,
                    |st| st.open_palette(),
                ))
                .child(notifications::bell_button(s))
                .child(utility_btn(
                    "rail-scheduled",
                    &icons::CALENDAR_CLOCK,
                    "Automations",
                    false,
                    |st| st.open_tab(Tab::Routines),
                ))
                .child(utility_btn("rail-usage", &icons::GAUGE, "Usage", false, |st| {
                    st.open_tab(Tab::Usage)
                }))
                .child(utility_btn(
                    "rail-sandboxes",
                    &icons::CUBE,
                    "Sandboxes",
                    false,
                    |st| st.open_tab(Tab::Sandboxes),
                ))
                .child(utility_btn(
                    "rail-settings",
                    &icons::SETTINGS,
                    "Settings",
                    false,
                    |st| {
                        let section = st.settings.section;
                        st.open_settings(section);
                    },
                )),
        )
}

enum RailBadge {
    /// Amber count of threads or questions waiting on the user.
    Count(usize),
    /// A dot: amber when a bot waits on the user, primary for an unread reply.
    Dot(bool),
}

fn mode_btn(
    s: &AppState,
    mode: SidebarMode,
    glyph: &'static rune::Icon,
    badge: Option<RailBadge>,
) -> El {
    let active = s.tab != Tab::Feed && s.sidebar_mode() == mode;
    rail_btn(mode.label(), glyph, active, badge, move |st| {
        // The feed has no sidebar to show the mode in.
        if st.tab == Tab::Feed {
            st.leave_standalone_page();
        }
        st.choose_sidebar_mode(mode);
    })
}

/// The feed, with a count of the questions waiting there.
fn feed_btn(s: &AppState) -> El {
    let waiting = s.feed.waiting_count();
    rail_btn(
        "Feed",
        &icons::ACTIVITY,
        s.tab == Tab::Feed,
        (waiting > 0).then_some(RailBadge::Count(waiting)),
        |st| {
            if st.tab != Tab::Feed {
                st.open_tab(Tab::Feed);
            }
        },
    )
}

/// A 40×40 `rounded-xl` mode button; the active one carries the `4×20` white bar.
fn rail_btn(
    label: &'static str,
    glyph: &'static rune::Icon,
    active: bool,
    badge: Option<RailBadge>,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let slug = label.to_lowercase();
    let mut wrap = row().key(format!("rail-mode-{slug}")).w_full().h(40.0).center();

    if active {
        wrap = wrap.child(
            el().key(format!("rail-mode-bar-{slug}"))
                .pin(Some(0.0), Some(10.0), None, None)
                .w(4.0)
                .h(20.0)
                .corners([0.0, 2.0, 2.0, 0.0])
                .fill(c.primary),
        );
    }

    let badge_el = badge.map(|b| match b {
        RailBadge::Count(n) => row()
            .key(format!("rail-mode-badge-{slug}"))
            .pin(None, Some(-2.0), Some(-2.0), None)
            .h(16.0)
            .min_w(16.0)
            .px(4.0)
            .radius(r::FULL)
            .center()
            .fill(c.amber_badge)
            .child(
                text(n.to_string())
                    .font(rune::TextStyle::new(10.0, 600.0).lh(10.0))
                    .color(c.primary_fg)
                    .single_line(),
            ),
        RailBadge::Dot(amber) => el()
            .key(format!("rail-mode-badge-{slug}"))
            .pin(None, Some(6.0), Some(6.0), None)
            .w(8.0)
            .h(8.0)
            .radius(r::FULL)
            .fill(if amber { c.amber_badge } else { c.primary }),
    });

    wrap.child(
        row()
            .key(format!("rail-mode-btn-{slug}"))
            .role("tab")
            .label(label)
            .help(label)
            .checked(active)
            .focusable(true)
            .w(40.0)
            .h(40.0)
            .radius(r::XL)
            .center()
            .fill(if active {
                c.rail_active
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(if active { c.rail_active } else { c.chip_bg })
            .press_fill(if active { c.rail_active } else { c.chip_hover })
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                on_press(st);
            })
            .child(icon(glyph, 18.0).color(if active { c.primary } else { c.text_muted }))
            .children(badge_el),
    )
}

/// `SidebarModeRail.vue` pinned bots: a `w-6 bg-white/8%` divider, then each pinned bot's 24px
/// avatar in a 40px rail button, with its unread dot and an amber dot while a helper waits.
fn pinned_bots(s: &AppState) -> Option<El> {
    let c = ds::c();
    let bots: Vec<_> = s.bots.bots.iter().filter(|b| b.enabled && b.pinned).collect();
    if bots.is_empty() {
        return None;
    }
    let active = (s.tab == Tab::Bots).then(|| s.bots.selected_bot_id.clone()).flatten();
    Some(
        col()
            .key("rail-pinned-bots")
            .w_full()
            .items_center()
            .gap(6.0)
            .child(el().key("rail-pinned-divider").my(8.0).w(24.0).h(1.0).fill(c.tree_line))
            .children(bots.into_iter().map(|bot| {
                let selected = active.as_deref() == Some(bot.id.as_str());
                let id = bot.id.clone();
                let mut wrap = row().key(format!("rail-bot-{}", bot.id)).w_full().h(40.0).center();
                if selected {
                    wrap = wrap.child(
                        el().key(format!("rail-bot-bar-{}", bot.id))
                            .pin(Some(0.0), Some(12.0), None, None)
                            .w(4.0)
                            .h(16.0)
                            .corners([0.0, 2.0, 2.0, 0.0])
                            .fill(c.primary),
                    );
                }
                let mut btn = row()
                    .key(format!("rail-bot-btn-{}", bot.id))
                    .role("button")
                    .label(bot.name.clone())
                    .help(bot.name.clone())
                    .focusable(true)
                    .w(40.0)
                    .h(40.0)
                    .radius(r::XL)
                    .center()
                    .fill(if selected {
                        c.rail_active
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover_fill(if selected { c.rail_active } else { c.chip_bg })
                    .press_fill(if selected {
                        c.rail_active
                    } else {
                        c.chip_hover
                    })
                    .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                        tx.instant();
                        st.open_tab(Tab::Bots);
                        st.select_bot(&id);
                    })
                    .child(bots::bot_avatar(s, bot, 24.0, s.bot_responding(&bot.id)))
                    .children(
                        (!selected)
                            .then(|| {
                                bot.process_id.as_deref().and_then(|pid| s.unread_urgency(pid))
                            })
                            .flatten()
                            .and_then(|u| components::status::urgency_dot(Some(u)))
                            .map(|dot| {
                                dot.key(format!("rail-bot-unread-{}", bot.id)).pin(
                                    None,
                                    Some(4.0),
                                    Some(4.0),
                                    None,
                                )
                            }),
                    )
                    .children(s.bot_waiting_helper(bot).then(|| {
                        el().key(format!("rail-bot-helper-{}", bot.id))
                            .pin(None, None, Some(4.0), Some(4.0))
                            .w(8.0)
                            .h(8.0)
                            .radius(r::FULL)
                            .fill(c.amber_badge)
                            .a11y_hidden()
                    }));
                if selected {
                    btn = btn.border(1.0, Color::WHITE.alpha(0.16));
                }
                wrap.child(btn)
            })),
    )
}

/// A 36×36 `rounded-xl` foot utility (`UTILITY` in `SidebarModeRail.vue`).
fn utility_btn(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    active: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .w(36.0)
        .h(36.0)
        .radius(r::XL)
        .center()
        .fill(if active {
            c.rail_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active { c.rail_active } else { c.chip_bg })
        .press_fill(if active { c.rail_active } else { c.chip_hover })
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(glyph, 18.0).color(if active { c.primary } else { c.text_muted }))
}

/// The desktop workspace card's height: the window less its insets and the 8 pt above and below.
fn workspace_height(cx: &Cx<AppState>) -> f32 {
    let safe = cx.safe_area();
    cx.window_size().1 - safe[0] - safe[2].max(cx.keyboard_inset()) - 16.0
}

pub(crate) fn workspace_card(
    s: &AppState,
    k: &Kit,
    cx: &mut Cx<AppState>,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let content = match s.tab {
        Tab::Conversation => conversation::view(s, k, cx, mobile, layer),
        Tab::Bots => bots::view(s, k, cx, mobile),
        Tab::Terminal => terminal::view(s, k, mobile, terminal_touch::shown(cx)),
        Tab::Diff => diff::view(s, k, mobile, layer),
        Tab::Figure => figure::view(s, k, cx, mobile),
        Tab::ProjectPages => project_pages::view_layered(s, k, mobile, layer),
        Tab::NewConversation => new_conversation::view(s, k, mobile, layer),
        Tab::Settings => settings::view(s, k, cx, mobile, layer),
        Tab::Routines => routines::view(s, k, mobile, layer),
        Tab::Usage => usage::view(s, k, mobile, layer),
        Tab::Sandboxes => sandboxes_dashboard::view(s, k, mobile, layer),
        Tab::Feed => feed::view(s, k, cx, mobile, layer),
    };
    let drawer = !mobile && s.shell.terminal_drawer_open && s.tab != Tab::Terminal;
    let card = col()
        .key("workspace-card")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .instant_changes()
        .fill(c.surface)
        .child(
            col()
                .key("workspace-content")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .child(content),
        )
        .children(
            drawer
                .then(|| terminal_drawer::view(s, terminal_touch::shown(cx), workspace_height(cx))),
        );
    // The phone uses the same rounded outline as Projects, with only a top hairline.
    if mobile {
        return card_chrome(card, CardEdge::Top, c.border_shell);
    }
    let tiled = s.pins_tiled();
    let card = card_chrome(card, CardEdge::All, tiling::edge(tiled && s.pins.focus.is_none()));
    if !tiled {
        return card;
    }
    card.on_hover_change(|st: &mut AppState, inside: bool, tx: &mut rune::Tx| {
        if !(inside && st.hover_pin(None, tx.clock())) {
            tx.live_only();
        }
    })
}

/// Which sides of the workspace card carry its `border_shell` hairline.
#[derive(Clone, Copy)]
enum CardEdge {
    All,
    Top,
}

/// The workspace card's rounded clip (`overflow-hidden rounded-xl`) and its hairline. The
/// hairline is its own pinned, pointer-free overlay, drawn after the card's content, so a
/// filled page (a conversation, the terminal canvas) can never paint over the card's edge.
fn card_chrome(card: El, edge: CardEdge, colour: Color) -> El {
    let radii = [r::XL; 4];
    let hairline = el()
        .key("workspace-card-border")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .corners(radii)
        .a11y_hidden();
    let hairline = match edge {
        CardEdge::All => hairline.border(1.0, colour),
        CardEdge::Top => hairline.border_sides([1.0, 0.0, 0.0, 0.0], colour),
    };
    card.corners(radii).clip_corners(radii).child(hairline)
}

/// Shared back button (`<-` to Phone Home list) matching `PhoneBackButton.vue`.
pub fn mobile_back_btn() -> El {
    crate::views::mobile::mobile_back_button()
}

#[cfg(test)]
mod verification {
    use patterm_protocol::conversation::{ControlOption, ControlSelector};
    use patterm_protocol::projects::ProjectKind;
    use patterm_protocol::workbench::{WorkbenchRead, WorkbenchSnapshot};
    use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
    use rune_kit::ComboboxEvent;

    use crate::net::NetEvent;
    use crate::state::conversation::ConversationUiState;
    use crate::state::{AppState, MobileScreen, MobileSection, ProjectEntry, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find_live(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn assert_in_viewport(el: &rune::ElementInfo, vw: f32, vh: f32, max_h: f32, label: &str) {
        let [x, y, w, h] = el.target;
        assert!(w > 20.0 && h > 20.0, "{label}: degenerate rect {:?}", el.target);
        assert!(
            x >= -0.5 && y >= -0.5 && x + w <= vw + 0.5 && y + h <= vh + 0.5,
            "{label}: rect {:?} escapes viewport ({vw}x{vh})",
            el.target
        );
        assert!(
            h <= max_h,
            "{label}: height {h} exceeds bounded max {max_h} (rect {:?})",
            el.target
        );
    }

    fn send_key(rt: &mut Runtime<AppState>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        settle(rt);
    }

    fn seed_50_models(state: &mut AppState) {
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.conversation = ConversationUiState::demo_shell();
        state.composer = TextEdit::new("");
        let mut options = Vec::with_capacity(50);
        for i in 0..50 {
            let (value, label, provider) = match i {
                0 => ("muse-ember-1.1", "Muse Ember 1.1 Free".into(), "OpenCode"),
                12 => ("claude-haiku-5.5", "Claude Haiku 5.5".into(), "OpenCode Go"),
                24 => ("gpt-6.2-astra", "GPT-6.2 Astra".into(), "OpenAI"),
                49 => ("grok-4.7", "Grok 4.7".into(), "OpenCode Go"),
                _ => (
                    "model",
                    format!("Synthetic Model {i:02}"),
                    if i % 2 == 0 { "OpenCode Go" } else { "OpenAI" },
                ),
            };
            let val = if value == "model" {
                format!("model-{i:02}")
            } else {
                value.to_owned()
            };
            options.push(ControlOption {
                value: val,
                label,
                description: Some(provider.into()),
            });
        }
        if let Some(snapshot) = state.conversation.snapshot.as_mut()
            && let Some(sel) = snapshot.controls.selectors.iter_mut().find(|s| s.id == "model")
        {
            sel.value = "gpt-6.2-astra".into();
            sel.options = options;
        }
    }

    #[test]
    fn model_combobox_with_50_options_stays_bounded_and_keyboard_navigable() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            seed_50_models(&mut state);
            state.conversation.combo_mut("model").step(ComboboxEvent::Toggle {
                current: Some("gpt-6.2-astra"),
            });

            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);

            let (content_key, max_h) = if vw < 640.0 {
                ("conv-sel-model-sheet", 460.0)
            } else {
                ("conv-sel-model-content", 360.0)
            };
            let content =
                find_live(&rt, content_key).expect("model combobox picker should be mounted");
            assert_in_viewport(&content, vw, vh, max_h, &format!("model combobox ({vw}x{vh})"));

            // Filter by typing "haiku" and confirm with Enter.
            send_key(&mut rt, Key::Text("haiku".into()));
            send_key(&mut rt, Key::Enter);
            assert!(
                !rt.state.conversation.combo("model").is_open(),
                "Enter must close model combobox"
            );
            let chosen = rt
                .state
                .conversation
                .selectors()
                .iter()
                .find(|s| s.id == "model")
                .map(|s| s.value.as_str());
            assert_eq!(chosen, Some("claude-haiku-5.5"));

            // Re-open, step with Down arrow + Enter, and verify keyboard selection changes value.
            rt.update(|s, _| {
                s.conversation.combo_mut("model").step(ComboboxEvent::Toggle {
                    current: Some("claude-haiku-5.5"),
                });
            });
            settle(&mut rt);
            send_key(&mut rt, Key::Down);
            send_key(&mut rt, Key::Enter);
            assert!(!rt.state.conversation.combo("model").is_open());
            let next_chosen = rt
                .state
                .conversation
                .selectors()
                .iter()
                .find(|s| s.id == "model")
                .map(|s| s.value.as_str());
            assert_ne!(next_chosen, Some("claude-haiku-5.5"));

            // Re-open and Escape must close without mutating selection.
            let before_esc = next_chosen.map(str::to_owned);
            rt.update(|s, _| {
                s.conversation.combo_mut("model").step(ComboboxEvent::Toggle {
                    current: before_esc.as_deref(),
                });
            });
            settle(&mut rt);
            assert!(rt.state.conversation.combo("model").is_open());
            send_key(&mut rt, Key::Escape);
            assert!(
                !rt.state.conversation.combo("model").is_open(),
                "Escape must dismiss model combobox"
            );
        }
    }

    #[test]
    fn reasoning_inline_select_supports_keyboard_navigation_and_escape() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.conversation = ConversationUiState::demo_shell();
        // All composer selectors (model, reasoning, mode) use ONE unified Combobox primitive
        // matching Vue `IntegratedControlPicker.vue` so their popover borders & surfaces never diverge.
        state.conversation.combo_mut("reasoning").step(ComboboxEvent::Toggle {
            current: Some("medium"),
        });

        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        let menu = find_live(&rt, "conv-sel-reasoning-content")
            .expect("reasoning combobox popover should be mounted");
        assert_in_viewport(&menu, 1280.0, 800.0, 320.0, "reasoning combobox");

        // Down steps from "medium" -> "high", Enter chooses & closes.
        send_key(&mut rt, Key::Down);
        send_key(&mut rt, Key::Enter);
        assert!(!rt.state.conversation.combo("reasoning").is_open());
        let val = rt
            .state
            .conversation
            .selectors()
            .iter()
            .find(|s| s.id == "reasoning")
            .map(|s| s.value.as_str());
        assert_eq!(val, Some("high"));

        // Re-open, type "low", Enter chooses & closes.
        rt.update(|s, _| {
            s.conversation.combo_mut("reasoning").step(ComboboxEvent::Toggle {
                current: Some("high"),
            });
        });
        settle(&mut rt);
        send_key(&mut rt, Key::Text("low".into()));
        send_key(&mut rt, Key::Enter);
        assert!(!rt.state.conversation.combo("reasoning").is_open());
        let after_filter = rt
            .state
            .conversation
            .selectors()
            .iter()
            .find(|s| s.id == "reasoning")
            .map(|s| s.value.as_str());
        assert_eq!(after_filter, Some("low"));

        // Re-open and press Escape -> closes without changing selection.
        rt.update(|s, _| {
            s.conversation.combo_mut("reasoning").step(ComboboxEvent::Toggle {
                current: Some("low"),
            });
        });
        settle(&mut rt);
        assert!(rt.state.conversation.combo("reasoning").is_open());
        send_key(&mut rt, Key::Escape);
        assert!(!rt.state.conversation.combo("reasoning").is_open());
        let after_esc = rt
            .state
            .conversation
            .selectors()
            .iter()
            .find(|s| s.id == "reasoning")
            .map(|s| s.value.as_str());
        assert_eq!(after_esc, Some("low"));
    }

    #[test]
    fn mentions_have_no_dedicated_button_and_drive_via_at_sign_keyboard() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.composer = TextEdit::new("");

        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        assert!(
            find_live(&rt, "conv-mention-btn").is_none(),
            "dedicated @ mention toolbar button must not exist"
        );
        assert!(
            find_live(&rt, "conv-mentions-content").is_none(),
            "mention popup must stay closed when no @ token is active"
        );

        // Typing `@car` opens the anchored mention popup inside the viewport.
        rt.update(|s, _| {
            s.composer = TextEdit::new("@car");
            s.composer.anchor = 4;
            s.composer.focus = 4;
            s.on_composer_changed();
        });
        settle(&mut rt);

        let popup =
            find_live(&rt, "conv-mentions-content").expect("typing @car must open mention popup");
        assert_in_viewport(&popup, 1280.0, 800.0, 300.0, "mention popup");

        // Keyboard Enter completes the active mention into a pill and closes the popup.
        rt.update(|s, _| {
            let consumed = s.handle_composer_mention_key(&KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            });
            assert!(consumed, "Enter while mention popup is open must be consumed");
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "conv-mentions-content").is_none(),
            "completing a mention must close the popup"
        );
        assert!(
            !rt.state.composer.marks().is_empty(),
            "completing a mention must insert a mention pill"
        );

        // Typing `@` opens with multiple items; Down steps active index; Escape dismisses.
        rt.update(|s, _| {
            s.composer = TextEdit::new("@");
            s.composer.anchor = 1;
            s.composer.focus = 1;
            s.on_composer_changed();
        });
        settle(&mut rt);
        assert!(find_live(&rt, "conv-mentions-content").is_some());
        assert_eq!(rt.state.conversation.mention_active, 0);

        rt.update(|s, _| {
            assert!(s.handle_composer_mention_key(&KeyEvent {
                key: Key::Down,
                mods: Mods::default(),
            }));
        });
        assert_eq!(rt.state.conversation.mention_active, 1);

        rt.update(|s, _| {
            assert!(s.handle_composer_mention_key(&KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            }));
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "conv-mentions-content").is_none(),
            "Escape must dismiss mention popup for current query"
        );
    }

    #[test]
    fn sidebar_project_combobox_with_35_projects_stays_bounded_and_searchable() {
        let mut state = AppState::demo();
        state.projects = (0..35)
            .map(|i| ProjectEntry {
                id: format!("proj_{i:02}"),
                name: format!("project-{i:02}"),
                path: format!("/srv/repos/project-{i:02}"),
                kind: ProjectKind::Workspace,
                host: (i % 5 == 0).then(|| "workstation".into()),
                host_id: None,
                remotes: Vec::new(),
                logo: None,
            })
            .collect();
        state.selected_project_id = Some("proj_00".into());
        state.shell.project_combo.step(ComboboxEvent::Toggle {
            current: Some("proj_00"),
        });

        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        let content = find_live(&rt, "sb-proj-picker-content")
            .expect("sidebar project combobox should be mounted");
        assert_in_viewport(&content, 1280.0, 800.0, 440.0, "sidebar project combobox");

        // Search and choose via keyboard.
        send_key(&mut rt, Key::Text("project-27".into()));
        send_key(&mut rt, Key::Enter);
        assert!(!rt.state.shell.project_combo.is_open());
        assert_eq!(rt.state.selected_project_id.as_deref(), Some("proj_27"));
    }

    #[test]
    fn quiet_workspace_recovers_after_a_failed_initial_read() {
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        let mut rt = Runtime::new(state, super::view, (390., 844.), Env::new(true, 1.));
        rt.update(|s, tx| {
            s.on_net_event(NetEvent::Connected, tx);
            s.on_net_event(
                NetEvent::RpcReply {
                    id: "workbench:1".into(),
                    ok: false,
                    result: None,
                    error: Some("timeout".into()),
                },
                tx,
            );
            assert!(s.workbench_retrying());
            s.poll(0., tx);
            s.poll(1.1, tx);
            let fresh = WorkbenchRead::Snapshot {
                epoch: "test".into(),
                version: 1,
                snapshot: WorkbenchSnapshot {
                    projects: vec![],
                    harnesses: vec![],
                    sidebar_state: Default::default(),
                    terminal_available: true,
                },
            };
            s.on_net_event(
                NetEvent::RpcReply {
                    id: "workbench:2".into(),
                    ok: true,
                    result: Some(serde_json::to_value(fresh).unwrap()),
                    error: None,
                },
                tx,
            );
            assert!(!s.workbench_retrying());
            assert!(s.startup.ready);
        });
    }

    #[test]
    fn live_hydration_clears_all_demo_state_with_zero_leaks() {
        let state = AppState::demo();
        assert!(
            !state.composer.text.is_empty(),
            "demo fixture starts with sample composer"
        );
        assert!(!state.messages.is_empty(), "demo fixture starts with sample messages");
        assert!(!state.shell.notifications.is_empty());
        assert!(!state.bots.bots.is_empty());
        assert!(!state.context.todos.is_empty());

        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        // Simulate connecting to a live server and receiving an empty workbench snapshot.
        rt.update(|s, tx| {
            s.on_net_event(NetEvent::Connected, tx);
            let empty_snapshot = WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version: 1,
                snapshot: WorkbenchSnapshot {
                    projects: Vec::new(),
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            };
            s.on_net_event(
                NetEvent::RpcReply {
                    id: "workbench:0".into(),
                    ok: true,
                    result: Some(serde_json::to_value(empty_snapshot).unwrap()),
                    error: None,
                },
                tx,
            );
        });
        settle(&mut rt);

        let s = &rt.state;
        assert!(
            s.composer.text.is_empty(),
            "demo composer text leaked: {:?}",
            s.composer.text
        );
        assert!(s.composer.marks().is_empty(), "demo composer pills leaked");
        assert!(s.messages.is_empty(), "demo transcript rows leaked");
        assert!(s.conversation.snapshot.is_none(), "demo conversation snapshot leaked");
        assert!(s.shell.notifications.is_empty(), "demo notifications leaked");
        assert!(s.shell.bots.is_empty(), "demo shell bots leaked");
        assert!(s.bots.bots.is_empty(), "demo bots leaked");
        assert!(s.bots.conversations.is_empty(), "demo bot conversations leaked");
        assert!(s.bots.composer.text.is_empty(), "demo bot composer leaked");
        assert!(s.context.todos.is_empty(), "demo todos leaked");
        assert!(s.context.scratchpads.is_empty(), "demo scratchpads leaked");
        assert!(s.context.history.is_empty(), "demo history leaked");
    }

    /// Connecting reads bot settings straight away, so the assistant's face shows in every
    /// sidebar mode, and a project's saved logo replaces its monogram.
    #[test]
    fn live_connect_loads_bot_faces_and_draws_project_logos() {
        use patterm_protocol::bots::BotAvatarKind;
        use patterm_protocol::harnesses::{FaceColor, FaceHat};

        let logo = "data:image/svg+xml;utf8,%3Csvg xmlns='http://www.w3.org/2000/svg' width='8' height='8'%3E%3Crect width='8' height='8' fill='red'/%3E%3C/svg%3E";
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        rt.update(|s, tx| {
            s.on_net_event(NetEvent::Connected, tx);
            let project = serde_json::json!({
                "project": {
                    "id": "proj_logo", "name": "acme", "path": "/srv/acme", "logo": logo,
                    "kind": "workspace", "snoozedUntil": null, "contextRevision": 0
                },
                "projectSessions": [], "processes": [], "worktrees": [], "timers": []
            });
            let read = WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version: 1,
                snapshot: WorkbenchSnapshot {
                    projects: vec![serde_json::from_value(project).expect("project")],
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            };
            s.on_net_event(
                NetEvent::RpcReply {
                    id: "workbench:1".into(),
                    ok: true,
                    result: Some(serde_json::to_value(read).unwrap()),
                    error: None,
                },
                tx,
            );
        });
        assert_eq!(rt.state.projects[0].logo.as_deref(), Some(logo));
        assert!(
            rt.state.bots.settings_in_flight,
            "bot settings are read on connect, not only when the Bots tab opens"
        );

        // The server's snake_case states, a camelCase one, and a face missing `cheeks`.
        let overview = serde_json::json!({
            "bots": [
                { "id": "assistant", "name": "Assistant", "avatar": { "kind": "face", "look": {
                    "color": "violet", "shape": "circle", "finish": "soft", "marking": "none",
                    "eyes": "sparkle", "mouth": "smile", "hat": "halo", "accent": "amber", "idle": "blink"
                } } },
                { "id": "catwalk", "name": "Catwalk", "avatar": { "kind": "mystery", "look": {} } },
                { "name": "No id" }
            ],
            "states": [
                { "bot_id": "assistant", "process_id": "proc_a", "session_id": "sess_a" },
                { "botId": "catwalk", "processId": "proc_c", "sessionId": null },
                { "nope": true }
            ],
            "remote": [], "voices": [], "revision": "r1"
        });
        rt.update(|s, tx| {
            s.on_net_event(
                NetEvent::RpcReply {
                    id: "bot_settings".into(),
                    ok: true,
                    result: Some(overview),
                    error: None,
                },
                tx,
            );
        });
        let s = &rt.state;
        assert!(s.bots.error.is_none(), "{:?}", s.bots.error);
        assert_eq!(s.bots.bots.len(), 2, "the entry without an id is dropped alone");
        let assistant = s.bot_avatar("assistant").expect("assistant avatar");
        assert_eq!(assistant.kind, BotAvatarKind::Face);
        assert_eq!(assistant.look.color, FaceColor::Violet);
        assert_eq!(assistant.look.hat, FaceHat::Halo);
        assert!(!assistant.look.cheeks);
        assert_eq!(s.bot_avatar("catwalk").expect("catwalk").kind, BotAvatarKind::Face);
        let process =
            |id: &str| s.bots.bots.iter().find(|b| b.id == id).and_then(|b| b.process_id.clone());
        assert_eq!(process("assistant").as_deref(), Some("proc_a"));
        assert_eq!(process("catwalk").as_deref(), Some("proc_c"));

        // The switcher's logo draws the image: no monogram tile fill, no monogram letter.
        settle(&mut rt);
        let elements = rt.elements();
        let (index, logo_el) = elements
            .iter()
            .enumerate()
            .find(|(_, e)| e.help.as_deref() == Some("acme") && !e.exiting)
            .expect("project logo mounted");
        assert!(logo_el.fill.a < 0.01, "logo draws pixels, not a monogram tile");
        assert!(
            !elements.iter().any(|e| e.parent == Some(index) && e.text.is_some()),
            "no monogram letter over a logo"
        );

        // A stopped parent keeps its live subagents nested under it (`activeAgentSessions`):
        // only a closed or absent parent makes them roots. Old stops and failures drop out.
        let session =
            |id: &str, parent: Option<&str>, status: &str, exited: Option<&str>, activity: &str| {
                serde_json::json!({
                    "id": id, "parentId": parent, "processId": format!("proc_{id}"),
                    "processStatus": status, "sessionRole": "agent", "resumeStatus": "resumable",
                    "activity": activity, "backgroundTasks": 0, "startedAt": "2026-12-14T09:00:00Z",
                    "exitedAt": exited, "title": id
                })
            };
        let tree = |sessions: Vec<serde_json::Value>, version: u64| {
            let project = serde_json::json!({
                "project": {
                    "id": "proj_tree", "name": "tree", "path": "/srv/tree",
                    "kind": "workspace", "snoozedUntil": null, "contextRevision": 0
                },
                "projectSessions": sessions, "processes": [], "worktrees": [], "timers": []
            });
            serde_json::to_value(WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version,
                snapshot: WorkbenchSnapshot {
                    projects: vec![serde_json::from_value(project).expect("tree project")],
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            })
            .unwrap()
        };
        let read = |rt: &mut Runtime<AppState>, result: serde_json::Value| {
            rt.update(|s, tx| {
                s.on_net_event(
                    NetEvent::RpcReply {
                        // The connection above is the first, so its reads answer `workbench:1`.
                        id: "workbench:1".into(),
                        ok: true,
                        result: Some(result),
                        error: None,
                    },
                    tx,
                );
            });
            settle(rt);
        };
        let old = Some("2020-01-01T00:00:00Z");
        let recent = Some("2999-01-01T00:00:00Z");
        read(
            &mut rt,
            tree(
                vec![
                    session("p", None, "exited", old, "idle"),
                    session("c1", Some("p"), "running", None, "working"),
                    session("c2", Some("p"), "running", None, "idle"),
                    session("c3", Some("p"), "exited", old, "idle"),
                    session("q", None, "closed", old, "idle"),
                    session("d", Some("q"), "running", None, "idle"),
                    session("e", Some("sess_absent"), "running", None, "idle"),
                    session("f", None, "failed", recent, "idle"),
                    session("g", None, "failed", old, "idle"),
                ],
                2,
            ),
        );
        let ids = |s: &AppState| {
            let mut ids: Vec<String> = s.sessions.iter().map(|x| x.id.clone()).collect();
            ids.sort();
            ids
        };
        assert_eq!(
            ids(&rt.state),
            ["c1", "c2", "d", "e", "f", "p"],
            "stopped ancestors stay; old stops and closed agents go"
        );
        let scope: Vec<&crate::state::SessionEntry> = rt.state.sessions.iter().collect();
        let mut roots: Vec<&str> =
            AppState::family_roots(&scope).iter().map(|x| x.id.as_str()).collect();
        roots.sort();
        assert_eq!(
            roots,
            ["d", "e", "f", "p"],
            "c1 and c2 stay under p; a closed or absent parent makes a root"
        );
        let parent = scope.iter().find(|x| x.id == "p").unwrap();
        assert_eq!(parent.status, "exited");
        assert!(
            AppState::family_waiting(&scope, parent),
            "a stopped parent needs the user"
        );
        rt.update(|s, _| {
            s.selected_project_id = Some("proj_tree".into());
            s.nav.sidebar.all_agents = false;
        });
        settle(&mut rt);
        let toggle = find_live(&rt, "sess-fam-p").expect("the stopped parent's member toggle");
        // c1 is at work, so it shows while the idle c2 stays folded away.
        assert_eq!(toggle.label.as_deref(), Some("Show 1 idle subagent"));
        assert!(find_live(&rt, "sess-c1").is_some() && find_live(&rt, "sess-c2").is_none());
        click(&mut rt, "sess-fam-p");
        let toggle = find_live(&rt, "sess-fam-p").expect("member toggle");
        assert_eq!(toggle.label.as_deref(), Some("Hide 1 idle subagent"));
        let row_x = |key: &str| find_live(&rt, key).unwrap_or_else(|| panic!("{key}")).target[0];
        for kid in ["sess-c1", "sess-c2"] {
            assert!(
                row_x(kid) > row_x("sess-p"),
                "{kid} is indented under the stopped parent"
            );
        }
        assert!(
            row_x("sess-d") <= row_x("sess-p") + 0.5,
            "d, under a closed parent, is a root row"
        );

        // Live: once the last subagent exits, the stopped parent has nothing left to hold.
        read(
            &mut rt,
            tree(
                vec![
                    session("p", None, "exited", old, "idle"),
                    session("c1", Some("p"), "exited", old, "idle"),
                    session("c2", Some("p"), "running", None, "idle"),
                ],
                3,
            ),
        );
        assert_eq!(ids(&rt.state), ["c2", "p"]);
        read(
            &mut rt,
            tree(
                vec![
                    session("p", None, "exited", old, "idle"),
                    session("c2", Some("p"), "exited", old, "idle"),
                ],
                4,
            ),
        );
        assert!(rt.state.sessions.is_empty(), "{:?}", ids(&rt.state));
        assert!(find_live(&rt, "sess-fam-p").is_none());

        // The same through incremental `workbench-patch` pushes, not only full reads.
        read(
            &mut rt,
            tree(
                vec![
                    session("p", None, "running", None, "working"),
                    session("c", Some("p"), "running", None, "working"),
                    session("r", None, "running", None, "working"),
                    session("k", Some("r"), "running", None, "working"),
                ],
                5,
            ),
        );
        let patch = |rt: &mut Runtime<AppState>, from: u64, sessions: serde_json::Value| {
            rt.update(|s, tx| {
                s.on_net_event(
                    NetEvent::ServerPush {
                        kind: "workbench-patch".into(),
                        payload: serde_json::json!({
                            "epoch": "e1", "from": from, "to": from + 1,
                            "changes": {"projects": {"change": [
                                {"id": "proj_tree", "projectSessions": sessions}
                            ]}}
                        }),
                    },
                    tx,
                );
            });
            settle(rt);
        };
        let roots = |s: &AppState| {
            let scope: Vec<&crate::state::SessionEntry> = s.sessions.iter().collect();
            let mut roots: Vec<String> =
                AppState::family_roots(&scope).iter().map(|x| x.id.clone()).collect();
            roots.sort();
            roots
        };
        assert_eq!(roots(&rt.state), ["p", "r"]);
        // Both parents stop; their subagents keep running.
        patch(
            &mut rt,
            5,
            serde_json::json!({"upsert": [
                {"item": session("p", None, "exited", old, "idle"), "after": null},
                {"item": session("r", None, "exited", old, "idle"), "after": "c"},
            ]}),
        );
        assert_eq!(ids(&rt.state), ["c", "k", "p", "r"]);
        assert_eq!(
            roots(&rt.state),
            ["p", "r"],
            "live subagents stay under their stopped parents"
        );
        assert!(
            rt.state
                .sessions
                .iter()
                .filter(|x| x.id == "p" || x.id == "r")
                .all(|x| x.status == "exited"),
            "the patch applied"
        );
        assert!(
            find_live(&rt, "sess-fam-p").is_none(),
            "c is at work, so nothing folds"
        );
        let row_x = |key: &str| find_live(&rt, key).unwrap_or_else(|| panic!("{key}")).target[0];
        assert!(
            row_x("sess-c") > row_x("sess-p"),
            "c is indented under its stopped parent"
        );
        // A later patch closes p and removes r: only then do their subagents become roots.
        patch(
            &mut rt,
            6,
            serde_json::json!({
                "remove": ["r"],
                "upsert": [{"item": session("p", None, "closed", old, "idle"), "after": null}],
            }),
        );
        assert_eq!(ids(&rt.state), ["c", "k"]);
        assert_eq!(roots(&rt.state), ["c", "k"]);
        assert!(find_live(&rt, "sess-fam-p").is_none());
        let row_x = |key: &str| find_live(&rt, key).unwrap_or_else(|| panic!("{key}")).target[0];
        assert!(
            (row_x("sess-c") - row_x("sess-k")).abs() < 0.5,
            "c is now a root row like k"
        );
    }

    #[test]
    fn mobile_f5_sections_stay_within_phone_viewport() {
        // Lists, threads, the Library and bot chats keep the tab bar.
        let shown = [
            (MobileSection::Threads, MobileScreen::Detail, Tab::Conversation),
            (MobileSection::Threads, MobileScreen::Detail, Tab::NewConversation),
            (MobileSection::Threads, MobileScreen::Home, Tab::Conversation),
            (MobileSection::Projects, MobileScreen::Home, Tab::Conversation),
            (MobileSection::Bots, MobileScreen::Detail, Tab::Bots),
            (MobileSection::Terminals, MobileScreen::Home, Tab::Terminal),
            (MobileSection::Context, MobileScreen::Home, Tab::Conversation),
        ];
        for (section, screen, tab) in shown {
            let mut state = AppState::demo();
            state.shell.mobile_section = section;
            state.mobile_screen = screen;
            state.tab = tab;
            let mut rt = Runtime::new(state, super::view, (390.0, 844.0), Env::new(true, 1.0));
            settle(&mut rt);

            let nav = find_live(&rt, "mobile-nav")
                .unwrap_or_else(|| panic!("mobile-nav missing in {section:?}/{screen:?}"));
            assert_in_viewport(&nav, 390.0, 844.0, 140.0, &format!("mobile-nav {section:?}"));
        }
        // Terminals, diffs and standalone pages take the whole screen.
        let hidden = [
            (MobileSection::Diff, Tab::Diff),
            (MobileSection::Terminals, Tab::Terminal),
            (MobileSection::Threads, Tab::Settings),
            (MobileSection::Threads, Tab::Usage),
            (MobileSection::Threads, Tab::Feed),
            (MobileSection::Threads, Tab::Routines),
        ];
        for (section, tab) in hidden {
            let mut state = AppState::demo();
            state.shell.mobile_section = section;
            state.mobile_screen = MobileScreen::Detail;
            state.tab = tab;
            let mut rt = Runtime::new(state, super::view, (390.0, 844.0), Env::new(true, 1.0));
            settle(&mut rt);
            assert!(
                find_live(&rt, "mobile-nav").is_none(),
                "mobile-nav must hide over an open {tab:?}"
            );
        }
    }

    #[test]
    fn selector_with_over_six_options_uses_searchable_combobox() {
        let mut state = AppState::demo();
        state.conversation = ConversationUiState::demo_shell();
        let selector = ControlSelector {
            id: "agent".into(),
            label: "Agent".into(),
            value: "agent-0".into(),
            options: (0..10)
                .map(|i| ControlOption {
                    value: format!("agent-{i}"),
                    label: format!("Agent {i}"),
                    description: None,
                })
                .collect(),
        };
        if let Some(snap) = state.conversation.snapshot.as_mut() {
            snap.controls.selectors.push(selector);
        }
        state.conversation.combo_mut("agent").step(ComboboxEvent::Toggle {
            current: Some("agent-0"),
        });

        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        let content = find_live(&rt, "conv-sel-agent-content")
            .expect("> 6 options must automatically upgrade to searchable Combobox");
        assert_in_viewport(&content, 1280.0, 800.0, 360.0, "agent combobox");
    }

    #[test]
    fn hero_dropdowns_use_sheets_on_phones_and_popovers_on_desktop() {
        use patterm_protocol::harnesses::HarnessId;
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.open_new_conversation();
            state.choose_launch_harness(HarnessId::Codex);
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);

            click(&mut rt, "hero-model-trigger");
            if vw < 640.0 {
                let sheet = find_live(&rt, "hero-model-sheet")
                    .unwrap_or_else(|| panic!("hero model sheet at {vw}"));
                assert_in_viewport(&sheet, vw, vh, vh * 0.9, "hero model sheet");
                assert!(find_live(&rt, "hero-model-content").is_none());
                assert!(find_live(&rt, "hero-model-search").is_some());

                // Backdrop dismisses; reopening lifts the content above the keyboard inset.
                click(&mut rt, "hero-model-backdrop");
                assert!(!rt.state.nav.launcher.model_combo.is_open());
                assert!(find_live(&rt, "hero-model-sheet").is_none());
                click(&mut rt, "hero-model-trigger");
                rt.set_keyboard_inset(300.0);
                settle(&mut rt);
                let sheet = find_live(&rt, "hero-model-sheet").expect("sheet with keyboard inset");
                assert_in_viewport(&sheet, vw, vh, vh, "hero model sheet with keyboard");
                let search = find_live(&rt, "hero-model-search").expect("sheet search");
                assert!(
                    search.target[1] + search.target[3] <= vh - 300.0 + 0.5,
                    "search stays above the keyboard: {:?}",
                    search.target
                );
                rt.set_keyboard_inset(0.0);
                settle(&mut rt);
            } else {
                let pop = find_live(&rt, "hero-model-content").expect("desktop hero model popover");
                assert_in_viewport(&pop, vw, vh, 360.0, "hero model popover");
                assert!(find_live(&rt, "hero-model-sheet").is_none());
            }
            click(&mut rt, "hero-model-option-gpt-5.4-mini");
            assert_eq!(rt.state.launch_selection().model.as_deref(), Some("gpt-5.4-mini"));
            assert!(find_live(&rt, "hero-model-sheet").is_none());
            assert!(find_live(&rt, "hero-model-content").is_none());

            click(&mut rt, "hero-thinking-trigger");
            if vw < 640.0 {
                assert!(find_live(&rt, "hero-thinking-sheet").is_some());
                assert_in_viewport(
                    &find_live(&rt, "hero-thinking-sheet").unwrap(),
                    vw,
                    vh,
                    vh * 0.9,
                    "hero thinking sheet",
                );
            } else {
                assert!(find_live(&rt, "hero-thinking-content").is_some());
            }
            send_key(&mut rt, Key::Escape);
            assert!(find_live(&rt, "hero-thinking-sheet").is_none());
            assert!(find_live(&rt, "hero-thinking-content").is_none());
        }
    }

    #[test]
    fn launch_target_pickers_offer_linked_hosts_in_hero_and_new_agent() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state
                .projects
                .iter_mut()
                .find(|project| project.id == "proj_patterm")
                .unwrap()
                .remotes
                .push(crate::state::RemoteProjectEntry {
                    host: "mac-studio".into(),
                    host_id: Some("host_mac".into()),
                    project_id: "mac-studio:proj_remote".into(),
                });
            state.open_new_conversation();
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            click(&mut rt, "hero-project-trigger");
            if vw < 640.0 {
                assert!(find_live(&rt, "hero-project-sheet").is_some());
            } else {
                assert!(find_live(&rt, "hero-project-content").is_some());
            }
            click(&mut rt, "hero-project-option-mac-studio:proj_remote");
            assert_eq!(
                rt.state.current_launch_target().unwrap().host.as_deref(),
                Some("mac-studio")
            );
            assert!(find_live(&rt, "hero-project-sheet").is_none());
            assert!(find_live(&rt, "hero-project-content").is_none());

            rt.update(|s, _| s.open_new_agent());
            settle(&mut rt);
            assert_eq!(
                rt.state.current_launch_target().unwrap().host,
                None,
                "the New agent dialog starts on this computer"
            );
            click(&mut rt, "launch-target-picker-trigger");
            if vw < 640.0 {
                assert!(
                    find_live(&rt, "launch-target-picker-sheet").is_some(),
                    "open={} keys={:?}",
                    rt.state.shell.launch_target_combo.is_open(),
                    rt.elements()
                        .iter()
                        .filter_map(|e| e.key.clone())
                        .filter(|k| k.contains("launch"))
                        .collect::<Vec<_>>()
                );
            } else {
                assert!(
                    find_live(&rt, "launch-target-picker-content").is_some(),
                    "open={} keys={:?}",
                    rt.state.shell.launch_target_combo.is_open(),
                    rt.elements()
                        .iter()
                        .filter_map(|e| e.key.clone())
                        .filter(|k| k.contains("launch"))
                        .collect::<Vec<_>>()
                );
            }
            click(&mut rt, "launch-target-picker-option-mac-studio:proj_remote");
            let target = rt.state.current_launch_target().unwrap();
            assert_eq!(target.target_project_id, "mac-studio:proj_remote");
            assert_eq!(target.host.as_deref(), Some("mac-studio"));
        }
    }

    #[test]
    fn new_agent_worktree_picker_uses_sheet_on_phone_and_popover_on_desktop() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.open_new_agent();
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            click(&mut rt, "launch-worktree-picker-trigger");
            if vw < 640.0 {
                let sheet = find_live(&rt, "launch-worktree-picker-sheet")
                    .expect("worktree sheet on phone");
                assert_in_viewport(&sheet, vw, vh, vh * 0.9, "worktree sheet");
                assert!(find_live(&rt, "launch-worktree-picker-content").is_none());
                send_key(&mut rt, Key::Escape);
                assert!(
                    rt.state.shell.new_agent_open,
                    "Escape closes the picker sheet, not the dialog behind it"
                );
            } else {
                let pop = find_live(&rt, "launch-worktree-picker-content")
                    .expect("desktop worktree popover");
                assert_in_viewport(&pop, vw, vh, 360.0, "worktree popover");
                assert!(find_live(&rt, "launch-worktree-picker-sheet").is_none());
                send_key(&mut rt, Key::Escape);
            }
            assert!(find_live(&rt, "launch-worktree-picker-sheet").is_none());
            assert!(find_live(&rt, "launch-worktree-picker-content").is_none());
        }
    }

    #[test]
    fn form_select_uses_choice_sheet_on_phone_and_inline_menu_on_desktop() {
        use patterm_protocol::conversation::{
            DeliveryStatus, FormField, FormFieldType, FormOption,
        };
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.tab = Tab::Conversation;
            state.mobile_screen = MobileScreen::Detail;
            state.conversation = ConversationUiState::demo_form();
            state.conversation_status = DeliveryStatus::Question;
            if let Some(snapshot) = state.conversation.snapshot.as_mut() {
                snapshot.permissions.clear();
                snapshot.questions.clear();
                snapshot.forms.truncate(1);
                snapshot.forms[0].fields = vec![FormField {
                    key: "mode".into(),
                    kind: FormFieldType::String,
                    title: Some("Mode".into()),
                    description: None,
                    required: true,
                    options: vec![
                        FormOption {
                            value: "fast".into(),
                            label: "Fast".into(),
                            description: None,
                        },
                        FormOption {
                            value: "careful".into(),
                            label: "Careful".into(),
                            description: None,
                        },
                    ],
                    custom: false,
                    placeholder: None,
                    format: None,
                    minimum: None,
                    maximum: None,
                    min_items: None,
                    max_items: None,
                    default_value: None,
                    when: Vec::new(),
                    url: None,
                }];
            }
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            click(&mut rt, "fselect-trigger-form_demo_1:mode");
            if vw < 640.0 {
                let sheet =
                    find_live(&rt, "fselect-form_demo_1:mode-sheet").expect("form select sheet");
                assert_in_viewport(&sheet, vw, vh, vh * 0.9, "form select sheet");
                assert!(find_live(&rt, "fselect-list-form_demo_1:mode").is_none());
                click(&mut rt, "fselect-form_demo_1:mode-option-fast");
            } else {
                assert!(find_live(&rt, "fselect-list-form_demo_1:mode").is_some());
                assert!(find_live(&rt, "fselect-form_demo_1:mode-sheet").is_none());
                click(&mut rt, "fselect-opt-form_demo_1:mode-fast");
            }
            assert_eq!(
                rt.state
                    .conversation
                    .answers
                    .get("form_demo_1:mode")
                    .and_then(|v| v.first())
                    .map(String::as_str),
                Some("fast")
            );
            assert!(find_live(&rt, "fselect-form_demo_1:mode-sheet").is_none());
            assert!(find_live(&rt, "fselect-list-form_demo_1:mode").is_none());
        }
    }

    #[test]
    fn browser_tab_select_uses_sheet_on_phone_and_popover_on_desktop() {
        use patterm_protocol::browser::{BrowserState, BrowserTab, ChromeInstallState};
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.tab = Tab::Conversation;
            state.mobile_screen = MobileScreen::Detail;
            state.shell.mobile_section = MobileSection::Threads;
            let process = state.active_agent_process_id().expect("demo agent").to_owned();
            state.browser.watched = Some(process);
            state.browser.state = Some(BrowserState {
                running: true,
                headed: false,
                version: Some("140".into()),
                install: ChromeInstallState::Installed {
                    version: "140".into(),
                },
                tabs: vec![
                    BrowserTab {
                        target_id: "t1".into(),
                        url: "https://example.test/".into(),
                        title: "Example".into(),
                    },
                    BrowserTab {
                        target_id: "t2".into(),
                        url: "about:blank".into(),
                        title: String::new(),
                    },
                ],
                active_target_id: Some("t1".into()),
                help: None,
            });
            state.open_browser_peek(None);
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            click(&mut rt, "browser-tabs-trigger");
            if vw < 640.0 {
                let sheet =
                    find_live(&rt, "browser-tabs-sheet").expect("browser tabs sheet on phone");
                assert_in_viewport(&sheet, vw, vh, vh * 0.9, "browser tabs sheet");
                assert!(find_live(&rt, "browser-tabs-content").is_none());
                click(&mut rt, "browser-tabs-option-t2");
            } else {
                let pop =
                    find_live(&rt, "browser-tabs-content").expect("desktop browser tabs popover");
                assert_in_viewport(&pop, vw, vh, 320.0, "browser tabs popover");
                assert!(find_live(&rt, "browser-tabs-sheet").is_none());
                click(&mut rt, "browser-tabs-option-t2");
            }
            assert!(!rt.state.browser.tabs_select.is_open());
            assert!(find_live(&rt, "browser-tabs-sheet").is_none());
            assert!(find_live(&rt, "browser-tabs-content").is_none());
        }
    }

    #[test]
    fn live_constructor_starts_completely_empty_and_renders_cleanly() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let state = AppState::live();
            assert!(state.composer.text.is_empty());
            assert!(state.composer.marks().is_empty());
            assert!(state.projects.is_empty());
            assert!(state.sessions.is_empty());
            assert!(state.messages.is_empty());
            assert!(state.shell.notifications.is_empty());
            assert!(state.bots.bots.is_empty());
            assert!(state.context.todos.is_empty());

            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);

            if vw < 640.0 {
                let nav = find_live(&rt, "mobile-nav").expect("mobile-nav in live empty state");
                assert_in_viewport(&nav, vw, vh, 140.0, "live empty mobile-nav");
            } else {
                let sb =
                    find_live(&rt, "sidebar-panel").expect("sidebar-panel in live empty state");
                assert_in_viewport(&sb, vw, vh, vh + 1.0, "live empty sidebar");
            }
        }
    }

    #[test]
    fn modal_dialogs_fit_viewport_and_dismiss_on_escape() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            // 1. New Agent dialog
            let mut state = AppState::demo();
            state.open_new_agent();
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            let form = find_live(&rt, "launch-form").expect("new-agent dialog body mounted");
            assert_in_viewport(&form, vw, vh, vh, &format!("new-agent dialog ({vw}x{vh})"));
            send_key(&mut rt, Key::Escape);
            assert!(
                !rt.state.shell.new_agent_open,
                "Escape must close New Agent dialog ({vw}x{vh})"
            );

            // 2. New Project dialog
            let mut state = AppState::demo();
            state.open_new_project();
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            let form = find_live(&rt, "project-form").expect("new-project dialog body mounted");
            assert_in_viewport(&form, vw, vh, vh, &format!("new-project dialog ({vw}x{vh})"));
            send_key(&mut rt, Key::Escape);
            assert!(
                !rt.state.shell.new_project_open,
                "Escape must close New Project dialog ({vw}x{vh})"
            );

            // 3. Confirm Close dialog
            let mut state = AppState::demo();
            state.ask_close_session("sess_rune_spike");
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            assert!(rt.state.shell.confirm.is_some());
            send_key(&mut rt, Key::Escape);
            assert!(
                rt.state.shell.confirm.is_none(),
                "Escape must dismiss Confirm Close dialog ({vw}x{vh})"
            );
        }
    }

    #[test]
    fn link_dialog_fits_the_viewport_saves_from_the_keyboard_and_dismisses() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.tab = Tab::Conversation;
            state.mobile_screen = MobileScreen::Detail;
            let mobile = vw < 640.0;
            if mobile {
                state.context.mobile_sheet_open = true;
            } else {
                state.context.sidebar_open = true;
            }
            let id = state.context.session_references[0].id.clone();
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            let open = |rt: &mut Runtime<AppState>| {
                rt.update(|s, _| s.open_link_edit(&id));
                settle(rt);
            };
            if !mobile {
                rt.click(&format!("ctx-link-edit-{id}"));
                settle(&mut rt);
                assert!(rt.state.context.link_edit.is_some(), "the row's Edit opens it");
            }
            open(&mut rt);
            for key in ["link-edit-url", "link-edit-identifier", "link-edit-title"] {
                let field = find_live(&rt, key).unwrap_or_else(|| panic!("{key} ({vw}x{vh})"));
                assert_in_viewport(&field, vw, vh, 60.0, &format!("{key} ({vw}x{vh})"));
            }
            for name in ["Cancel", "Save"] {
                let button = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.role == "button" && e.label.as_deref() == Some(name))
                    .unwrap_or_else(|| panic!("{name} ({vw}x{vh})"));
                assert_in_viewport(&button, vw, vh, 60.0, &format!("{name} ({vw}x{vh})"));
            }

            rt.click("link-edit-title");
            rt.state.context.link_edit.as_mut().unwrap().title.replace_text("");
            send_key(&mut rt, Key::Text("Renamed".into()));
            send_key(&mut rt, Key::Enter);
            assert!(rt.state.context.link_edit.is_none(), "Enter saves ({vw}x{vh})");
            let title = |rt: &Runtime<AppState>| {
                rt.state.context.session_references[0].title.clone().unwrap_or_default()
            };
            assert_eq!(title(&rt), "Renamed");

            open(&mut rt);
            rt.state.context.link_edit.as_mut().unwrap().title.replace_text("Unsaved");
            send_key(&mut rt, Key::Escape);
            assert!(rt.state.context.link_edit.is_none(), "Escape closes ({vw}x{vh})");
            open(&mut rt);
            rt.pointer_down(3.0, 3.0);
            rt.pointer_up(3.0, 3.0);
            settle(&mut rt);
            assert!(
                rt.state.context.link_edit.is_none(),
                "a press outside closes ({vw}x{vh})"
            );
            assert_eq!(title(&rt), "Renamed", "dismissing saves nothing");
        }
    }

    #[test]
    fn question_and_form_cards_stay_bounded_above_composer() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            for mode in ["prompts", "form"] {
                let mut state = AppState::demo();
                state.tab = Tab::Conversation;
                state.mobile_screen = MobileScreen::Detail;
                state.conversation = if mode == "prompts" {
                    ConversationUiState::demo_prompts()
                } else {
                    ConversationUiState::demo_form()
                };
                let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
                settle(&mut rt);

                let cards = find_live(&rt, "conv-cards").expect("conv-cards container mounted");
                assert_in_viewport(
                    &cards,
                    vw,
                    vh,
                    vh - 120.0,
                    &format!("conv-cards {mode} ({vw}x{vh})"),
                );
                if vw < 640.0 {
                    assert!(
                        find_live(&rt, "conv-composer-card").is_none(),
                        "docked {mode} card replaces composer on phone"
                    );
                } else {
                    let composer = find_live(&rt, "conv-composer-card")
                        .expect("composer must stay visible below cards");
                    assert_in_viewport(
                        &composer,
                        vw,
                        vh,
                        320.0,
                        &format!("composer below {mode} ({vw}x{vh})"),
                    );
                }
            }
        }
    }

    #[test]
    fn stress_100_messages_and_long_strings_stay_within_viewport() {
        use crate::state::ChatRow;
        use patterm_protocol::conversation::{MessageKind, Role};

        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.tab = Tab::Conversation;
            state.mobile_screen = MobileScreen::Detail;
            state.messages = (0..100)
                .map(|i| {
                    let kind = match i % 5 {
                        1 | 2 => MessageKind::Tool,
                        3 => MessageKind::Reasoning,
                        _ => MessageKind::Text,
                    };
                    let role = if i % 5 == 0 {
                        Role::User
                    } else {
                        Role::Assistant
                    };
                    ChatRow {
                        id: format!("stress_{i}"),
                        role,
                        kind,
                        title: (kind == MessageKind::Tool).then(|| format!("Run step {i}")),
                        text: format!(
                            "Message {i} with unbroken token: {}",
                            "https://example.invalid/".to_owned() + &"segment_".repeat(24)
                        ),
                        tool_name: (kind == MessageKind::Tool).then(|| "bash".into()),
                        tool_target: (kind == MessageKind::Tool)
                            .then(|| "/very/long/workspace/path/without/spaces/file.rs".into()),
                        tool_command: (kind == MessageKind::Tool)
                            .then(|| "cargo check --manifest-path ui/Cargo.toml".into()),
                        ..ChatRow::default()
                    }
                })
                .collect();

            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);

            let composer = find_live(&rt, "conv-composer-card").expect("composer mounted");
            assert_in_viewport(&composer, vw, vh, 320.0, &format!("stress composer ({vw}x{vh})"));
            let scroll = find_live(&rt, "conv-transcript-scroll").expect("transcript mounted");
            assert_in_viewport(&scroll, vw, vh, vh, &format!("stress transcript ({vw}x{vh})"));
        }
    }

    #[test]
    fn shared_transcript_tool_group_expands_in_agents_and_bots() {
        use crate::state::ChatRow;
        use patterm_protocol::conversation::{MessageKind, Role};

        // 1. Agent conversation tool group
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.messages = vec![
            ChatRow {
                id: "t1".into(),
                role: Role::Assistant,
                kind: MessageKind::Tool,
                title: Some("Read".into()),
                text: "contents".into(),
                tool_name: Some("read_file".into()),
                tool_target: Some("src/lib.rs".into()),
                ..ChatRow::default()
            },
            ChatRow {
                id: "t2".into(),
                role: Role::Assistant,
                kind: MessageKind::Tool,
                title: Some("Check".into()),
                text: "ok".into(),
                tool_name: Some("bash".into()),
                tool_command: Some("cargo test".into()),
                ..ChatRow::default()
            },
        ];
        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(find_live(&rt, "grp-t1").is_some());
        assert!(find_live(&rt, "steps-grp-t1").is_none());

        rt.update(|s, _| s.toggle_row_expanded("grp-t1"));
        settle(&mut rt);
        assert!(find_live(&rt, "steps-grp-t1").is_some());

        // 2. Bots grouped chat uses the exact same shared transcript primitive with "bot-" prefix
        let mut bot_state = AppState::demo();
        bot_state.tab = Tab::Bots;
        bot_state.bots.selected_bot_id = Some("assistant".into());
        let mut brt = Runtime::new(bot_state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut brt);
        let group_key = brt
            .elements()
            .into_iter()
            .find_map(|e| e.key.filter(|k| k.starts_with("bot-grp-")));
        if let Some(gk) = group_key {
            let steps_key = format!("bot-steps-{gk}");
            assert!(find_live(&brt, &steps_key).is_none());
            brt.update(move |s, _| {
                s.bots.expanded_rows.insert(gk);
            });
            settle(&mut brt);
            assert!(find_live(&brt, &steps_key).is_some());
        }
    }

    // ── Wave 2 Slice A ─────────────────────────────────────────────────────

    fn demo_rt(vw: f32, vh: f32) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
        rt.on_key = Some(crate::app_on_key);
        settle(&mut rt);
        rt
    }

    fn chord(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        settle(rt);
    }

    #[test]
    fn adversarial_agent_control_is_confirmed_by_the_server() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, tx| {
            s.conn = crate::state::ConnState::Live;
            let id = s.active_agent_process_id().unwrap().to_owned();
            s.on_net_event(
                NetEvent::ServerPush {
                    kind: "terminal-control".into(),
                    payload: serde_json::json!({"processId":id,"controlling":false}),
                },
                tx,
            );
            assert!(!s.conversation_controlling());
            s.take_control();
            assert!(!s.conversation_controlling());
            s.on_net_event(
                NetEvent::ServerPush {
                    kind: "terminal-control".into(),
                    payload: serde_json::json!({"processId":id,"controlling":true}),
                },
                tx,
            );
            assert!(s.conversation_controlling());
        });

        // Two clients on one agent. The browser takes control and sends an
        // image; this desktop's view is stale and still offers Send.
        let push = |rt: &mut Runtime<AppState>, controlling: bool| {
            rt.update(move |s, tx| {
                let id = s.active_agent_process_id().unwrap().to_owned();
                s.on_net_event(
                    NetEvent::ServerPush {
                        kind: "terminal-control".into(),
                        payload: serde_json::json!({"processId":id,"controlling":controlling}),
                    },
                    tx,
                );
            });
            settle(rt);
        };
        let live = |rt: &mut Runtime<AppState>| {
            rt.update(|s, _| {
                s.attach_net(crate::net::NetClient::connect(
                    "http://127.0.0.1:9".into(),
                    std::sync::Arc::new(|_| {}),
                ));
                s.conn = crate::state::ConnState::Live;
            });
        };
        let mut browser = demo_rt(1280.0, 800.0);
        live(&mut browser);
        push(&mut browser, true);
        live(&mut rt);
        push(&mut rt, true);
        rt.update(|s, _| {
            let route = s.active_agent_process_id().map(str::to_owned);
            s.composer = TextEdit::new("what about this screenshot?");
            s.conversation.attachments = vec![crate::state::conversation::ComposerAttachment {
                id: "att_1".into(),
                name: "shot.png".into(),
                mime: "image/png".into(),
                size: Some(1),
                status: crate::state::conversation::AttachmentStatus::Ready,
                path: Some("/uploads/shot.png".into()),
                route,
                upload_token: 0,
                file: None,
                thumbnail: None,
            }];
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "conv-take-control").is_none(),
            "the stale view offers Send"
        );
        rt.click("conv-send-btn");
        settle(&mut rt);
        let sent = rt.state.messages.last().unwrap().id.clone();
        assert_eq!(rt.state.conversation.send_failure(&sent), None, "in flight");

        // The server corrects this client before refusing the prompt.
        push(&mut rt, false);
        let refused = sent.clone();
        rt.update(move |s, tx| {
            s.on_net_event(
                NetEvent::RpcReply {
                    id: format!("agent_send:{refused}"),
                    ok: false,
                    result: None,
                    error: Some("Take control of this agent first".into()),
                },
                tx,
            );
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "conv-take-control").is_some(),
            "the denied client can take over"
        );
        assert!(find_live(&rt, "conv-send-btn").is_none());
        let failed = format!("send-failed-{sent}");
        let shown = rt
            .elements()
            .into_iter()
            .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with(&failed)));
        assert!(shown, "the refused prompt stays visible with Retry");
        let kept = |s: &AppState| {
            let row = s.messages.iter().find(|row| row.id == sent).map(|row| row.text.clone());
            (row, s.conversation.sent_attachments.get(&sent).cloned())
        };
        let (text, files) = kept(&rt.state);
        assert_eq!(text.as_deref(), Some("what about this screenshot?"));
        assert_eq!(files.unwrap()[0]["path"], "/uploads/shot.png");

        // Taking control is explicit and waits for the server. Neither the
        // claim nor the grant replays the refused prompt.
        rt.click("conv-take-control");
        settle(&mut rt);
        assert!(!rt.state.conversation_controlling());
        push(&mut rt, true);
        push(&mut browser, false);
        assert!(rt.state.conversation_controlling());
        assert!(find_live(&rt, "conv-send-btn").is_some());
        assert_eq!(
            rt.state.conversation.send_failure(&sent),
            Some("Take control of this agent first"),
            "not resent automatically"
        );
        assert!(
            find_live(&browser, "conv-take-control").is_some(),
            "the old owner observes"
        );
        assert!(!browser.state.conversation_controlling());

        // Retry resends the same prompt with its image, once asked.
        rt.update(|s, _| s.retry_send(&sent.clone()));
        assert_eq!(rt.state.conversation.send_failure(&sent), None);
        let (_, files) = kept(&rt.state);
        assert_eq!(files.unwrap()[0]["name"], "shot.png");
    }

    #[test]
    fn adversarial_terminal_claim_cannot_grant_control_of_another_pty() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, tx| {
            s.on_net_event(NetEvent::Connected, tx);
            s.terminal_controlling = true;
            s.select_pty("pty_other");
            assert!(!s.terminal_controlling);
            s.on_net_event(
                NetEvent::RpcReply {
                    id: "__term_claim:pty_old".into(),
                    ok: true,
                    result: Some(serde_json::json!({"ok":true})),
                    error: None,
                },
                tx,
            );
            assert!(!s.terminal_controlling);

            // The workbench can lose its final PTY without a user switching tabs.
            s.subscribed_pty_process = Some("pty_other".into());
            s.terminal_controlling = true;
            s.on_net_event(
                NetEvent::RpcReply {
                    id: "workbench:0".into(),
                    ok: true,
                    result: Some(
                        serde_json::to_value(WorkbenchRead::Snapshot {
                            epoch: "e2".into(),
                            version: 2,
                            snapshot: WorkbenchSnapshot {
                                projects: Vec::new(),
                                harnesses: Vec::new(),
                                sidebar_state: Default::default(),
                                terminal_available: false,
                            },
                        })
                        .unwrap(),
                    ),
                    error: None,
                },
                tx,
            );
            assert!(s.selected_pty_id.is_none());
            assert!(s.subscribed_pty_process.is_none());
            assert!(s.terminal.screen.with(|grid| grid.process_id.is_empty()));
            assert!(!s.terminal_controlling);
        });
    }

    #[test]
    fn palette_opens_with_ctrl_k_filters_navigates_and_escapes() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = demo_rt(vw, vh);
            assert!(find_live(&rt, "palette-dialog").is_none());

            chord(
                &mut rt,
                Key::Command('k'),
                Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            );
            assert!(rt.state.nav.palette.open, "Ctrl+K opens the palette ({vw})");
            let dialog = find_live(&rt, "palette-dialog").expect("palette mounts");
            assert_in_viewport(&dialog, vw, vh, vh, "palette dialog");

            // Up from the first row wraps to the last; Down wraps back.
            let len = rt.state.palette_visible().len();
            assert!(len > 3);
            send_key(&mut rt, Key::Down);
            assert_eq!(rt.state.nav.palette.highlighted, 1);
            send_key(&mut rt, Key::Up);
            send_key(&mut rt, Key::Up);
            assert_eq!(rt.state.nav.palette.highlighted, len - 1);
            send_key(&mut rt, Key::Down);
            assert_eq!(rt.state.nav.palette.highlighted, 0);

            // Typing filters to ranked matches and resets the highlight.
            for ch in "new proj".chars() {
                send_key(&mut rt, Key::Text(ch.to_string()));
            }
            assert_eq!(rt.state.nav.palette.query.text, "new proj");
            let visible = rt.state.palette_visible();
            assert!(!visible.is_empty() && visible.len() < len);
            assert_eq!(visible[0].label, "New project");
            assert_eq!(rt.state.nav.palette.highlighted, 0);

            // Enter runs the highlighted row and closes the palette.
            send_key(&mut rt, Key::Enter);
            assert!(!rt.state.nav.palette.open);
            assert!(rt.state.shell.new_project_open, "Enter ran New project");

            // While a modal is open, Cmd+K / Ctrl+K must not open the palette behind it.
            chord(
                &mut rt,
                Key::Command('k'),
                Mods {
                    cmd: true,
                    ..Mods::default()
                },
            );
            assert!(!rt.state.nav.palette.open, "Cmd+K ignored over open modal ({vw})");

            rt.update(|s, _| s.close_new_project());
            settle(&mut rt);

            // Escape closes it; Cmd+K / Ctrl+K toggles it too.
            chord(
                &mut rt,
                Key::Command('k'),
                Mods {
                    cmd: true,
                    ..Mods::default()
                },
            );
            assert!(rt.state.nav.palette.open);
            assert!(
                rt.state.nav.palette.query.text.is_empty(),
                "reopening clears the query"
            );
            send_key(&mut rt, Key::Escape);
            assert!(!rt.state.nav.palette.open);
            assert!(find_live(&rt, "palette-dialog").is_none());
            chord(
                &mut rt,
                Key::Command('k'),
                Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            );
            chord(
                &mut rt,
                Key::Command('k'),
                Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            );
            assert!(!rt.state.nav.palette.open);
        }
    }

    fn assert_within_width(el: &rune::ElementInfo, vw: f32, label: &str) {
        let [x, _, w, _] = el.target;
        assert!(
            x >= -0.5 && x + w <= vw + 0.5,
            "{label}: rect {:?} is clipped horizontally at {vw}px",
            el.target
        );
    }

    #[test]
    fn routines_usage_pages_render_within_both_viewports() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            // Routines list
            let mut state = AppState::demo();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Routines);
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            let page = find_live(&rt, "routines-page").expect("routines page mounted");
            assert_in_viewport(&page, vw, vh, vh, &format!("routines page ({vw}x{vh})"));
            for id in [
                "routine_roundup",
                "routine_deps",
                "routine_audit",
                "routine_followup",
            ] {
                let row = find_live(&rt, &format!("routine-row-{id}"))
                    .unwrap_or_else(|| panic!("routine row {id} missing at {vw}"));
                assert_within_width(&row, vw, &format!("routine row {id}"));
            }
            let header = find_live(&rt, "routines-new").expect("New routine button");
            assert_within_width(&header, vw, "New routine button");

            // An open automation
            rt.update(|s, _| s.open_routine("routine_audit"));
            settle(&mut rt);
            assert!(
                find_live(&rt, "routine-run").is_none(),
                "paired-host routines never offer Run now"
            );
            rt.update(|s, _| s.open_routine("routine_roundup"));
            settle(&mut rt);
            assert!(
                find_live(&rt, "routine-run").is_some(),
                "local routines offer Run now"
            );
            let newest = rt.state.routines.runs_of("routine_roundup")[0].id.clone();
            let row = find_live(&rt, &format!("run-row-{newest}")).expect("run row mounted");
            assert_within_width(&row, vw, "run row");
            let report = find_live(&rt, &format!("run-report-{newest}"))
                .expect("the newest run shows its report");
            assert_within_width(&report, vw, "run report");

            // Usage
            let mut state = AppState::demo();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Usage);
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in [
                "usage-page",
                "usage-header",
                "usage-summary",
                "quota-card-claude",
                "usage-chart",
            ] {
                let el = find_live(&rt, key).unwrap_or_else(|| panic!("{key} missing at {vw}"));
                assert_within_width(&el, vw, key);
            }
            let bars = rt
                .elements()
                .into_iter()
                .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("usage-bar-")))
                .filter(|e| !e.exiting)
                .collect::<Vec<_>>();
            assert_eq!(bars.len(), 30, "one bar per day of the 30d period");
            for bar in &bars {
                assert_within_width(bar, vw, "usage bar");
            }

            // Switching period re-scales the chart to every day of the range.
            rt.update(|s, _| s.set_usage_period(crate::state::usage::UsagePeriod::All));
            settle(&mut rt);
            let count = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("usage-bar-"))
                })
                .count();
            assert_eq!(count, 90);

            // Sandboxes dashboard
            let mut state = AppState::demo();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Sandboxes);
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in [
                "sandboxes-dash-page",
                "sandboxes-dash-overview",
                "sandboxes-dash-capacity",
                "sandboxes-dash-attention",
                "sandboxes-dash-activity",
                "sandboxes-dash-chart",
                "sandboxes-dash-chart-title",
                "sandboxes-dash-workspaces",
                "sandboxes-dash-search",
                "dash-sandbox-row-sandbox_demo_1",
            ] {
                let el = find_live(&rt, key).unwrap_or_else(|| panic!("{key} missing at {vw}"));
                assert_within_width(&el, vw, key);
            }
            let title_text = find_live(&rt, "sandboxes-dash-chart-title")
                .and_then(|e| e.text)
                .unwrap_or_default();
            assert!(
                title_text.contains("UTC"),
                "chart title indicates UTC day boundaries: {title_text}"
            );
            assert!(
                find_live(&rt, "sandboxes-dash-chart-clipped").is_none(),
                "30d range is not clipped"
            );

            // Range 'All' with a launch older than 90 days explicitly labels last-90-days UTC clipping.
            rt.update(|s, _| {
                if let Some(list) = s.sandboxes.dashboard.sandboxes.as_mut() {
                    let mut old = list[0].clone();
                    old.id = "sandbox_old_120d".into();
                    old.created_at = "2026-06-01T10:00:00Z".into();
                    old.ready_at = Some("2026-06-01T10:00:30Z".into());
                    list.push(old);
                }
                s.set_sandboxes_dashboard_range(
                    crate::state::sandboxes_dashboard::SandboxDashboardRange::All,
                );
            });
            settle(&mut rt);
            let clipped_title = find_live(&rt, "sandboxes-dash-chart-title")
                .and_then(|e| e.text)
                .unwrap_or_default();
            assert!(
                clipped_title.contains("last 90 days") && clipped_title.contains("UTC"),
                "clipped All chart title labels last 90 days UTC: {clipped_title}"
            );
            let clipped_note = find_live(&rt, "sandboxes-dash-chart-clipped")
                .expect("clipped All range shows last-90-days note");
            assert_within_width(&clipped_note, vw, "sandboxes-dash-chart-clipped");
        }

        // Reply-order independence: settings GET failure is preserved when list GET succeeds
        // in either order, capacity shows unavailable (never invented 5), and workspaces stay accessible.
        for settings_first in [true, false] {
            let mut state = AppState::live();
            state.conn = crate::state::ConnState::Live;
            state.tab = Tab::Sandboxes;
            state.mobile_screen = MobileScreen::Detail;
            state.sandboxes.dashboard.loading_settings = true;
            state.sandboxes.dashboard.loading_list = true;
            let settings_id = state.sandboxes.dashboard.host.fence("sandbox_dash:settings");
            let list_id = state.sandboxes.dashboard.host.fence("sandbox_dash:list");
            let list_payload = serde_json::json!({
                "sandboxes": crate::state::sandboxes_dashboard::demo_dashboard_sandboxes()
            });
            if settings_first {
                state.on_sandbox_dashboard_reply(
                    &settings_id,
                    false,
                    None,
                    Some("Settings endpoint failed".into()),
                );
                state.on_sandbox_dashboard_reply(&list_id, true, Some(list_payload), None);
            } else {
                state.on_sandbox_dashboard_reply(&list_id, true, Some(list_payload), None);
                state.on_sandbox_dashboard_reply(
                    &settings_id,
                    false,
                    None,
                    Some("Settings endpoint failed".into()),
                );
            }
            assert_eq!(
                state.sandboxes.dashboard.settings_error.as_deref(),
                Some("Settings endpoint failed"),
                "settings error preserved (settings_first={settings_first})"
            );
            assert!(state.sandboxes.dashboard.settings.is_none());
            let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
            settle(&mut rt);
            assert!(find_live(&rt, "sandboxes-dash-error").is_some());
            let cap_val = find_live(&rt, "sandboxes-dash-capacity-value")
                .and_then(|e| e.text)
                .unwrap_or_default();
            assert!(
                !cap_val.contains("/ 5"),
                "unknown capacity must not invent / 5: {cap_val}"
            );
            assert!(
                find_live(&rt, "dash-sandbox-row-sandbox_demo_1").is_some(),
                "existing workspaces remain accessible when settings GET fails"
            );
        }

        // List GET failure never claims "All clear" and shows unavailable when list cannot load.
        {
            let mut state = AppState::live();
            state.conn = crate::state::ConnState::Live;
            state.tab = Tab::Sandboxes;
            state.mobile_screen = MobileScreen::Detail;
            state.sandboxes.dashboard.loading_settings = true;
            state.sandboxes.dashboard.loading_list = true;
            let settings_id = state.sandboxes.dashboard.host.fence("sandbox_dash:settings");
            let list_id = state.sandboxes.dashboard.host.fence("sandbox_dash:list");
            state.on_sandbox_dashboard_reply(
                &settings_id,
                false,
                None,
                Some("Settings unavailable".into()),
            );
            state.on_sandbox_dashboard_reply(
                &list_id,
                false,
                None,
                Some("List unavailable".into()),
            );
            let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
            settle(&mut rt);
            assert_eq!(
                find_live(&rt, "sandboxes-dash-capacity-value").and_then(|e| e.text).as_deref(),
                Some("Unavailable")
            );
            assert_eq!(
                find_live(&rt, "sandboxes-dash-attention-value").and_then(|e| e.text).as_deref(),
                Some("Unavailable"),
                "list failure must not claim All clear"
            );
            assert!(find_live(&rt, "sandboxes-dash-list-unavailable").is_some());
        }

        // PR #494 (1): Failed Destroy restored to Ready with error + cleanup_verified=false
        // counts as needing attention / cleanup unverified, never All clear, and distinguishes
        // healthy Ready from Ready with error.
        {
            let mut state = AppState::demo();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Sandboxes);
            let mut ws = crate::state::sandboxes::demo_sandbox_workspace();
            ws.id = "sandbox_destroy_failed".into();
            ws.state = patterm_protocol::sandboxes::SandboxState::Ready;
            ws.phase = patterm_protocol::sandboxes::SandboxPhase::Ready;
            ws.status_message = Some("Destroy failed — retry to verify cleanup".into());
            ws.error = Some("Sprites API 503 during delete".into());
            ws.cleanup_verified = false;
            ws.unsent_prompts.clear();
            ws.unconfirmed_prompts.clear();
            assert!(crate::state::sandboxes_dashboard::cleanup_unverified(&ws));
            assert!(crate::state::sandboxes_dashboard::needs_attention(&ws));
            assert!(!crate::state::sandboxes_dashboard::is_healthy_ready(&ws));
            let m = crate::state::sandboxes_dashboard::compute_dashboard_metrics(
                Some(std::slice::from_ref(&ws)),
                state.sandboxes.dashboard.settings.as_ref(),
                crate::state::sandboxes_dashboard::SandboxDashboardRange::Month,
                None,
                state.sandboxes.dashboard.now(),
            );
            assert_eq!(m.ready_count, 0);
            assert_eq!(m.ready_error_count, 1);
            assert_eq!(m.unverified_cleanup_total, 1);
            assert_eq!(m.attention_count, 1);

            state.sandboxes.dashboard.sandboxes = Some(vec![ws.clone()]);
            state.set_sandboxes_dashboard_status(
                crate::state::sandboxes_dashboard::SandboxStatusFilter::Attention,
            );
            let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
            settle(&mut rt);
            assert_eq!(
                find_live(&rt, "sandboxes-dash-attention-value").and_then(|e| e.text).as_deref(),
                Some("1"),
                "failed Destroy restored to Ready must never display All clear"
            );
            assert!(
                find_live(&rt, "dash-sandbox-row-sandbox_destroy_failed").is_some(),
                "Needs attention filter includes failed Destroy restored to Ready"
            );
            assert!(
                rt.elements().iter().any(|e| e.text.as_deref() == Some("Ready · error")),
                "failed Destroy Ready badge is distinguished from healthy Ready"
            );
            assert!(
                rt.elements().iter().any(|e| e.text.as_deref() == Some("Cleanup unverified")),
                "failed Destroy Ready shows Cleanup unverified badge"
            );
        }

        // PR #494 (2): Complete list overrides stale settings.active_count (e.g. paired host
        // after Destroy), and re-entering Tab::Sandboxes refreshes paired hosts.
        {
            let mut state = AppState::live();
            state.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            state.conn = crate::state::ConnState::Live;
            state.sandboxes.dashboard.host.select(Some("mac-studio".into()));
            let mut stale_settings = crate::state::sandboxes::demo_settings_view(true, true, 5, 5);
            stale_settings.active_count = 5;
            let mut active_ws = crate::state::sandboxes::demo_sandbox_workspace();
            active_ws.id = "mac-studio:sb_1".into();
            active_ws.host = Some("mac-studio".into());
            active_ws.state = patterm_protocol::sandboxes::SandboxState::Ready;
            let mut destroyed_ws = active_ws.clone();
            destroyed_ws.id = "mac-studio:sb_2".into();
            destroyed_ws.state = patterm_protocol::sandboxes::SandboxState::Destroyed;
            destroyed_ws.cleanup_verified = true;

            state.sandboxes.dashboard.settings = Some(stale_settings);
            state.sandboxes.dashboard.sandboxes = Some(vec![active_ws, destroyed_ws]);
            state.sandboxes.dashboard.loaded = true;
            state.tab = Tab::Sandboxes;
            state.mobile_screen = MobileScreen::Detail;

            let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
            settle(&mut rt);
            assert_eq!(
                find_live(&rt, "sandboxes-dash-capacity-value").and_then(|e| e.text).as_deref(),
                Some("1 / 5"),
                "complete list active count overrides stale settings.active_count=5"
            );

            // Leaving and re-entering Sandboxes for a paired host triggers a fresh read.
            rt.update(|s, _| {
                s.tab = Tab::Conversation;
                s.open_tab(Tab::Sandboxes);
            });
            assert!(
                rt.state.sandboxes.dashboard.loading_list
                    && rt.state.sandboxes.dashboard.loading_settings,
                "re-entering Sandboxes refreshes paired host"
            );
        }

        // PR #494 (3): Relevant sandbox process exit refreshes stale can_resume without
        // excessive requests on unrelated changes or while away from the dashboard.
        {
            let mut state = AppState::live();
            state.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            state.conn = crate::state::ConnState::Live;
            state.sandboxes.dashboard.loaded = true;
            state.tab = Tab::Sandboxes;

            // Unrelated change (empty transitions): no refresh.
            state.sandboxes_on_process_status_changes(&[]);
            assert!(!state.sandboxes.dashboard.loading());

            // Relevant local sandbox process exit while viewing dashboard triggers one refresh.
            state.sandboxes_on_process_status_changes(&[("sess_sb_1".into(), "sb_1".into(), None)]);
            assert!(state.sandboxes.dashboard.loading_list);

            // While away from dashboard, relevant exit marks stale without fetching immediately.
            state.sandboxes.dashboard.loading_list = false;
            state.sandboxes.dashboard.loading_settings = false;
            state.sandboxes.dashboard.loaded = true;
            state.tab = Tab::Conversation;
            let mut ws = crate::state::sandboxes::demo_sandbox_workspace();
            ws.can_resume = false;
            state.conversation.placement =
                Some(patterm_protocol::sandboxes::SessionPlacement::Sandbox);
            state.conversation.sandbox = Some(Box::new(ws.clone()));
            state.selected_session_id = Some(ws.session_id.clone());
            state.sandboxes_on_process_status_changes(&[(
                ws.session_id.clone(),
                ws.id.clone(),
                None,
            )]);
            assert!(
                !state.sandboxes.dashboard.loaded,
                "dashboard marked stale for next entry"
            );
            assert!(!state.sandboxes.dashboard.loading(), "no dashboard GET while away");
            assert!(
                state.sandboxes.fetching_workspaces.contains(&ws.id),
                "active sandboxed conversation fetches fresh can_resume once"
            );
            // Duplicate signal while in-flight stays deduplicated.
            state.sandboxes_on_process_status_changes(&[(
                ws.session_id.clone(),
                ws.id.clone(),
                None,
            )]);
            assert_eq!(state.sandboxes.fetching_workspaces.len(), 1);
            // Re-entering Sandboxes triggers a refresh for stale dashboard.
            state.open_tab(Tab::Sandboxes);
            assert!(state.sandboxes.dashboard.loading_list);
        }

        // PR #494 (4): sandbox_open_session lets select_session call bind_project so Project A's
        // new-conversation draft is saved under Project A and never carried into Project B.
        {
            let mut state = AppState::demo();
            state.select_project("proj_patterm");
            state.shell.launch_prompt = rune::TextEdit::new("Draft belonging to project A");
            state.open_tab(Tab::Sandboxes);
            // sandbox_demo_3 belongs to proj_api (Project B).
            state.sandbox_open_session("sandbox_demo_3");
            assert_eq!(state.selected_project_id.as_deref(), Some("proj_api"));
            assert_eq!(
                state.shell.launch_prompt.text, "",
                "project A's draft must not bleed into project B"
            );
            state.select_project("proj_patterm");
            assert_eq!(
                state.shell.launch_prompt.text, "Draft belonging to project A",
                "project A's new-conversation draft is preserved by bind_project"
            );
        }
    }

    #[test]
    fn hero_codex_model_override_keeps_the_profile_and_uses_compatible_thinking() {
        let mut rt = demo_rt(390.0, 844.0);
        rt.update(|s, _| {
            s.open_new_conversation();
            s.choose_launch_harness(patterm_protocol::harnesses::HarnessId::Codex);
        });
        settle(&mut rt);
        click(&mut rt, "hero-thinking-trigger");
        click(&mut rt, "hero-thinking-option-high");
        assert_eq!(rt.state.launch_selection().reasoning.as_deref(), Some("high"));
        click(&mut rt, "hero-model-trigger");
        click(&mut rt, "hero-model-option-gpt-5.4-mini");
        let chosen = rt.state.launch_selection();
        assert_eq!(chosen.model.as_deref(), Some("gpt-5.4-mini"));
        assert_eq!(chosen.reasoning.as_deref(), Some("low"));
        assert_eq!(chosen.preset_id.as_deref(), Some("preset_codex_fast"));
        assert_eq!(chosen.service_tier.as_deref(), Some("priority"));
        rt.state.shell.launch_prompt.text = "Demo".into();
        rt.state.launch_from_hero();
        assert_eq!(rt.state.sessions[0].model.as_deref(), Some("gpt-5.4-mini"));
        rt.state.open_new_conversation();
        assert_eq!(rt.state.launch_selection().model.as_deref(), Some("gpt-5.4"));
    }

    #[test]
    fn hero_launcher_stays_inside_the_viewport() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = demo_rt(vw, vh);
            rt.update(|s, _| {
                s.drawer_open = false;
                s.open_new_conversation();
            });
            settle(&mut rt);
            assert_eq!(rt.state.tab, Tab::NewConversation);
            for key in [
                "hero-fan",
                "hero-card",
                "hero-pickers",
                "hero-send",
                "hero-attach",
            ] {
                let el = find_live(&rt, key).unwrap_or_else(|| panic!("{key} mounts at {vw}"));
                assert_in_viewport(&el, vw, vh, vh, key);
            }
            let card = find_live(&rt, "hero-card").unwrap();
            assert!(card.target[2] <= super::new_conversation::HERO_MAX_W + 0.5);
            assert!(card.target[3] < 120.0, "an empty prompt keeps the card compact");

            // Choosing a sibling in the fan changes the harness and the placeholder.
            let before = rt.state.shell.launch_harness;
            let other = rt.state.launch_harnesses().into_iter().find(|h| *h != before).unwrap();
            let choice = format!("hero-choice-{}", other.as_str());
            let selected = format!("hero-selected-{}", other.as_str());
            let [x, y, w, h] = rt.presented(&choice).unwrap().0;
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            rt.frame(1.0 / 60.0);
            let moving = rt.presented(&selected).unwrap().0;
            settle(&mut rt);
            let end = rt.presented(&selected).unwrap().0;
            assert!(
                moving[2] < end[2] && moving[2] >= w,
                "fan: {w} -> {moving:?} -> {end:?}"
            );
            assert_eq!(rt.state.shell.launch_harness, other);
            assert!(find_live(&rt, &format!("hero-fan-{}", other.as_str())).is_some());
        }
    }

    #[test]
    fn hero_shows_starting_feedback_and_keeps_the_queued_prompt_while_pending() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = demo_rt(vw, vh);
            rt.update(|s, _| {
                s.drawer_open = false;
                s.open_new_conversation();
                s.shell.launch_prompt.text = "queued first message".into();
            });
            settle(&mut rt);
            let keys = ["hero-send", "hero-card", "hero-pickers"];
            let before = keys.map(|key| find_live(&rt, key).unwrap().target);
            rt.update(|s, _| {
                s.shell.launch_pending = true;
                s.shell.launch_origin = Some((
                    s.selected_project_id.clone().unwrap(),
                    s.shell.launch_prompt.text.clone(),
                    Vec::new(),
                ));
            });
            settle(&mut rt);
            assert_eq!(before, keys.map(|key| find_live(&rt, key).unwrap().target));
            let button = find_live(&rt, "hero-send").unwrap();
            assert_eq!(button.label.as_deref(), Some("Starting Claude Code…"));
            let spinner = find_live(&rt, "hero-starting").unwrap().target;
            for axis in 0..2 {
                let centre = |rect: [f32; 4]| rect[axis] + rect[axis + 2] / 2.0;
                assert!((centre(spinner) - centre(button.target)).abs() < 1.0);
            }
            assert_eq!(rt.state.shell.launch_prompt.text, "queued first message");

            // Leaving for another page and returning keeps both the pending
            // launch and its queued message.
            rt.update(|s, _| s.open_tab(Tab::Settings));
            settle(&mut rt);
            assert_eq!(rt.state.tab, Tab::Settings);
            assert!(rt.state.shell.launch_pending);
            rt.update(|s, _| s.open_tab(Tab::NewConversation));
            settle(&mut rt);
            assert_eq!(rt.state.shell.launch_prompt.text, "queued first message");
            assert!(find_live(&rt, "hero-starting").is_some());

            rt.update(|s, _| {
                s.shell.launch_origin.as_mut().unwrap().0 = "another-project".into();
            });
            settle(&mut rt);
            assert!(find_live(&rt, "hero-starting").is_none());
            assert_eq!(
                find_live(&rt, "hero-send").unwrap().label.as_deref(),
                Some("Waiting for another agent to start")
            );
        }
    }

    #[test]
    fn sidebar_needs_you_filters_to_waiting_agents() {
        let mut rt = demo_rt(1280.0, 800.0);
        let waiting = rt.state.sidebar_waiting_count();
        assert!(waiting > 0, "demo seeds families waiting on the user");
        let (waiting_roots, quiet_roots): (Vec<String>, Vec<String>) = {
            let scope = rt.state.sidebar_scope();
            let roots = AppState::family_roots(&scope);
            let (w, q): (Vec<_>, Vec<_>) = roots
                .into_iter()
                .partition(|r| !r.is_snoozed() && AppState::family_waiting(&scope, r));
            (
                w.into_iter().map(|r| r.id.clone()).collect(),
                q.into_iter().map(|r| r.id.clone()).collect(),
            )
        };
        assert_eq!(waiting_roots.len(), waiting, "Needs you counts families");
        assert!(!quiet_roots.is_empty());
        let shown = |rt: &Runtime<AppState>, ids: &[String]| {
            ids.iter().filter(|id| find_live(rt, &format!("sess-{id}")).is_some()).count()
        };
        assert_eq!(shown(&rt, &quiet_roots), quiet_roots.len());

        rt.update(|s, _| s.toggle_only_waiting());
        settle(&mut rt);
        assert!(rt.state.nav.sidebar.only_waiting);
        assert_eq!(shown(&rt, &waiting_roots), waiting, "waiting families remain");
        assert_eq!(shown(&rt, &quiet_roots), 0, "families not needing the user leave");

        rt.update(|s, _| s.toggle_only_waiting());
        settle(&mut rt);
        assert_eq!(shown(&rt, &quiet_roots), quiet_roots.len());
    }

    #[test]
    fn context_header_popovers_stay_inside_the_viewport() {
        use crate::state::palette::ContextPopover;
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            for which in [
                ContextPopover::Worktrees,
                ContextPopover::Todos,
                ContextPopover::Scratchpads,
                ContextPopover::Add,
            ] {
                let mut rt = demo_rt(vw, vh);
                rt.update(|s, _| {
                    s.drawer_open = false;
                    s.ensure_context_loaded();
                    s.ensure_session_context_loaded();
                });
                settle(&mut rt);
                let chip = match which {
                    ContextPopover::Add => "conv-chip-add".to_owned(),
                    other => format!("conv-chip-{}", other.title().to_lowercase()),
                };
                assert!(find_live(&rt, &chip).is_some(), "{chip} mounts at {vw}");
                rt.update(|s, _| s.toggle_context_popover(which));
                settle(&mut rt);
                let key =
                    format!("{}-{}", which.key(), if vw < 640.0 { "sheet" } else { "content" });
                let key = key.as_str();
                let pop = find_live(&rt, key).unwrap_or_else(|| panic!("{key} mounts at {vw}"));
                assert_in_viewport(&pop, vw, vh, vh * 0.9, key);
                if vw >= 640.0 {
                    let want = match which {
                        ContextPopover::Add => 224.0,
                        ContextPopover::Scratchpads => 320.0,
                        _ => crate::ds::sz::CONTEXT_POPOVER_W,
                    };
                    assert!((pop.target[2] - want).abs() < 1.0, "{key} width");
                }

                send_key(&mut rt, Key::Escape);
                assert!(rt.state.nav.popover.is_none(), "Escape closes {key}");
            }
        }
    }

    #[test]
    fn routine_form_opens_saves_offline_and_closes_on_escape() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::demo();
            state.mobile_screen = MobileScreen::Detail;
            state.open_tab(Tab::Routines);
            state.open_new_routine();
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            let form = find_live(&rt, "routine-form").expect("routine form mounted");
            assert_in_viewport(&form, vw, vh, vh, &format!("routine form ({vw}x{vh})"));
            send_key(&mut rt, Key::Escape);
            assert!(
                !rt.state.routines.editor_open && rt.state.tab == Tab::Routines,
                "Escape closes the form before it leaves the page ({vw}x{vh})"
            );

            // Offline create validates, then saves locally without the network.
            let before = rt.state.routines.routines.len();
            rt.update(|s, _| {
                s.open_new_routine();
                s.save_routine();
            });
            assert!(rt.state.routines.editor_open, "an unnamed routine stays open");
            assert!(rt.state.routines.draft.error.is_some());
            rt.update(|s, _| {
                s.routines.draft.name = TextEdit::new("Evening digest");
                s.routines.draft.prompt = TextEdit::new("What happened today?");
                s.routines.draft.time = TextEdit::new("18:15");
                s.save_routine();
            });
            settle(&mut rt);
            assert!(!rt.state.routines.editor_open);
            assert_eq!(rt.state.routines.routines.len(), before + 1);
            let created = rt
                .state
                .routines
                .routines
                .iter()
                .find(|r| r.name == "Evening digest")
                .expect("created routine listed");
            assert_eq!(created.time, "18:15");
            assert!(created.next_run_at.is_some());

            // Delete confirmation dismisses on Escape without deleting.
            rt.update(|s, _| s.ask_delete_routine("routine_roundup"));
            settle(&mut rt);
            send_key(&mut rt, Key::Escape);
            assert!(rt.state.routines.confirm_delete.is_none());
            assert!(rt.state.routines.routine("routine_roundup").is_some());
        }
    }

    #[test]
    fn live_routines_and_usage_start_empty_and_hydrate_without_demo_leaks() {
        let live = AppState::live();
        assert!(live.routines.routines.is_empty());
        assert!(live.routines.runs.is_empty());
        assert!(live.routines.clock.is_none());
        assert!(live.usage.summary.is_none());
        assert!(live.usage.clock.is_none());
        assert!(live.sandboxes.dashboard.settings.is_none());
        assert!(live.sandboxes.dashboard.sandboxes.is_none());
        assert!(live.sandboxes.dashboard.clock.is_none());
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut state = AppState::live();
            state.tab = Tab::Usage;
            state.mobile_screen = MobileScreen::Detail;
            let mut rt = Runtime::new(state, super::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            assert!(find_live(&rt, "usage-page").is_some());
            rt.update(|s, _| s.tab = Tab::Sandboxes);
            settle(&mut rt);
            assert!(find_live(&rt, "sandboxes-dash-page").is_some());
            assert!(find_live(&rt, "dash-sandbox-row-sandbox_demo_1").is_none());
            rt.update(|s, _| s.tab = Tab::Routines);
            settle(&mut rt);
            assert!(find_live(&rt, "routines-page").is_some());
            assert!(find_live(&rt, "routine-row-routine_roundup").is_none());
        }

        let state = AppState::demo();
        assert!(!state.routines.routines.is_empty());
        assert!(state.usage.summary.is_some());
        assert!(state.sandboxes.dashboard.sandboxes.is_some());
        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt.update(|s, tx| {
            s.tab = Tab::Routines;
            s.on_net_event(NetEvent::Connected, tx);
        });
        settle(&mut rt);
        let s = &rt.state;
        assert!(s.routines.routines.is_empty(), "demo routines leaked");
        assert!(s.routines.runs.is_empty(), "demo routine runs leaked");
        assert!(s.routines.clock.is_none(), "demo routine clock leaked");
        assert!(s.usage.summary.is_none(), "demo usage summary leaked");
        assert!(s.usage.clock.is_none(), "demo usage clock leaked");
        assert!(
            s.sandboxes.dashboard.settings.is_none(),
            "demo sandbox settings leaked"
        );
        assert!(s.sandboxes.dashboard.sandboxes.is_none(), "demo sandbox list leaked");
        assert!(s.sandboxes.dashboard.clock.is_none(), "demo sandbox clock leaked");
        assert!(find_live(&rt, "routine-row-routine_roundup").is_none());
    }

    #[test]
    fn sidebar_titles_use_the_full_row_and_a_middle_click_asks_to_close() {
        let mut rt = demo_rt(1280.0, 800.0);
        // Pick an unselected session row so we can verify a middle click doesn't switch to it.
        let selected_id = rt.state.selected_session_id.clone().expect("selected session");
        let target_id = rt
            .state
            .sessions
            .iter()
            .find(|s| {
                s.id != selected_id
                    && s.parent_id.is_none()
                    && Some(s.project_id.as_str()) == rt.state.selected_project_id.as_deref()
            })
            .expect("second root session")
            .id
            .clone();

        let row_key = format!("sess-{target_id}");
        let row = find_live(&rt, &row_key).expect("sidebar session row mounted");
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("sess-close-"))),
            "no close button takes room from the title"
        );
        let title = find_live(&rt, &format!("sess-title-{target_id}")).expect("title");
        let right = |el: &rune::ElementInfo| el.target[0] + el.target[2];
        assert!(
            right(&row) - right(&title) <= 8.5,
            "the title runs to the row's padding: {:?}",
            title.target
        );

        let [x, y, w, h] = row.target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        rt.button_down(x + w * 0.5, y + h * 0.5, rune::PointerButton::Middle);
        rt.button_up(x + w * 0.5, y + h * 0.5, rune::PointerButton::Middle);
        settle(&mut rt);
        assert!(rt.state.shell.confirm.is_some(), "a middle click asks before closing");
        assert_eq!(
            rt.state.selected_session_id.as_deref(),
            Some(selected_id.as_str()),
            "and never selects the row"
        );
    }

    // ── Parity Wave A: shell ───────────────────────────────────────────────

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let el = find_live(rt, key).unwrap_or_else(|| panic!("{key} not mounted"));
        let [x, y, w, h] = el.target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        settle(rt);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(rt);
    }

    #[test]
    fn sidebar_edge_drags_to_resize_within_bounds_and_snaps_to_rail() {
        use crate::ds::sz;
        let mut rt = demo_rt(1280.0, 800.0);
        let width = |rt: &Runtime<AppState>| find_live(rt, "sidebar-panel").unwrap().rect[2];
        let edge = |rt: &Runtime<AppState>| {
            let [x, y, w, h] = find_live(rt, "sidebar-resize").expect("resize handle").target;
            (x + w * 0.5, y + h * 0.5)
        };
        let drag = |rt: &mut Runtime<AppState>, dx: f32| {
            let (x, y) = edge(rt);
            rt.pointer_move(x, y);
            settle(rt);
            rt.pointer_down(x, y);
            for i in 1..=4 {
                rt.pointer_move(x + dx * i as f32 / 4.0, y);
                settle(rt);
            }
            rt.pointer_up(x + dx, y);
            settle(rt);
        };
        assert_eq!(width(&rt), sz::SIDEBAR_W);
        let handle = find_live(&rt, "sidebar-resize").unwrap();
        assert_eq!(handle.role, "separator");

        drag(&mut rt, 80.0);
        assert_eq!(width(&rt), sz::SIDEBAR_W + 80.0, "dragging right widens the sidebar");
        drag(&mut rt, 400.0);
        assert_eq!(width(&rt), sz::SIDEBAR_MAX_W, "the maximum holds");
        drag(&mut rt, sz::SIDEBAR_MIN_W - sz::SIDEBAR_MAX_W - 40.0);
        assert_eq!(width(&rt), sz::SIDEBAR_MIN_W, "the minimum holds short of the snap");
        assert!(!rt.state.shell.sidebar_collapsed);

        // The window keeps 720 pt of workspace: a narrower window shows less of the preference.
        drag(&mut rt, 200.0);
        rt.set_viewport((1000.0, 800.0), 1.0);
        settle(&mut rt);
        assert_eq!(width(&rt), 1000.0 - 720.0);
        rt.set_viewport((1280.0, 800.0), 1.0);
        settle(&mut rt);
        let before = width(&rt);

        // Dragging well past the minimum folds to the rail and keeps the width for later.
        drag(&mut rt, -(before - sz::SIDEBAR_MIN_W + 80.0));
        assert!(rt.state.shell.sidebar_collapsed);
        assert!(find_live(&rt, "sidebar-resize").is_none());
        click(&mut rt, "rail-show-sidebar");
        assert_eq!(width(&rt), before, "showing it again restores the width");

        // Phones have no docked sidebar, so no handle.
        let phone = demo_rt(390.0, 844.0);
        assert!(find_live(&phone, "sidebar-resize").is_none());
    }

    #[test]
    fn outside_press_switches_between_notifications_and_context_in_one_click() {
        let mut rt = demo_rt(1280.0, 800.0);
        click(&mut rt, "rail-bell");
        click(&mut rt, "notif-tab-unread");
        assert!(rt.state.shell.notification_tray_open);
        click(&mut rt, "conv-chip-add");
        assert!(!rt.state.shell.notification_tray_open);
        assert!(rt.state.nav.popover.is_some());
        click(&mut rt, "rail-bell");
        assert!(rt.state.shell.notification_tray_open);
        assert!(rt.state.nav.popover.is_none());
        click(&mut rt, "rail-bell");
        assert!(!rt.state.shell.notification_tray_open);
    }

    #[test]
    fn notification_tray_dismisses_on_empty_space_but_not_inside_its_bounds() {
        let mut rt = demo_rt(1280.0, 800.0);
        click(&mut rt, "rail-bell");
        let [x, y, w, _] = find_live(&rt, "notif-panel").unwrap().target;
        rt.pointer_down(x + w * 0.5, y + 2.0);
        rt.pointer_up(x + w * 0.5, y + 2.0);
        settle(&mut rt);
        assert!(rt.state.shell.notification_tray_open);
        rt.pointer_down(1278.0, 2.0);
        rt.pointer_up(1278.0, 2.0);
        settle(&mut rt);
        assert!(!rt.state.shell.notification_tray_open);
    }

    #[test]
    fn outside_press_reaches_bell_under_sidebar_popover() {
        let mut rt = demo_rt(1280.0, 800.0);
        click(&mut rt, "sb-proj-toggle");
        assert!(rt.state.shell.project_combo.is_open());
        click(&mut rt, "sb-proj-toggle");
        assert!(!rt.state.shell.project_combo.is_open());
        click(&mut rt, "sb-proj-toggle");
        click(&mut rt, "rail-bell");
        assert!(!rt.state.shell.project_combo.is_open());
        assert!(rt.state.shell.notification_tray_open);
        click(&mut rt, "rail-bell");
        click(&mut rt, "rail-mode-btn-threads");
        click(&mut rt, "sb-view-options");
        assert!(rt.state.nav.sidebar.view_options_open);
        click(&mut rt, "rail-bell");
        assert!(!rt.state.nav.sidebar.view_options_open);
        assert!(rt.state.shell.notification_tray_open);
    }

    #[test]
    fn outside_press_on_trigger_does_not_reopen_the_popover() {
        let mut rt = demo_rt(1280.0, 800.0);
        for key in ["conv-chip-add", "rail-bell"] {
            click(&mut rt, key);
            assert!(rt.state.nav.popover.is_some() || rt.state.shell.notification_tray_open);
            let [x, y, w, h] = find_live(&rt, key).unwrap().target;
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.frame(1.0 / 60.0);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            assert!(
                !rt.state.shell.notification_tray_open && rt.state.nav.popover.is_none(),
                "{key}"
            );
        }
    }

    fn rail_labels(rt: &Runtime<AppState>) -> Vec<String> {
        let rail = find_live(rt, "mode-rail").expect("mode rail mounted");
        let [rx, ry, rw, rh] = rail.target;
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && matches!(e.role, "button" | "tab"))
            .filter(|e| {
                let [x, y, w, h] = e.target;
                x >= rx - 0.5 && x + w <= rx + rw + 0.5 && y >= ry - 0.5 && y + h <= ry + rh + 0.5
            })
            .filter_map(|e| e.label)
            .collect()
    }

    #[test]
    fn rail_has_three_modes_and_vue_utilities_only() {
        let mut state = AppState::demo();
        state.bots.bots.clear();
        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        let labels = rail_labels(&rt);
        let notifications = labels.iter().filter(|l| l.starts_with("Notifications")).count();
        assert_eq!(notifications, 1, "one bell in the rail: {labels:?}");
        let rest: Vec<&str> = labels
            .iter()
            .map(String::as_str)
            .filter(|l| !l.starts_with("Notifications"))
            .collect();
        assert_eq!(
            rest,
            [
                "Threads",
                "Bots",
                "Projects",
                "Feed",
                "Search or jump to",
                "Automations",
                "Usage",
                "Sandboxes",
                "Settings"
            ],
            "rail holds the three modes, the feed and Vue's foot utilities, in order"
        );
        for gone in [
            "Terminals",
            "Diff Review",
            "Figures",
            "Library",
            "Reconnect to server",
            "Toggle session context",
        ] {
            assert!(!labels.iter().any(|l| l == gone), "{gone} must leave the rail");
        }

        // Choosing a mode switches the sidebar panel, not the main view.
        assert_eq!(rt.state.sidebar_mode(), crate::state::SidebarMode::Projects);
        assert!(
            find_live(&rt, "sb-page-links").is_some(),
            "Projects shows its page links"
        );
        click(&mut rt, "rail-mode-btn-threads");
        assert_eq!(rt.state.sidebar_mode(), crate::state::SidebarMode::Threads);
        assert!(rt.state.nav.sidebar.all_agents);
        assert!(find_live(&rt, "sb-page-links").is_none());
        assert!(
            find_live(&rt, "sess-sess_mobile").is_some(),
            "Threads lists every project"
        );
        assert_eq!(rt.state.tab, Tab::Conversation);
        click(&mut rt, "rail-mode-btn-bots");
        assert_eq!(rt.state.sidebar_mode(), crate::state::SidebarMode::Bots);
        assert!(find_live(&rt, "sb-bots-header").is_some());
        assert_eq!(
            rt.state.tab,
            Tab::Conversation,
            "Bots mode keeps the open conversation"
        );

        // The feed takes the sidebar's place; a mode brings it back.
        click(&mut rt, "rail-mode-btn-feed");
        assert_eq!(rt.state.tab, Tab::Feed);
        assert!(find_live(&rt, "feed-page").is_some());
        assert!(find_live(&rt, "sidebar-panel").is_none());
        click(&mut rt, "rail-mode-btn-bots");
        assert_eq!(rt.state.tab, Tab::Conversation);
        assert!(find_live(&rt, "sb-bots-header").is_some());

        // A mode unfolds a collapsed sidebar.
        click(&mut rt, "sb-collapse");
        assert!(find_live(&rt, "sidebar-panel").is_none());
        assert!(find_live(&rt, "rail-show-sidebar").is_some());
        click(&mut rt, "rail-mode-btn-projects");
        assert!(find_live(&rt, "sidebar-panel").is_some());
        assert!(find_live(&rt, "sb-page-links").is_some());
    }

    #[test]
    fn standalone_pages_hide_rail_and_sidebar_and_back_returns() {
        for (key, tab, page) in [
            ("rail-settings", Tab::Settings, None),
            ("rail-usage", Tab::Usage, Some("usage-page")),
            ("rail-sandboxes", Tab::Sandboxes, Some("sandboxes-dash-page")),
            ("rail-scheduled", Tab::Routines, Some("routines-page")),
        ] {
            let mut rt = demo_rt(1280.0, 800.0);
            rt.update(|s, _| s.toggle_terminal_drawer());
            settle(&mut rt);
            click(&mut rt, key);
            assert_eq!(rt.state.tab, tab);
            for gone in ["mode-rail", "sidebar-panel", "terminal-drawer"] {
                assert!(find_live(&rt, gone).is_none(), "{gone} must not show over {tab:?}");
            }
            let card = find_live(&rt, "workspace-card").expect("standalone card");
            assert_in_viewport(&card, 1280.0, 800.0, 800.0, "standalone card");
            assert!(card.target[0] <= 9.0, "the card spans the window: {:?}", card.target);
            if let Some(page) = page {
                assert!(find_live(&rt, page).is_some(), "{page} mounts standalone");
            }

            click(&mut rt, "standalone-back");
            assert_eq!(rt.state.tab, Tab::Conversation, "back returns to the workbench");
            assert!(find_live(&rt, "mode-rail").is_some());
            assert!(find_live(&rt, "sidebar-panel").is_some());

            // Escape leaves too.
            click(&mut rt, key);
            assert_eq!(rt.state.tab, tab);
            send_key(&mut rt, Key::Escape);
            assert_eq!(rt.state.tab, Tab::Conversation, "Escape leaves {tab:?}");
        }
    }

    #[test]
    fn phone_link_hold_copies_the_destination_without_opening_it() {
        use rune::TouchPhase;
        let mut rt = demo_rt(390.0, 844.0);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.set_touch_controls(true);
        // The text hit map needs the same glyph metrics as the Android app.
        for &font in rune_theme_opencode::FONTS {
            rt.add_font(font);
        }
        let (sans, mono) = rune_theme_opencode::FAMILIES;
        rt.set_font_families(sans, mono);
        let url = "https://example.invalid/path?q=one#two";
        rt.update(move |s, _| {
            s.messages = vec![crate::state::ChatRow {
                id: "link".into(),
                text: format!("Open [the report]({url}) and https://example.invalid"),
                ..Default::default()
            }];
        });
        settle(&mut rt);
        let [x, y, w, h] = find_live(&rt, url).expect("inline link").rect;
        let (x, y) = (x + w * 0.5, y + h * 0.5);
        rt.touch(1, TouchPhase::Started, x, y, 1.0);
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        rt.touch(1, TouchPhase::Ended, x, y, 1.7);
        settle(&mut rt);
        assert!(rt.take_url_requests().is_empty());
        assert_eq!(rt.state.link_menu.as_deref(), Some(url));
        click(&mut rt, "link-copy");
        assert_eq!(clipboard.text().unwrap().as_str(), url);
        assert!(find_live(&rt, "feedback-Link copied").is_some());
        assert!(rt.state.link_menu.is_none());
        assert!(rt.take_url_requests().is_empty());

        rt.touch(2, TouchPhase::Started, x, y, 2.0);
        rt.touch(2, TouchPhase::Ended, x, y, 2.05);
        settle(&mut rt);
        assert_eq!(rt.take_url_requests(), [url]);
        assert!(rt.state.link_menu.is_none());

        // A drag is a scroll, never a delayed link action.
        rt.touch(3, TouchPhase::Started, x, y, 3.0);
        rt.touch(3, TouchPhase::Moved, x, y + 50.0, 3.1);
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        rt.touch(3, TouchPhase::Ended, x, y + 50.0, 3.8);
        settle(&mut rt);
        assert!(rt.state.link_menu.is_none());
        assert!(rt.take_url_requests().is_empty());

        assert!(rt.selected_text().is_none(), "a short thread must not drag-select");

        let bare = "https://example.invalid";
        let [x, y, w, h] = find_live(&rt, bare).expect("autolink").rect;
        rt.secondary_down(x + w * 0.5, y + h * 0.5);
        rt.secondary_up(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        assert_eq!(rt.state.link_menu.as_deref(), Some(bare));
        send_key(&mut rt, Key::Escape);
        assert!(rt.state.link_menu.is_none());
        assert_eq!(rt.state.mobile_screen, MobileScreen::Detail);
        assert!(rt.take_url_requests().is_empty());

        rt.update(move |s, _| {
            s.messages[0].role = patterm_protocol::conversation::Role::User;
            s.messages[0].text = format!("👋 See {bare}.");
        });
        settle(&mut rt);
        let [x, y, w, h] = find_live(&rt, bare).expect("plain message link").rect;
        rt.secondary_down(x + w * 0.5, y + h * 0.5);
        rt.secondary_up(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        click(&mut rt, "link-open");
        assert_eq!(rt.take_url_requests(), [bare]);
        assert!(rt.state.link_menu.is_none());

        // A fast swipe starting on selectable prose must keep moving after lift.
        rt.update(|s, _| {
            for i in 0..80 {
                s.messages.push(crate::state::ChatRow {
                    id: format!("swipe-{i}"),
                    text: format!("A long message with selectable text number {i}."),
                    ..Default::default()
                });
            }
        });
        settle(&mut rt);
        let key = "conv-transcript-scroll";
        let [left, top, _, height] = find_live(&rt, key).unwrap().rect;
        let (x, y) = (left + 92.0, top + height * 0.4);
        let initial = rt.scroll_offset_f64(key).unwrap().1;
        rt.touch(4, TouchPhase::Started, x, y, 4.0);
        for n in 1..=5 {
            rt.touch(4, TouchPhase::Moved, x, y + 22.0 * n as f32, 4.0 + n as f64 / 60.0);
            rt.frame(1.0 / 60.0);
        }
        rt.touch(4, TouchPhase::Ended, x, y + 110.0, 4.10);
        let released = rt.scroll_offset_f64(key).unwrap().1;
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        let coast = rt.scroll_offset_f64(key).unwrap().1;
        assert!(rt.selected_text().is_none());
        assert!(
            initial - released > 80.0 && released - coast > 50.0,
            "scroll positions {initial} -> {released} -> {coast}"
        );

        // Reverse a moving list with a flick whose only significant motion is
        // Android's final sample, forwarded just before the release.
        rt.touch(5, TouchPhase::Started, x, y, 4.31);
        rt.touch(5, TouchPhase::Moved, x, y - 2.0, 4.32);
        rt.touch(5, TouchPhase::Moved, x, y - 44.0, 4.35);
        rt.touch(5, TouchPhase::Ended, x, y - 44.0, 4.35);
        let released = rt.scroll_offset_f64(key).unwrap().1;
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        let reversed = rt.scroll_offset_f64(key).unwrap().1;
        assert!(reversed > released + 50.0, "reverse flick {released} -> {reversed}");
        assert!(rt.selected_text().is_none());
    }

    #[test]
    fn desktop_link_clicks_open_safe_links_once_and_keep_the_context_menu() {
        let mut rt = demo_rt(1280.0, 800.0);
        for &font in rune_theme_opencode::FONTS {
            rt.add_font(font);
        }
        let (sans, mono) = rune_theme_opencode::FAMILIES;
        rt.set_font_families(sans, mono);
        let url = "https://example.invalid/path?q=one#two";
        let bare = "https://example.invalid";
        let unsafe_link = "javascript:alert(1)";
        rt.update(move |s, _| {
            s.messages = vec![crate::state::ChatRow {
                id: "link".into(),
                text: format!("Open [the report]({url}), [this]({unsafe_link}) and {bare}"),
                ..Default::default()
            }];
        });
        settle(&mut rt);
        let press = |rt: &mut Runtime<AppState>, key: &str| {
            let [x, y, w, h] = find_live(rt, key).unwrap_or_else(|| panic!("{key}")).rect;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(rt);
        };
        press(&mut rt, url);
        assert_eq!(rt.take_url_requests(), [url], "a Markdown link opens once");
        press(&mut rt, bare);
        assert_eq!(rt.take_url_requests(), [bare], "a bare address opens once");
        if find_live(&rt, unsafe_link).is_some() {
            press(&mut rt, unsafe_link);
        }
        assert!(rt.take_url_requests().is_empty(), "other schemes never open");

        // A right click keeps the desktop context menu instead of the phone sheet.
        let [x, y, w, h] = find_live(&rt, bare).expect("autolink").rect;
        rt.secondary_down(x + w * 0.5, y + h * 0.5);
        rt.secondary_up(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        assert!(rt.state.link_menu.is_none());
        assert!(rt.take_url_requests().is_empty());
        send_key(&mut rt, Key::Escape);

        // Plain user messages link standalone addresses on desktop too.
        rt.update(move |s, _| {
            s.messages[0].role = patterm_protocol::conversation::Role::User;
            s.messages[0].text = format!("See {bare}.");
        });
        settle(&mut rt);
        press(&mut rt, bare);
        assert_eq!(rt.take_url_requests(), [bare]);
    }

    #[test]
    fn phone_reconnect_keeps_navigation_available_and_clears_the_preview_on_sign_out() {
        let mut rt = demo_rt(390.0, 844.0);
        rt.update(|s, _| {
            s.startup.projects = s.project_preview();
            s.conn = crate::state::ConnState::Disconnected;
        });
        settle(&mut rt);
        assert!(find_live(&rt, "startup-project-0").is_some());
        assert!(find_live(&rt, "mobile-back-btn").is_none());
        rt.update(|s, tx| {
            s.startup.ready = true;
            s.waiting_poll(0.0, tx);
            s.waiting_poll(2.1, tx);
        });
        settle(&mut rt);
        assert!(find_live(&rt, "conv-transcript-col").is_some());
        assert!(find_live(&rt, "connection-status").is_some());
        click(&mut rt, "mobile-back-btn");
        assert_ne!(rt.state.mobile_screen, MobileScreen::Detail);
        assert!(find_live(&rt, "connection-status").is_some());
        rt.update(|s, tx| {
            s.usage.loading = true;
            s.routines.loading = true;
            s.on_net_event(
                NetEvent::Disconnected {
                    reason: "interrupted".into(),
                },
                tx,
            );
            assert!(!s.usage.loading && !s.routines.loading);
            s.on_net_event(
                NetEvent::AuthRequired {
                    detail: String::new(),
                },
                tx,
            );
        });
        settle(&mut rt);
        assert!(rt.state.startup.projects.is_empty());
        assert!(find_live(&rt, "conv-transcript-col").is_none());
    }

    #[test]
    fn desktop_reconnect_keeps_the_workspace_until_sign_in_is_required() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| {
            s.startup.ready = true;
            s.composer = TextEdit::new("keep this draft");
            for i in 0..60 {
                s.messages.push(crate::state::ChatRow {
                    id: format!("reply-{i}"),
                    text: format!("Reading message {i}"),
                    ..Default::default()
                });
            }
        });
        settle(&mut rt);
        let scroll = "conv-transcript-scroll";
        rt.update(|_, tx| tx.scroll_to_y(scroll, 320.0));
        settle(&mut rt);
        let offset = rt.scroll_offset_f64(scroll).unwrap().1;
        assert!(offset > 0. && rt.state.nav.transcript_far);
        let before = find_live(&rt, "conv-transcript-col").unwrap().target;
        let selected = rt.state.selected_session_id.clone();
        let count = rt.state.messages.len();
        rt.update(|s, tx| {
            s.on_net_event(
                NetEvent::Disconnected {
                    reason: "interrupted".into(),
                },
                tx,
            );
            s.waiting_poll(0.0, tx);
            s.waiting_poll(1.5, tx);
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "connection-status").is_none(),
            "a short drop goes unmentioned"
        );
        rt.update(|s, tx| {
            s.waiting_poll(2.1, tx);
        });
        settle(&mut rt);
        assert!(find_live(&rt, "connection-status").is_some());
        assert!(find_live(&rt, "settings-notices-toggle").is_none());
        assert_eq!(find_live(&rt, "conv-transcript-col").unwrap().target, before);
        assert_eq!(rt.scroll_offset_f64(scroll).unwrap().1, offset);
        rt.click("conv-composer-input-wrap");
        rt.paste("offline");
        settle(&mut rt);
        assert!(rt.state.composer.text.contains("offline"));
        let edited = rt.state.composer.text.clone();
        rt.click("conv-send-btn");
        settle(&mut rt);
        assert_eq!(rt.scroll_offset_f64(scroll).unwrap().1, offset);
        assert!(!rt.state.conversation_controlling());
        assert_eq!(rt.state.selected_session_id, selected);
        assert_eq!(rt.state.messages.len(), count);
        assert_eq!(rt.state.composer.text, edited);
        rt.update(|s, _| s.conn = crate::state::ConnState::Demo);
        settle(&mut rt);
        assert!(find_live(&rt, "connection-status").is_none());
        assert_eq!(rt.scroll_offset_f64(scroll).unwrap().1, offset);
        assert!(find_live(&rt, "conv-transcript-col").is_some());
        rt.update(|s, _| {
            s.conn = crate::state::ConnState::Live;
            s.conversation.missing_peer = Some(crate::state::conversation::MissingPeer {
                host: "desk".into(),
                host_id: "original".into(),
                title: "remote".into(),
            });
        });
        settle(&mut rt);
        rt.click("conv-composer-input-wrap");
        rt.paste("peer draft");
        settle(&mut rt);
        assert!(rt.state.composer.text.contains("peer draft"));
        assert!(!rt.state.conversation_controlling());
        rt.update(|s, _| s.conversation.missing_peer = None);
        rt.update(|s, tx| {
            s.on_net_event(
                NetEvent::AuthRequired {
                    detail: String::new(),
                },
                tx,
            )
        });
        settle(&mut rt);
        assert!(find_live(&rt, "conv-transcript-col").is_none());

        // Another client quit Patterm: this window says so through the lost connection, and
        // comes back with the server.
        for event in [
            NetEvent::Connected,
            NetEvent::ServerPush {
                kind: "application-stopped".into(),
                payload: serde_json::Value::Null,
            },
            NetEvent::Disconnected {
                reason: "Patterm quit".into(),
            },
        ] {
            rt.update(|s, tx| s.on_net_event(event, tx));
        }
        settle(&mut rt);
        assert!(find_live(&rt, "quit-page").is_some());
        rt.update(|s, tx| s.on_net_event(NetEvent::Connected, tx));
        settle(&mut rt);
        assert!(find_live(&rt, "quit-page").is_none());

        // The window that asked goes back to work if Quit failed.
        let reply = |ok: bool| NetEvent::RpcReply {
            id: "palette_quit".into(),
            ok,
            result: None,
            error: None,
        };
        for ok in [false, true] {
            rt.update(|s, tx| {
                s.quit = crate::state::Quit::Stopping;
                s.on_net_event(reply(ok), tx);
            });
            settle(&mut rt);
            assert_eq!(find_live(&rt, "quit-page").is_some(), ok);
        }
    }

    #[test]
    fn correctness_disconnected_view_keeps_offline_licences_and_blocks_the_composer() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| s.conn = crate::state::ConnState::Disconnected);
        settle(&mut rt);
        assert!(find_live(&rt, "reconnecting").is_some());
        assert!(find_live(&rt, "conv-transcript-col").is_none());
        click(&mut rt, "settings-notices-toggle");
        assert!(find_live(&rt, "settings-notices-text").is_some());
        let pages = crate::state::settings::notices_pages();
        assert_eq!(
            pages.join("\n"),
            include_str!("../../../../../THIRD_PARTY_NOTICES.md").trim_end_matches('\n')
        );
    }

    #[test]
    fn sidebar_terminals_footer_toggles_drawer_inside_workspace_card() {
        let mut rt = demo_rt(1280.0, 800.0);
        assert!(find_live(&rt, "terminal-drawer").is_none());
        for gone in ["sb-worktrees", "sb-terminals-list"] {
            assert!(
                find_live(&rt, gone).is_none(),
                "{gone} no longer lists in the sidebar"
            );
        }
        click(&mut rt, "sb-terminals");
        assert!(rt.state.shell.terminal_drawer_open);
        let drawer = find_live(&rt, "terminal-drawer").expect("drawer mounted");
        let card = find_live(&rt, "workspace-card").expect("workspace card");
        let [dx, dy, dw, dh] = drawer.target;
        let [cx, cy, cw, ch] = card.target;
        assert!(
            dx >= cx - 0.5
                && dy >= cy - 0.5
                && dx + dw <= cx + cw + 0.5
                && dy + dh <= cy + ch + 0.5,
            "drawer {:?} docks inside the workspace card {:?}",
            drawer.target,
            card.target
        );
        assert!((dh - crate::state::drawer_height::DEFAULT).abs() < 1.0);
        assert!((dy + dh - (cy + ch)).abs() < 2.0, "drawer sits at the card's foot");
        assert!(find_live(&rt, "term-drawer-tab-proc_watch").is_some());
        assert_eq!(rt.state.tab, Tab::Conversation, "the drawer leaves the page in place");

        // Its top edge drags within bounds, and a double-click resets it.
        use crate::state::drawer_height;
        let height = |rt: &Runtime<AppState>| find_live(rt, "terminal-drawer").unwrap().rect[3];
        let edge = |rt: &Runtime<AppState>| {
            let [x, y, w, h] = find_live(rt, "term-drawer-resize").expect("resize handle").target;
            (x + w * 0.5, y + h * 0.5)
        };
        let drag = |rt: &mut Runtime<AppState>, dy: f32| {
            let (x, y) = edge(rt);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            for i in 1..=4 {
                rt.pointer_move(x, y + dy * i as f32 / 4.0);
                rt.frame(1.0 / 60.0);
                let drawer = find_live(rt, "terminal-drawer").unwrap();
                assert_eq!(drawer.rect, drawer.target, "it keeps up with the pointer");
            }
            rt.pointer_up(x, y + dy);
            settle(rt);
        };
        drag(&mut rt, -100.0);
        assert_eq!(height(&rt), drawer_height::DEFAULT + 100.0);
        drag(&mut rt, 600.0);
        assert_eq!(height(&rt), drawer_height::MIN);
        rt.set_viewport((1280.0, 1000.0), 1.0);
        settle(&mut rt);
        drag(&mut rt, -900.0);
        assert_eq!(height(&rt), drawer_height::MAX);

        // A shorter window shows less of the preference, and a taller one brings it back.
        rt.set_viewport((1280.0, 600.0), 1.0);
        settle(&mut rt);
        assert_eq!(height(&rt), 600.0 - 16.0 - 200.0);
        let (x, y) = edge(&rt);
        rt.pointer_down(x, y);
        rt.pointer_move(x, y + 60.0);
        send_key(&mut rt, Key::Escape);
        rt.pointer_up(x, y + 60.0);
        settle(&mut rt);
        rt.set_viewport((1280.0, 1000.0), 1.0);
        settle(&mut rt);
        assert_eq!(height(&rt), drawer_height::MAX);

        rt.set_viewport((1280.0, 400.0), 1.0);
        settle(&mut rt);
        let (x, y) = edge(&rt);
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        }
        rt.set_viewport((1280.0, 800.0), 1.0);
        settle(&mut rt);
        assert_eq!(height(&rt), drawer_height::DEFAULT);
        assert!(rt.state.shell.drawer_refit_at.is_none());

        // Pop-out moves to the full terminal and closes the drawer.
        click(&mut rt, "term-drawer-popout");
        assert_eq!(rt.state.tab, Tab::Terminal);
        assert!(find_live(&rt, "terminal-drawer").is_none());

        rt.update(|s, _| s.open_tab(Tab::Conversation));
        settle(&mut rt);
        click(&mut rt, "sb-terminals");
        assert!(find_live(&rt, "terminal-drawer").is_some());
        click(&mut rt, "sb-terminals");
        assert!(find_live(&rt, "terminal-drawer").is_none());
    }

    #[test]
    fn phone_navigation_moves_the_page_and_keeps_tabs_stationary() {
        let mut rt = demo_rt(390.0, 844.0);
        rt.update(|s, _| s.open_mobile_section(MobileSection::Projects));
        settle(&mut rt);
        let nav = rt.presented("mobile-nav").unwrap();
        for (button, page, sign) in [
            ("m-proj-proj_rune", "ProjectThreads", 1.0),
            ("mobile-back-projects", "Projects", -1.0),
            ("mobile-nav-Threads", "Threads", -1.0),
        ] {
            let previous = rt.presented("mobile-nav-Projects-selection");
            rt.click(button);
            let key = format!("mobile-page-{page}");
            rt.frame(1.0 / 60.0);
            let (rect, alpha) = rt.presented(&key).unwrap();
            assert!(rect[0] * sign > 0.0 && alpha < 1.0, "{key} {rect:?} {alpha}");
            assert_eq!(rt.presented("mobile-nav"), Some(nav));
            if page == "Threads" {
                let origin = previous.unwrap().0[0];
                let moving = rt.presented("mobile-nav-Threads-selection").unwrap().0[0];
                let target = find_live(&rt, "mobile-nav-Threads-selection").unwrap().target[0];
                assert!(
                    moving > target && moving <= origin,
                    "indicator: {origin} -> {moving} -> {target}"
                );
            }
            rt.frame(1.0 / 60.0);
            let (next, opacity) = rt.presented(&key).unwrap();
            assert!(next[0].abs() < rect[0].abs() && opacity > alpha);
            for _ in 0..18 {
                rt.frame(1.0 / 60.0);
            }
            let (end, opacity) = rt.presented(&key).unwrap();
            assert_eq!((end[0], opacity), (0.0, 1.0));
        }

        // Interrupt an entrance, then open a thread from the restored list.
        for button in [
            "mobile-nav-Projects",
            "mobile-nav-Library",
            "mobile-nav-Threads",
        ] {
            // Runtime::click settles all motion before dispatch, so send raw taps here.
            let ([x, y, w, h], _) = rt.presented(button).unwrap();
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            rt.frame(1.0 / 60.0);
            let page = button.replace("mobile-nav-", "mobile-page-");
            assert!(rt.presented(&page).is_some(), "{page}");
        }
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.presented("mobile-page-Projects").is_none());
        assert!(rt.presented("mobile-page-Library").is_none());
        rt.click("m-thread-sess_rune_spike");
        rt.frame(1.0 / 60.0);
        assert!(rt.presented("mobile-page-Conversation").unwrap().0[0] > 0.0);
        settle(&mut rt);
        rt.set_system_reduced_motion(true);
        rt.click("mobile-back-btn");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.presented("mobile-page-Threads").unwrap().0[0], 0.0);
    }

    #[test]
    fn phone_conversation_keeps_tabs_and_projects_tab_returns_to_project_list() {
        let mut rt = demo_rt(390.0, 844.0);
        let bar = find_live(&rt, "mobile-nav").expect("tabs below the thread");
        let composer = find_live(&rt, "conv-composer-card").unwrap().rect;
        assert!(composer[1] + composer[3] <= bar.rect[1] + 0.5);
        assert!(
            find_live(&rt, "mobile-settings").is_none(),
            "no Settings gear in phone headers"
        );

        click(&mut rt, "mobile-nav-Projects");
        assert_eq!(rt.state.shell.mobile_section, MobileSection::Projects);
        for key in [
            "mobile-search",
            "rail-bell",
            "mobile-new-project",
            "m-proj-proj_patterm",
            "m-proj-proj_rune",
        ] {
            let el = find_live(&rt, key).unwrap_or_else(|| panic!("{key} on phone Projects"));
            assert_in_viewport(&el, 390.0, 844.0, 844.0, key);
        }
        click(&mut rt, "m-proj-proj_rune");
        assert_eq!(rt.state.selected_project_id.as_deref(), Some("proj_rune"));
        assert!(find_live(&rt, "m-thread-sess_mobile").is_some());
        assert!(
            find_live(&rt, "m-thread-sess_rune_spike").is_none(),
            "a project lists its own"
        );

        click(&mut rt, "mobile-nav-Threads");
        assert!(
            find_live(&rt, "m-thread-sess_rune_spike").is_some(),
            "Threads lists every project"
        );
    }

    #[test]
    fn mode_rail_animations_have_no_morphing_ghosts_or_hover_dimming() {
        let mut rt = demo_rt(1280.0, 800.0);

        let assert_rail_clean = |rt: &Runtime<AppState>, tag: &str| {
            let rail = find_live(rt, "mode-rail").expect("mode rail mounted");
            let [rx, _, rw, _] = rail.target;
            let rail_right = rx + rw + 0.5;
            // A responding pinned bot's `BotAvatar` comet (`inset: -3px`) keeps a faint static
            // track; only its opacity is exempt, never motion.
            let comets: Vec<[f32; 4]> = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    !e.exiting
                        && e.target[0] < rail_right
                        && e.key.as_deref().is_some_and(|k| k.starts_with("bot-avatar-"))
                })
                .map(|e| {
                    [
                        e.target[0] - 3.5,
                        e.target[1] - 3.5,
                        e.target[2] + 7.0,
                        e.target[3] + 7.0,
                    ]
                })
                .collect();
            let in_comet = |r: [f32; 4]| {
                comets.iter().any(|c| {
                    r[0] >= c[0]
                        && r[1] >= c[1]
                        && r[0] + r[2] <= c[0] + c[2]
                        && r[1] + r[3] <= c[1] + c[3]
                })
            };
            for e in rt.elements() {
                // Only inspect elements inside the 56px mode rail (exclude the notification popover at x=64).
                if e.target[0] >= rail_right && e.rect[0] >= rail_right {
                    continue;
                }
                let dx = (e.rect[0] - e.target[0]).abs();
                let dy = (e.rect[1] - e.target[1]).abs();
                let dw = (e.rect[2] - e.target[2]).abs();
                let dh = (e.rect[3] - e.target[3]).abs();
                assert!(
                    !e.exiting
                        && (e.opacity >= 0.99 || in_comet(e.rect))
                        && dx <= 0.1
                        && dy <= 0.1
                        && dw <= 0.1
                        && dh <= 0.1,
                    "[{tag}] unexpected rail animation on key={:?} label={:?} exiting={} op={:.2} rect={:?} target={:?}",
                    e.key,
                    e.label,
                    e.exiting,
                    e.opacity,
                    e.rect,
                    e.target
                );
            }
        };

        let fill_at = |rt: &Runtime<AppState>, [x, y, w, h]: [f32; 4]| -> f32 {
            rt.instances
                .iter()
                .find(|i| {
                    i.params[1] == 0.0
                        && (i.rect[0] - x).abs() < 1.0
                        && (i.rect[1] - y).abs() < 1.0
                        && (i.rect[2] - w).abs() < 1.0
                        && (i.rect[3] - h).abs() < 1.0
                })
                .map(|i| i.fill[0])
                .unwrap_or(0.0)
        };

        // 1. Clicking pinned bots must not morph buttons into indicator bars or leave ghost fades.
        for key in ["rail-bot-btn-assistant", "rail-bot-btn-catwalk"] {
            let el = find_live(&rt, key).expect(key);
            let [x, y, w, h] = el.target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            for f in 0..4 {
                rt.frame(1.0 / 60.0);
                assert_rail_clean(&rt, &format!("{key}-hover-f{f}"));
            }
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.frame(1.0 / 60.0);
            assert_rail_clean(&rt, &format!("{key}-down"));
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            for f in 0..10 {
                rt.frame(1.0 / 60.0);
                assert_rail_clean(&rt, &format!("{key}-up-f{f}"));
            }
            settle(&mut rt);
        }
        assert!(find_live(&rt, "rail-bot-bar-catwalk").is_some());
        assert!(find_live(&rt, "rail-bot-bar-assistant").is_none());

        // 2. Switching modes must snap cleanly with zero post-release bounce or ghosts.
        for (btn_key, bar_key) in [
            ("rail-mode-btn-threads", "rail-mode-bar-threads"),
            ("rail-mode-btn-bots", "rail-mode-bar-bots"),
            ("rail-mode-btn-projects", "rail-mode-bar-projects"),
        ] {
            let el = find_live(&rt, btn_key).expect(btn_key);
            let [x, y, w, h] = el.target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.frame(1.0 / 60.0);
            assert_rail_clean(&rt, &format!("{btn_key}-down"));
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            for f in 0..8 {
                rt.frame(1.0 / 60.0);
                assert_rail_clean(&rt, &format!("{btn_key}-up-f{f}"));
            }
            assert!(find_live(&rt, bar_key).is_some(), "{bar_key} mounted");
            settle(&mut rt);
        }

        // 3. Collapsing and expanding the sidebar must not shift or ghost rail utilities.
        for key in ["sb-collapse", "rail-show-sidebar"] {
            let el = find_live(&rt, key).expect(key);
            let [x, y, w, h] = el.target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            for f in 0..8 {
                rt.frame(1.0 / 60.0);
                assert_rail_clean(&rt, &format!("{key}-f{f}"));
            }
            settle(&mut rt);
        }

        // 4. Bell button hover matches other utilities (6% white) and never dims when open + hovered.
        let bell = find_live(&rt, "rail-bell").expect("rail-bell");
        let [bx, by, bw, bh] = bell.target;
        rt.pointer_move(500.0, 500.0);
        settle(&mut rt);
        rt.pointer_move(bx + bw * 0.5, by + bh * 0.5);
        let mut prev = 0.0f32;
        for f in 0..12 {
            rt.frame(1.0 / 60.0);
            let cur = fill_at(&rt, bell.target);
            assert!(cur + 1e-4 >= prev, "bell hover-in dipped at f{f}: {prev} -> {cur}");
            prev = cur;
        }
        assert!(
            (prev - 0.06).abs() < 0.005,
            "bell hover fill should reach 6% white, got {prev}"
        );

        rt.pointer_down(bx + bw * 0.5, by + bh * 0.5);
        rt.pointer_up(bx + bw * 0.5, by + bh * 0.5);
        settle(&mut rt);
        assert!(rt.state.shell.notification_tray_open);
        let hovered_open = fill_at(&rt, bell.target);
        rt.pointer_move(500.0, 500.0);
        settle(&mut rt);
        let unhovered_open = fill_at(&rt, bell.target);
        assert!(
            (hovered_open - 0.12).abs() < 0.005 && (unhovered_open - 0.12).abs() < 0.005,
            "open bell must stay at 12% white both hovered ({hovered_open}) and unhovered ({unhovered_open})"
        );
    }

    #[test]
    fn threads_sidebar_replaces_idle_ring_with_project_logo_like_vue() {
        let mut rt = demo_rt(1280.0, 800.0);
        // The demo's sess_mobile has exited; an idle root here is a live, idle agent.
        rt.update(|s, _| {
            s.sessions.iter_mut().find(|x| x.id == "sess_mobile").unwrap().status =
                "running".into();
        });
        settle(&mut rt);
        // Projects mode: leading status ring/mark, no project logo on rows.
        assert!(find_live(&rt, "sess-lead-status-sess_protocol").is_some());
        assert!(find_live(&rt, "sess-lead-logo-sess_protocol").is_none());
        assert!(find_live(&rt, "sess-proj-sess_protocol").is_none());

        // Switch to Threads (All agents) mode.
        click(&mut rt, "rail-mode-btn-threads");

        // Working root thread: project logo replaces the status ring with the orbiting comet,
        // and NO duplicate logo beside the title.
        assert!(find_live(&rt, "sess-lead-logo-sess_protocol").is_some());
        assert!(find_live(&rt, "sess-lead-comet-sess_protocol").is_some());
        assert!(find_live(&rt, "sess-lead-status-sess_protocol").is_none());
        assert!(find_live(&rt, "sess-proj-sess_protocol").is_none());

        // Idle root thread: project logo replaces the idle circle, no comet, no duplicate logo.
        assert!(find_live(&rt, "sess-lead-logo-sess_mobile").is_some());
        assert!(find_live(&rt, "sess-lead-comet-sess_mobile").is_none());
        assert!(find_live(&rt, "sess-lead-status-sess_mobile").is_none());
        assert!(find_live(&rt, "sess-proj-sess_mobile").is_none());

        // Under the comet the mark shrinks to 88% and dims to 70%, centred in its unchanged
        // 14px slot, and eases there and back rather than jumping.
        let mark = |rt: &Runtime<AppState>, id: &str| {
            find_live(rt, &format!("sess-lead-mark-{id}")).expect("project mark")
        };
        let working = mark(&rt, "sess_protocol");
        assert!((working.scale - 0.88).abs() < 0.01 && (working.opacity - 0.7).abs() < 0.01);
        let idle = mark(&rt, "sess_mobile");
        assert!((idle.scale - 1.0).abs() < 0.01 && (idle.opacity - 1.0).abs() < 0.01);
        let slot = find_live(&rt, "sess-lead-logo-sess_mobile").unwrap().target;
        let centre = |r: [f32; 4]| (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
        for (working, scale, opacity) in [("working", 0.88, 0.7), ("idle", 1.0, 1.0)] {
            rt.update(move |s, _| {
                let row = s.sessions.iter_mut().find(|x| x.id == "sess_mobile").unwrap();
                row.activity = working.into();
            });
            rt.frame(0.0);
            rt.frame(0.05);
            let mid = mark(&rt, "sess_mobile");
            assert!(
                mid.scale > 0.881 && mid.scale < 0.999,
                "{working}: the mark eases, at {} after 50ms",
                mid.scale
            );
            settle(&mut rt);
            let end = mark(&rt, "sess_mobile");
            assert!((end.scale - scale).abs() < 0.01 && (end.opacity - opacity).abs() < 0.01);
            assert_eq!(
                find_live(&rt, "sess-lead-comet-sess_mobile").is_some(),
                working == "working"
            );
            assert_eq!(find_live(&rt, "sess-lead-logo-sess_mobile").unwrap().target, slot);
            let (cx, cy) = centre(end.rect);
            let (sx, sy) = centre(slot);
            assert!(
                (cx - sx).abs() < 0.5 && (cy - sy).abs() < 0.5,
                "the mark stays centred"
            );
        }
        // An uploaded logo moves the same way. Reduce Motion lands the size at once and keeps
        // only the fade.
        const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        rt.update(|s, _| {
            let project =
                s.sessions.iter().find(|x| x.id == "sess_mobile").unwrap().project_id.clone();
            s.projects.iter_mut().find(|p| p.id == project).unwrap().logo = Some(PNG.into());
        });
        settle(&mut rt);
        rt.set_system_reduced_motion(true);
        rt.update(|s, _| {
            s.sessions.iter_mut().find(|x| x.id == "sess_mobile").unwrap().activity =
                "working".into();
        });
        rt.frame(0.0);
        rt.frame(0.016);
        assert!((mark(&rt, "sess_mobile").scale - 0.88).abs() < 0.01);
        settle(&mut rt);
        assert!((mark(&rt, "sess_mobile").opacity - 0.7).abs() < 0.01);
        rt.set_system_reduced_motion(false);

        // Waiting root thread (`?` holds the status column): status mark in the leading column,
        // project logo moves beside the title.
        assert!(find_live(&rt, "sess-lead-status-sess_rune_spike").is_some());
        assert!(find_live(&rt, "sess-lead-logo-sess_rune_spike").is_none());
        assert!(find_live(&rt, "sess-proj-sess_rune_spike").is_some());

        // Subagent rows never show a project logo (they keep their own status ring). Families
        // start folded, so open this one first.
        click(&mut rt, "sess-fam-sess_rune_spike");
        assert!(find_live(&rt, "sess-lead-status-sess_review").is_some());
        assert!(find_live(&rt, "sess-lead-logo-sess_review").is_none());
        assert!(find_live(&rt, "sess-proj-sess_review").is_none());

        // A stopped root (`sessionPulse` `dead`) holds the status column with `DEAD_MARK`,
        // as Vue's `countInRing` does: no project logo in the leading slot.
        rt.update(|s, _| {
            let row = s.sessions.iter_mut().find(|x| x.id == "sess_mobile").unwrap();
            row.status = "exited".into();
            row.activity = "idle".into();
        });
        settle(&mut rt);
        assert!(find_live(&rt, "sess-lead-status-sess_mobile").is_some());
        assert!(find_live(&rt, "sess-lead-logo-sess_mobile").is_none());
        assert!(find_live(&rt, "sess-proj-sess_mobile").is_some());
    }

    // ── Prod parity pass 2, slice C ────────────────────────────────────────

    fn chip_order(rt: &Runtime<AppState>) -> Vec<String> {
        let strip = find_live(rt, "conv-context-chips").expect("chip strip");
        let [sx, sy, sw, sh] = strip.target;
        let mut chips: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| {
                let key = e.key.clone()?;
                key.starts_with("conv-chip-").then_some((e.target, key))
            })
            .filter(|([x, y, w, h], _)| {
                *x >= sx - 0.5 && *y >= sy - 0.5 && x + w <= sx + sw + 0.5 && y + h <= sy + sh + 0.5
            })
            .collect();
        chips.sort_by(|a, b| {
            (a.0[1], a.0[0])
                .partial_cmp(&(b.0[1], b.0[0]))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        chips.into_iter().map(|(_, k)| k).collect()
    }

    #[test]
    fn context_chips_follow_vue_order_and_hide_empty_session_kinds() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| {
            s.ensure_context_loaded();
            s.ensure_session_context_loaded();
        });
        settle(&mut rt);
        let order = chip_order(&rt);
        let rank = |k: &str| order.iter().position(|x| x == k);
        let expected = [
            "conv-chip-worktrees",
            "conv-chip-links",
            "conv-chip-servers",
            "conv-chip-agents",
            "conv-chip-todos",
            "conv-chip-scratchpads",
            "conv-chip-add",
        ];
        let present: Vec<usize> = expected.iter().filter_map(|k| rank(k)).collect();
        assert!(present.windows(2).all(|w| w[0] < w[1]), "chip order {order:?}");
        assert_eq!(
            order.last().map(String::as_str),
            Some("conv-chip-add"),
            "+ comes last"
        );
        assert!(
            find_live(&rt, "conv-inline-figure").is_none(),
            "no figure under the transcript"
        );
        assert!(
            !rt.elements().iter().any(|e| e.label.as_deref() == Some("Figure")),
            "no invented Figure chip"
        );

        // A session with nothing linked shows no worktree or todo chip, even though the
        // project has both.
        rt.update(|s, _| {
            s.context.session_worktrees.clear();
            s.context.session_todos.clear();
        });
        settle(&mut rt);
        assert!(!rt.state.context.worktrees.is_empty() && !rt.state.context.todos.is_empty());
        assert!(find_live(&rt, "conv-chip-worktrees").is_none());
        assert!(find_live(&rt, "conv-chip-todos").is_none());
        assert!(find_live(&rt, "conv-chip-add").is_some());
    }

    #[test]
    fn add_chip_opens_add_to_this_agent_instead_of_the_context_panel() {
        use crate::state::palette::ContextPopover;
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| s.context.sidebar_open = false);
        settle(&mut rt);
        click(&mut rt, "conv-chip-add");
        assert_eq!(rt.state.nav.popover, Some(ContextPopover::Add));
        assert!(
            !rt.state.context.sidebar_open,
            "+ no longer toggles the context panel"
        );
        for key in [
            "ctx-add-worktree",
            "ctx-add-todo",
            "ctx-add-scratchpad",
            "ctx-add-link",
        ] {
            assert!(find_live(&rt, key).is_some(), "{key} listed");
        }

        // Linking a worktree from the picker adds it to the agent offline.
        click(&mut rt, "ctx-add-worktree");
        let wt = rt
            .state
            .context
            .worktrees
            .iter()
            .find(|w| !rt.state.context.session_worktrees.iter().any(|x| x.id == w.id))
            .map(|w| w.id.clone());
        if let Some(wt) = wt {
            click(&mut rt, &format!("ctx-add-wt-{wt}"));
            assert!(rt.state.context.session_worktrees.iter().any(|x| x.id == wt));
            assert!(rt.state.nav.popover.is_none());
        }
    }

    #[test]
    fn rail_lists_only_pinned_bots_and_pin_toggle_updates_it() {
        let mut rt = demo_rt(1280.0, 800.0);
        assert!(find_live(&rt, "rail-bot-btn-assistant").is_some());
        assert!(find_live(&rt, "rail-bot-btn-catwalk").is_some());
        assert!(
            find_live(&rt, "rail-bot-btn-workstation:sentinel").is_none(),
            "an unpinned bot stays off the rail"
        );
        rt.update(|s, _| s.set_bot_pinned("workstation:sentinel", true));
        settle(&mut rt);
        assert!(find_live(&rt, "rail-bot-btn-workstation:sentinel").is_some());
        rt.update(|s, _| s.set_bot_pinned("catwalk", false));
        settle(&mut rt);
        assert!(find_live(&rt, "rail-bot-btn-catwalk").is_none());
    }

    /// What `row-live-3` does as a page lands is what it does when none lands: at the very top,
    /// where the load row is in view, at rest and under a moving wheel, touchpad or finger.
    #[test]
    fn earlier_pages_land_above_without_moving_what_is_read() {
        use patterm_protocol::conversation::{Message, MessageKind, Role};
        use rune::{TouchPhase, WheelEvent};
        let scroller = "conv-transcript-scroll";
        for (width, input, cursor) in [
            (1280.0, "still", Some("c1")),
            (1280.0, "still", None),
            (1280.0, "wheel", Some("c1")),
            (1280.0, "touchpad", Some("c1")),
            (390.0, "still", None),
            (390.0, "drag", Some("c1")),
            (390.0, "fling", Some("c1")),
        ] {
            let mut runs: [Vec<f32>; 2] = Default::default();
            for (page, ys) in runs.iter_mut().enumerate() {
                let mut rt = demo_rt(width, 844.0);
                rt.update(|s, tx| {
                    s.attach_net(crate::net::NetClient::connect(
                        "http://127.0.0.1:9".into(),
                        std::sync::Arc::new(|_| {}),
                    ));
                    s.conn = crate::state::ConnState::Live;
                    // The thread starts with tool calls, and so does the page's end.
                    s.messages = (0..20)
                        .map(|i| crate::state::ChatRow {
                            id: format!("live-{i}"),
                            role: Role::Assistant,
                            kind: if i < 3 {
                                MessageKind::Tool
                            } else {
                                MessageKind::Text
                            },
                            text: "Some words to wrap. ".repeat(1 + i * 7 % 23),
                            ..Default::default()
                        })
                        .collect();
                    s.conversation.older.cursor = Some("c0".into());
                    s.toggle_row_expanded("grp-live-0");
                    tx.scroll_to_instant(scroller, 0.0, 0.0);
                });
                for _ in 0..30 {
                    rt.frame(1.0 / 60.0);
                }
                rt.update(|_, tx| tx.scroll_to_instant(scroller, 0.0, 0.0));
                for _ in 0..10 {
                    rt.frame(1.0 / 60.0);
                }
                // A failure moves nothing either, and waits to be retried.
                for failed in [true, false] {
                    let y = find_live(&rt, "row-live-3").unwrap().rect[1];
                    let pending =
                        rt.state.conversation.older.pending.clone().expect("a page was asked for");
                    if failed {
                        rt.update(|s, tx| {
                            s.on_net_event(
                                NetEvent::RpcReply {
                                    id: format!("older:{pending}"),
                                    ok: false,
                                    result: None,
                                    error: Some("Server busy".into()),
                                },
                                tx,
                            )
                        });
                        for _ in 0..20 {
                            rt.frame(1.0 / 60.0);
                        }
                        assert!((find_live(&rt, "row-live-3").unwrap().rect[1] - y).abs() <= 0.6);
                        assert!(rt.state.conversation.older.pending.is_none());
                        rt.update(|s, _| s.load_older_rows());
                        continue;
                    }
                    for f in 0..50 {
                        if f == 10 && page == 1 {
                            let messages: Vec<_> = (0..12)
                                .map(|i| {
                                    Message::new(
                                        format!("old-{i}"),
                                        Role::Assistant,
                                        if i < 9 {
                                            MessageKind::Text
                                        } else {
                                            MessageKind::Tool
                                        },
                                        "Earlier words. ".repeat(1 + i * 5 % 17),
                                    )
                                })
                                .collect();
                            rt.update(|s, tx| s.on_net_event(NetEvent::RpcReply {
                                id: format!("older:{pending}"), ok: true, error: None,
                                result: Some(serde_json::json!({ "messages": messages, "cursor": cursor })),
                            }, tx));
                        }
                        let (x, t) = (width * 0.6, 100.0 + f as f64 / 60.0);
                        let (step, last) = if input == "fling" {
                            (-14.0, 6)
                        } else {
                            (-5.0, 30)
                        };
                        let y = 500.0 + step * f.min(last) as f32;
                        match (input, f) {
                            ("wheel", 0 | 6 | 10 | 18) | ("touchpad", 0..30) => {
                                let mut e = WheelEvent::new(
                                    0.0,
                                    if input == "wheel" { -120.0 } else { -8.0 },
                                );
                                (e.x, e.y, e.notch, e.precise) =
                                    (x, 400.0, input == "wheel", input != "wheel");
                                e.ticks = e.notch.then_some(-1.0);
                                rt.wheel_event(e);
                            }
                            ("drag" | "fling", 0) => rt.touch(9, TouchPhase::Started, x, y, t),
                            ("drag" | "fling", f) if f < last => {
                                rt.touch(9, TouchPhase::Moved, x, y, t)
                            }
                            ("drag" | "fling", f) if f == last => {
                                rt.touch(9, TouchPhase::Ended, x, y, t)
                            }
                            _ => {}
                        }
                        rt.frame(1.0 / 60.0);
                        ys.push(find_live(&rt, "row-live-3").expect("the row being read").rect[1]);
                    }
                }
                if page == 1 {
                    assert!(
                        rt.state.expanded_rows.contains("grp-old-9"),
                        "the joined group keeps its fold"
                    );
                }
                // An image above the view that decodes late changes its row's height like this.
                if page == 1 && input == "still" {
                    let y = *ys.last().unwrap();
                    rt.update(|s, _| {
                        s.conversation.older.rows[2].text.push_str(&" More words.".repeat(80))
                    });
                    for _ in 0..20 {
                        rt.frame(1.0 / 60.0);
                    }
                    assert!((find_live(&rt, "row-live-3").unwrap().rect[1] - y).abs() <= 0.6);
                }
            }
            let [without, with] = runs;
            for (f, (a, b)) in without.iter().zip(&with).enumerate() {
                assert!(
                    (a - b).abs() <= 0.6,
                    "{input} at {width}, {cursor:?}, frame {f}: {b}, not {a}"
                );
            }
            if input != "still" {
                assert!(with[0] - with[49] > 100.0, "{input} scrolled: {with:?}");
            }
        }
    }

    /// A thread switch shows a saved tail, then the live window, then earlier pages. Its last
    /// reply stays where the first frame drew it.
    #[test]
    fn switching_threads_holds_the_end_from_preview_to_filled_thread() {
        use patterm_protocol::conversation::{Message, MessageKind, Role};
        let reply = "The last reply of this thread.";
        use patterm_protocol::conversation::DeliveryStatus;
        for (size, working) in [
            ((1280.0, 1304.0), false),
            ((1280.0, 1304.0), true),
            ((390.0, 844.0), false),
            ((390.0, 844.0), true),
        ] {
            let mut rt = demo_rt(size.0, size.1);
            let target = rt.state.active_session().expect("a session").clone();
            rt.update(|s, _| {
                for x in &mut s.sessions {
                    if x.id == target.id {
                        x.activity = if working { "working" } else { "idle" }.into();
                    }
                }
            });
            let other = rt
                .state
                .sessions
                .iter()
                .find(|s| s.id != target.id && s.process_id != target.process_id)
                .expect("another session")
                .id
                .clone();
            let mut snapshot = crate::state::conversation::ConversationUiState::demo_interactive()
                .snapshot
                .unwrap();
            (
                snapshot.permissions,
                snapshot.questions,
                snapshot.forms,
                snapshot.queue,
            ) = Default::default();
            // The composer keeps its height, so only the transcript can move the reply.
            (snapshot.tasks, snapshot.goal, snapshot.status_detail) = Default::default();
            snapshot.status = if working {
                DeliveryStatus::Working
            } else {
                DeliveryStatus::Idle
            };
            snapshot.messages = (0..5)
                .map(|i| {
                    Message::new(format!("tool-{i}"), Role::Assistant, MessageKind::Tool, "ok")
                })
                .chain([Message::new(
                    "reply",
                    Role::Assistant,
                    MessageKind::Text,
                    reply,
                )])
                .collect();
            snapshot.history_cursor = Some("c0".into());
            let conv = patterm_protocol::agents::AgentConversation {
                process_id: target.process_id.clone(),
                epoch: "live".into(),
                harness: "codex".into(),
                capabilities: None,
                placement: None,
                sandbox: None,
                snapshot,
            };
            rt.update(|s, _| {
                s.attach_net(crate::net::NetClient::connect(
                    "http://127.0.0.1:9".into(),
                    std::sync::Arc::new(|_| {}),
                ));
                s.conn = crate::state::ConnState::Live;
            });
            let saved = conv.clone();
            rt.update(move |s, _| s.apply_conversation(saved));
            rt.update(move |s, _| s.select_session(&other));
            settle(&mut rt);

            let id = target.id.clone();
            rt.update(move |s, _| s.select_session(&id));
            let end = |rt: &Runtime<AppState>| {
                let drawn: Vec<_> = rt
                    .elements()
                    .into_iter()
                    .filter(|e| {
                        !e.exiting
                            && e.text.as_ref().is_some_and(|t| t.contains("last reply of this"))
                    })
                    .collect();
                assert_eq!(drawn.len(), 1, "the reply is drawn once");
                assert_eq!(drawn[0].layer_opacity, 1.0, "the reply never fades");
                drawn[0].rect[1]
            };
            rt.frame(1.0 / 60.0);
            assert!(rt.state.messages.is_empty(), "the saved tail is on screen");
            let y = end(&rt);
            let view = find_live(&rt, "conv-transcript-scroll").unwrap().rect;
            assert!(
                view[1] + view[3] - y < 110.0,
                "the saved tail sits by the composer: {y} in {view:?}"
            );
            let hold = |rt: &mut Runtime<AppState>, what: &str| {
                for f in 0..40 {
                    rt.frame(1.0 / 60.0);
                    let moved = end(rt) - y;
                    assert!(
                        moved.abs() <= 0.6,
                        "{what}, frame {f}: reply moved {moved} px ({size:?}, working {working})"
                    );
                }
            };
            hold(&mut rt, "preview");
            let reply = serde_json::to_value(&conv).unwrap();
            let key = format!("conv:{}:{}", rt.state.conversation_read, target.process_id);
            rt.update(|s, tx| {
                s.on_net_event(
                    NetEvent::RpcReply {
                        id: key,
                        ok: true,
                        result: Some(reply),
                        error: None,
                    },
                    tx,
                )
            });
            assert_eq!(rt.state.messages.len(), 6, "the live window landed");
            hold(&mut rt, "live");
            // Short pages keep coming until the view is full, all without a scroll.
            let mut pages = 0;
            while let Some(pending) = rt.state.conversation.older.pending.clone() {
                pages += 1;
                assert!(pages < 60, "loading stops once the view is full");
                let messages = [0, 1].map(|i| {
                    Message::new(
                        format!("p{pages}-{i}"),
                        Role::Assistant,
                        MessageKind::Text,
                        "Earlier words. ".repeat(12),
                    )
                });
                rt.update(|s, tx| s.on_net_event(NetEvent::RpcReply {
                    id: format!("older:{pending}"), ok: true, error: None,
                    result: Some(serde_json::json!({ "messages": messages, "cursor": format!("c{pages}") })),
                }, tx));
                hold(&mut rt, "an earlier page");
            }
            assert!(pages >= 2, "{size:?} asked for {pages} pages");
            assert!(!rt.state.nav.transcript_far);
        }
    }

    /// A saved copy holds tool calls and timers as the live thread does. When the live window
    /// lands with more on both ends, what was on screen stays put and the rest grows in below.
    #[test]
    fn a_live_window_loads_in_below_its_saved_copy() {
        use patterm_protocol::conversation::{DeliveryStatus, Message, MessageKind, Role, Tool};
        let text = |id: &str, role, text: &str| Message::new(id, role, MessageKind::Text, text);
        let tool = |id: &str| Message {
            tool: Some(Tool::new("commandExecution")),
            ..Message::new(id, Role::Assistant, MessageKind::Tool, "ok")
        };
        let turns = |turns: std::ops::Range<usize>| -> Vec<Message> {
            turns
                .flat_map(|i| {
                    [
                        text(&format!("ask-{i}"), Role::User, "Please look at the next part."),
                        tool(&format!("run-{i}-a")),
                        tool(&format!("run-{i}-b")),
                        text(&format!("reply-{i}"), Role::Assistant, &"Some words. ".repeat(20)),
                    ]
                })
                .collect()
        };
        let all = turns(0..60);
        // One long turn, whose forty-row window starts inside the tool calls on screen.
        let mut long = vec![text("ask", Role::User, "Please look at all of it.")];
        long.extend((0..20).map(|i| tool(&format!("early-{i}"))));
        long.push(text("note", Role::Assistant, "Halfway there."));
        long.extend((0..30).map(|i| tool(&format!("late-{i}"))));
        // A thought that becomes a tool group while away.
        let mut thinking = turns(0..1);
        thinking.push(text("ask", Role::User, "And now?"));
        thinking.push(Message::new(
            "hmm",
            Role::Assistant,
            MessageKind::Reasoning,
            "Let me see.",
        ));
        thinking.push(tool("look"));
        let (wide, phone) = ((1280.0, 800.0), (390.0, 844.0));
        // The thread, the rows saved and then live, a saved row to follow and the newest row.
        for (what, size, all, saved, live, end, newest) in [
            (
                "nothing new",
                wide,
                &all,
                80..112,
                0..112,
                "row-reply-27",
                "row-reply-27",
            ),
            (
                "one turn",
                wide,
                &all,
                80..112,
                0..116,
                "row-reply-27",
                "row-reply-28",
            ),
            (
                "many turns",
                wide,
                &all,
                80..112,
                0..232,
                "row-reply-27",
                "row-reply-57",
            ),
            (
                "short copy",
                wide,
                &all,
                80..84,
                0..88,
                "row-reply-20",
                "row-reply-21",
            ),
            (
                "on a phone",
                phone,
                &all,
                80..112,
                0..116,
                "row-reply-27",
                "row-reply-28",
            ),
            (
                "away too long",
                wide,
                &all,
                80..112,
                116..232,
                "row-reply-27",
                "row-reply-57",
            ),
            ("window moved", wide, &long, 0..40, 10..50, "row-note", "grp-late-0"),
            ("thought", wide, &thinking, 0..6, 0..7, "row-ask", "grp-hmm"),
        ] {
            let mut rt = demo_rt(size.0, size.1);
            let target = rt.state.active_session().expect("a session").clone();
            let other = rt
                .state
                .sessions
                .iter()
                .find(|s| s.id != target.id && s.process_id != target.process_id)
                .expect("another session")
                .id
                .clone();
            let mut snapshot = crate::state::conversation::ConversationUiState::demo_interactive()
                .snapshot
                .unwrap();
            (
                snapshot.permissions,
                snapshot.questions,
                snapshot.forms,
                snapshot.queue,
            ) = Default::default();
            (snapshot.tasks, snapshot.goal, snapshot.status_detail) = Default::default();
            snapshot.status = DeliveryStatus::Idle;
            let window =
                |rows: std::ops::Range<usize>| patterm_protocol::agents::AgentConversation {
                    process_id: target.process_id.clone(),
                    epoch: "live".into(),
                    harness: "codex".into(),
                    capabilities: None,
                    snapshot: patterm_protocol::conversation::Snapshot {
                        history_cursor: (rows.start > 0).then(|| "earlier".into()),
                        messages: all[rows].to_vec(),
                        ..snapshot.clone()
                    },
                    placement: None,
                    sandbox: None,
                };
            rt.update(|s, _| {
                s.attach_net(crate::net::NetClient::connect(
                    "http://127.0.0.1:9".into(),
                    std::sync::Arc::new(|_| {}),
                ));
                s.conn = crate::state::ConnState::Live;
            });
            let saved = window(saved);
            rt.update(move |s, _| s.apply_conversation(saved));
            rt.update(move |s, _| s.select_session(&other));
            settle(&mut rt);
            let id = target.id.clone();
            rt.update(move |s, _| s.select_session(&id));
            rt.frame(1.0 / 60.0);
            assert!(rt.state.messages.is_empty(), "the saved copy is on screen");

            let view = find_live(&rt, "conv-transcript-scroll").unwrap().rect;
            let drawn = |rt: &Runtime<AppState>| -> std::collections::BTreeMap<String, f32> {
                rt.elements()
                    .into_iter()
                    .filter(|e| e.rect[1] + e.rect[3] > view[1])
                    .filter_map(|e| Some((e.key.clone()?, e)))
                    .filter(|(k, _)| k.starts_with("row-") || k.starts_with("grp-"))
                    .map(|(k, e)| {
                        assert!(!e.exiting, "{what}: {k} stays");
                        assert_eq!(e.layer_opacity, 1.0, "{what}: {k} never fades");
                        (k, e.rect[1])
                    })
                    .collect()
            };
            let before = drawn(&rt);
            assert!(before.contains_key(end), "{what}: {before:?}");
            assert!(
                before.keys().any(|k| k.starts_with("grp-")),
                "{what}: tool calls show: {before:?}"
            );
            let reply = serde_json::to_value(window(live)).unwrap();
            let key = format!("conv:{}:{}", rt.state.conversation_read, target.process_id);
            rt.update(|s, tx| {
                s.on_net_event(
                    NetEvent::RpcReply {
                        id: key,
                        ok: true,
                        result: Some(reply),
                        error: None,
                    },
                    tx,
                )
            });
            // Nothing to continue, so the live thread draws at once.
            if what == "away too long" {
                rt.frame(1.0 / 60.0);
                let y = drawn(&rt)[newest];
                for _ in 0..30 {
                    rt.frame(1.0 / 60.0);
                    assert!((drawn(&rt)[newest] - y).abs() <= 0.6, "it draws in place");
                }
                continue;
            }
            let mut ys = vec![before[end]];
            for f in 0..90 {
                rt.frame(1.0 / 60.0);
                let now = drawn(&rt);
                let Some(y) = now.get(end) else { break };
                let moved = y - before[end];
                for (key, was) in &before {
                    if was + moved > view[1] {
                        let y = now.get(key).unwrap_or_else(|| panic!("{what}: {key} went"));
                        assert!(
                            (y - was - moved).abs() <= 0.6,
                            "{what}: {key} keeps its place, frame {f}: {was} to {y}, {moved}"
                        );
                    }
                }
                ys.push(*y);
            }
            assert!(
                ys.windows(2).all(|y| y[1] <= y[0] + 0.6),
                "{what}: new rows only push it up: {ys:?}"
            );
            let moved = ys[0] - ys.last().unwrap();
            match what {
                "nothing new" => assert!(moved.abs() <= 0.6, "it holds: {ys:?}"),
                "one turn" | "on a phone" => assert!(
                    moved > 100.0 && ys.windows(2).all(|y| y[0] - y[1] < moved / 4.0),
                    "{what}: it glides in: {ys:?}"
                ),
                _ => {}
            }
            let bottom =
                find_live(&rt, newest).map(|e| e.rect[1] + e.rect[3]).expect("the newest row");
            assert!(
                (view[1] + view[3] - bottom).abs() < 60.0,
                "{what}: it ends at the bottom: {bottom}"
            );
            assert!(!rt.state.nav.transcript_far);
            if what == "window moved" {
                // The server's page replaces the saved copy's rows, gaps and all.
                let pending = rt.state.conversation.older.pending.clone().expect("a page asked");
                rt.update(|s, tx| {
                    s.conversation.older.rows.retain(|row| row.kind == MessageKind::Text);
                    let mut messages = all[..10].to_vec();
                    messages.iter_mut().skip(1).for_each(|m| m.text = "all of it".into());
                    s.on_net_event(
                        NetEvent::RpcReply {
                            id: format!("older:{pending}"),
                            ok: true,
                            error: None,
                            result: Some(serde_json::json!({ "messages": messages })),
                        },
                        tx,
                    )
                });
                let older = &rt.state.conversation.older.rows;
                assert!(older[1..].iter().all(|row| row.text == "all of it"));
                let ids = older.iter().chain(&rt.state.messages).map(|row| &row.id);
                assert!(ids.eq(all[..50].iter().map(|m| &m.id)), "in the server's order");
            }
        }
    }

    #[test]
    fn message_copy_stays_shown_under_the_pointer_and_copies_once() {
        use patterm_protocol::conversation::Role;
        let mut rt = demo_rt(1280.0, 800.0);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.update(|s, _| {
            s.messages = [("ask", Role::User), ("answer", Role::Assistant)]
                .map(|(id, role)| crate::state::ChatRow {
                    id: id.into(),
                    role,
                    text: format!("The {id}"),
                    created_at: Some("2026-01-01T10:00:00Z".into()),
                    ..Default::default()
                })
                .into();
        });
        settle(&mut rt);
        for id in ["ask", "answer"] {
            let copy = rt
                .elements()
                .into_iter()
                .filter_map(|e| e.key.filter(|k| k.contains(id) && k.ends_with("-copy")))
                .next()
                .unwrap_or_else(|| panic!("{id} copy"));
            let footer = copy.strip_suffix("-copy").unwrap();
            let shown = |rt: &Runtime<AppState>| find_live(rt, footer).expect("footer").opacity;
            let hover = |rt: &mut Runtime<AppState>, x: f32, y: f32| {
                rt.pointer_move(x, y);
                for _ in 0..30 {
                    rt.frame(1.0 / 60.0);
                }
            };
            hover(&mut rt, 5.0, 5.0);
            assert_eq!(shown(&rt), 0.0, "{id}: hidden until hovered");
            let [fx, fy, fw, fh] = find_live(&rt, footer).unwrap().rect;
            hover(&mut rt, fx + fw * 0.5, fy + fh * 0.5);
            assert_eq!(shown(&rt), 1.0, "{id}: shown over the message");
            let [x, y, w, h] = find_live(&rt, &copy).unwrap().rect;
            hover(&mut rt, x + w * 0.5, y + h * 0.5);
            assert_eq!(shown(&rt), 1.0, "{id}: shown over Copy");
            clipboard.set_text("before");
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
            assert_eq!(clipboard.text().unwrap().as_str(), format!("The {id}"));
            assert_eq!(shown(&rt), 1.0, "{id}: still shown after copying");
            hover(&mut rt, 5.0, 5.0);
            assert_eq!(shown(&rt), 0.0, "{id}: hidden again");
            for _ in 0..200 {
                send_key(&mut rt, Key::Tab);
                if find_live(&rt, &copy).unwrap().focused {
                    break;
                }
            }
            assert!(find_live(&rt, &copy).unwrap().focus_visible, "{id}: Tab reaches Copy");
            assert_eq!(shown(&rt), 1.0, "{id}: shown for keyboard focus");
        }

        // The Copy that floats over an open command behaves the same.
        rt.update(|s, _| {
            s.messages = vec![crate::state::ChatRow {
                id: "run".into(),
                kind: patterm_protocol::conversation::MessageKind::Tool,
                role: Role::Assistant,
                tool_command: Some("cargo test".into()),
                ..Default::default()
            }];
            for key in ["grp-run", "run"] {
                s.expanded_rows.insert(key.into());
            }
        });
        settle(&mut rt);
        let [x, y, w, h] = find_live(&rt, "copy-cmd-run").expect("command Copy").rect;
        rt.pointer_move(x - 40.0, y + h * 0.5);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(find_live(&rt, "copy-cmd-run").unwrap().opacity, 1.0);
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            find_live(&rt, "copy-cmd-run").unwrap().opacity,
            1.0,
            "shown under the pointer"
        );
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(clipboard.text().unwrap().as_str(), "cargo test");
    }

    #[test]
    fn transcript_shows_jump_to_end_once_scrolled_up() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| {
            for i in 0..80 {
                s.messages.push(crate::state::ChatRow {
                    id: format!("filler-{i}"),
                    text: format!("Filler message {i} with enough words to take a line."),
                    ..crate::state::ChatRow::default()
                });
            }
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "conv-jump-end").is_none(),
            "at the end, no jump button"
        );
        rt.update(|_, tx| tx.scroll_to_y("conv-transcript-scroll", 0.0));
        settle(&mut rt);
        assert!(rt.state.nav.transcript_far);
        click(&mut rt, "conv-jump-end");
        settle(&mut rt);
        assert!(
            find_live(&rt, "conv-jump-end").is_none(),
            "jumping to the end hides it"
        );
    }

    #[test]
    fn task_shelf_and_transcript_tool_groups_animate_smoothly_across_frames() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.conversation = ConversationUiState::demo_interactive();
        // Keep only the permission card + background tasks (like a real active turn) so
        // `conv-transcript` has headroom above the composer and the composer stays anchored.
        if let Some(snap) = state.conversation.snapshot.as_mut() {
            snap.questions.clear();
            snap.forms.clear();
            snap.queue.clear();
        }
        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        // A long thread pins the final row to the moving viewport edge.
        rt.update(|s, _| {
            for i in 0..40 {
                s.messages.push(crate::state::ChatRow {
                    id: format!("shelf-{i}"),
                    text: format!("Conversation line {i}"),
                    ..crate::state::ChatRow::default()
                });
            }
        });
        settle(&mut rt);

        // 1. Background tasks shelf glides open upwards (multi-frame height progression) and
        // glides closed, with its header bar staying anchored flush above the composer on every
        // frame (never clipped behind the composer or jumping in 1 frame), and cards above it
        // gliding smoothly in lockstep.
        let box_closed =
            find_live(&rt, "conv-task-shelf-box").expect("task shelf box mounted").target;
        let closed_h = box_closed[3];
        let cards_closed_y =
            find_live(&rt, "conv-cards").expect("cards above shelf mounted").target[1];
        let composer_top =
            find_live(&rt, "conv-composer-card").expect("composer card mounted").target[1];
        let hdr = find_live(&rt, "conv-tasks-hdr").expect("task shelf header");
        let [hx, hy, hw, hh] = hdr.target;
        rt.pointer_move(hx + hw * 0.5, hy + hh * 0.5);
        rt.pointer_down(hx + hw * 0.5, hy + hh * 0.5);
        rt.pointer_up(hx + hw * 0.5, hy + hh * 0.5);
        let mut open_frames = Vec::new();
        let mut cards_open_ys = Vec::new();
        let last_y = find_live(&rt, "row-shelf-39").expect("last message").rect[1];
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
            let b = find_live(&rt, "conv-task-shelf-box").expect("shelf box animating open");
            let clip = find_live(&rt, "conv-tasks-clip").expect("task list clip animating open");
            let h = find_live(&rt, "conv-tasks-hdr").expect("shelf header visible while opening");
            let comp = find_live(&rt, "conv-composer-card").expect("composer while opening");
            let cards = find_live(&rt, "conv-cards").expect("cards while opening");
            let bottom = b.rect[1] + b.rect[3];
            assert!(
                clip.rect[1] + clip.rect[3] <= h.rect[1] + 0.5,
                "task list clip {:?} bled into header {:?}",
                clip.rect,
                h.rect
            );
            assert!(
                (comp.rect[1] - composer_top).abs() <= 0.5,
                "composer top {} moved from {composer_top} while opening",
                comp.rect[1]
            );
            assert!(
                (bottom - comp.rect[1]).abs() <= 0.5,
                "shelf bottom {bottom} drifted from composer top {} while opening: box={:?}",
                comp.rect[1],
                b.rect
            );
            assert!(
                (h.rect[1] - hy).abs() <= 0.5,
                "shelf header y {} jumped from anchored y {hy} while opening",
                h.rect[1]
            );
            let message = find_live(&rt, "row-shelf-39").expect("last message");
            let lift = b.rect[3] - closed_h;
            assert!(
                (last_y - message.rect[1] - lift).abs() <= 1.0,
                "during open the last row moved {} while the shelf grew by {lift}",
                last_y - message.rect[1]
            );
            open_frames.push((b.rect[1], b.rect[3], b.target[3]));
            cards_open_ys.push((cards.rect[1], cards.target[1]));
        }
        let open_target = open_frames.last().unwrap().2;
        assert!(
            open_target > closed_h + 20.0,
            "opened shelf target {open_target} must exceed closed {closed_h}"
        );
        assert!(
            open_frames.iter().any(|&(_, cur, tgt)| cur > closed_h + 2.0 && cur < tgt - 2.0),
            "task shelf must glide through intermediate heights when opening, got {open_frames:?}"
        );
        assert!(
            cards_open_ys
                .iter()
                .any(|&(cur, tgt)| cur < cards_closed_y - 2.0 && cur > tgt + 2.0),
            "cards above shelf must glide smoothly upward (not 1-frame snap), got {cards_open_ys:?}"
        );
        settle(&mut rt);

        let hdr = find_live(&rt, "conv-tasks-hdr").expect("task shelf header open");
        let [hx, hy, hw, hh] = hdr.target;
        rt.pointer_move(hx + hw * 0.5, hy + hh * 0.5);
        rt.pointer_down(hx + hw * 0.5, hy + hh * 0.5);
        rt.pointer_up(hx + hw * 0.5, hy + hh * 0.5);
        let mut close_frames = Vec::new();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
            let b = find_live(&rt, "conv-task-shelf-box").expect("shelf box animating closed");
            let clip = find_live(&rt, "conv-tasks-clip").expect("task list clip animating closed");
            let h = find_live(&rt, "conv-tasks-hdr").expect("shelf header visible while closing");
            let comp = find_live(&rt, "conv-composer-card").expect("composer while closing");
            let bottom = b.rect[1] + b.rect[3];
            assert!(
                clip.rect[1] + clip.rect[3] <= h.rect[1] + 0.5,
                "task list clip {:?} bled into header {:?} while closing",
                clip.rect,
                h.rect
            );
            assert!(
                (bottom - comp.rect[1]).abs() <= 0.5,
                "shelf bottom {bottom} drifted from composer top {} while closing: box={:?}",
                comp.rect[1],
                b.rect
            );
            assert!(
                (h.rect[1] - hy).abs() <= 0.5,
                "shelf header y {} jumped from anchored y {hy} while closing",
                h.rect[1]
            );
            let message = find_live(&rt, "row-shelf-39").expect("last message");
            let lift = b.rect[3] - closed_h;
            assert!(
                (last_y - message.rect[1] - lift).abs() <= 1.0,
                "during close the last row moved {} while the shelf grew by {lift}",
                last_y - message.rect[1]
            );
            close_frames.push((b.rect[1], b.rect[3]));
        }
        assert!(
            close_frames
                .iter()
                .any(|&(_, cur)| cur > closed_h + 2.0 && cur < open_target - 2.0),
            "task shelf must glide through intermediate heights when closing, got {close_frames:?}"
        );

        // Goal chip must never overlap the working status label in the composer toolbar.
        if let (Some(goal), Some(working)) =
            (find_live(&rt, "conv-goal-chip"), find_live(&rt, "conv-working-label"))
        {
            assert!(
                goal.target[0] + goal.target[2] <= working.target[0] + 0.5,
                "goal chip {:?} overlapped working label {:?}",
                goal.target,
                working.target
            );
        }

        // On a phone without a permission card, the shelf sits directly below the thread.
        let mut phone = AppState::demo();
        phone.mobile_screen = MobileScreen::Detail;
        phone.tab = Tab::Conversation;
        phone.messages = rt.state.messages.clone();
        phone.conversation = ConversationUiState::demo_interactive();
        let snap = phone.conversation.snapshot.as_mut().unwrap();
        snap.permissions.clear();
        snap.questions.clear();
        snap.forms.clear();
        snap.queue.clear();
        let mut rt = Runtime::new(phone, super::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        for pinned in [true, false] {
            if !pinned {
                rt.update(|_, tx| tx.scroll_to_y("conv-transcript-scroll", 0.0));
                for _ in 0..60 {
                    rt.frame(1.0 / 60.0);
                }
                assert!(rt.state.nav.transcript_far);
            }
            let key = if pinned {
                "row-shelf-39"
            } else {
                "row-shelf-0"
            };
            let y = find_live(&rt, key).unwrap().rect[1];
            let top = find_live(&rt, "conv-task-shelf-box").unwrap().rect[1];
            let [x, h, w, height] = find_live(&rt, "conv-tasks-hdr").unwrap().rect;
            rt.pointer_down(x + w * 0.5, h + height * 0.5);
            rt.pointer_up(x + w * 0.5, h + height * 0.5);
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
                let dy = find_live(&rt, "conv-task-shelf-box").unwrap().rect[1] - top;
                let row = find_live(&rt, key).unwrap().rect[1];
                let expected = if pinned { y + dy } else { y };
                assert!((row - expected).abs() <= 1.0, "phone row {row}, expected {expected}");
            }
            assert_eq!(rt.state.conversation.task_shelf_open, pinned);
        }

        // 2. Transcript tool group glides open & closed across frames (not a 1-frame snap).
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        let grp_closed = find_live(&rt, "grp-m2").expect("tool group mounted").target[3];
        let gh = find_live(&rt, "hdr-grp-m2").expect("tool group header");
        let [gx, gy, gw, gh_h] = gh.target;
        rt.pointer_move(gx + gw * 0.5, gy + gh_h * 0.5);
        rt.pointer_down(gx + gw * 0.5, gy + gh_h * 0.5);
        rt.pointer_up(gx + gw * 0.5, gy + gh_h * 0.5);
        let mut grp_heights = Vec::new();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
            let g = find_live(&rt, "grp-m2").expect("tool group animating");
            grp_heights.push((g.rect[3], g.target[3]));
        }
        let grp_open_target = grp_heights.last().unwrap().1;
        assert!(
            grp_open_target > grp_closed + 20.0,
            "expanded tool group target {grp_open_target} must exceed closed {grp_closed}"
        );
        assert!(
            grp_heights.iter().any(|&(cur, tgt)| cur > grp_closed + 2.0 && cur < tgt - 2.0),
            "transcript tool group must glide through intermediate heights when opening, got {grp_heights:?}"
        );
    }

    // ── Wave 1A: shell, workspace card and sidebar parity ─────────────────

    #[test]
    fn workspace_card_has_rounded_clip_and_hairline_over_its_content() {
        let c = crate::ds::c();
        for (vw, vh, tab) in [
            (1280.0, 800.0, Tab::Conversation),
            (1280.0, 800.0, Tab::Terminal),
            (1280.0, 800.0, Tab::Settings),
        ] {
            let mut rt = demo_rt(vw, vh);
            rt.update(|s, _| s.open_tab(tab));
            settle(&mut rt);
            let card = find_live(&rt, "workspace-card").expect("workspace card");
            assert!(card.clips, "{tab:?}: the card clips its content");
            assert!(
                (card.radius - crate::ds::r::XL).abs() < 0.01,
                "{tab:?}: radius {}",
                card.radius
            );
            let border = find_live(&rt, "workspace-card-border").expect("hairline overlay");
            assert_eq!(border.border_color, Some(c.border_shell), "{tab:?}: hairline colour");
            for i in 0..4 {
                assert!(
                    (border.target[i] - card.target[i]).abs() < 0.5,
                    "{tab:?}: overlay covers the card"
                );
            }
            // The overlay comes after the content, so it paints over it.
            let elements = rt.elements();
            let index = |key: &str| {
                elements.iter().position(|e| e.key.as_deref() == Some(key) && !e.exiting)
            };
            let content =
                index("workspace-content").or_else(|| index("settings-page")).unwrap_or(0);
            assert!(
                index("workspace-card-border").unwrap() > content,
                "{tab:?}: hairline over content"
            );

            if tab == Tab::Settings {
                // `mx-1.5 mb-1.5`.
                assert!(
                    (card.target[0] - 6.0).abs() < 0.5,
                    "standalone inset {:?}",
                    card.target
                );
                assert!((card.target[0] + card.target[2] - (vw - 6.0)).abs() < 0.5);
                assert!((card.target[1] + card.target[3] - (vh - 6.0)).abs() < 0.5);
            }
        }
    }

    #[test]
    fn workspace_card_pixels_show_rounded_corner_and_hairline_edge() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| s.open_tab(Tab::Terminal));
        settle(&mut rt);
        let pixels = rt
            .capture_subtree_pixels("workspace-card")
            .expect("the CPU rasteriser draws the terminal card");
        let (w, h, rgba) = pixels.to_rgba().expect("rgba");
        let at = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        // The corner lies outside the 12px rounding: nothing of the card is drawn there, so the
        // frame behind shows through.
        assert!(at(0, 0)[3] < 8, "corner pixel is clipped: {:?}", at(0, 0));
        assert!(
            at(w - 1, h - 1)[3] < 8,
            "bottom corner clipped: {:?}",
            at(w - 1, h - 1)
        );
        // The top edge's middle is the hairline over the surface: lighter than one row inside.
        let edge = at(w / 2, 0);
        let inside = at(w / 2, 3);
        assert!(edge[3] > 200, "edge is drawn: {edge:?}");
        assert!(
            edge[0] > inside[0] && edge[1] > inside[1],
            "hairline {edge:?} shows over the surface {inside:?}"
        );
    }

    #[test]
    fn phone_conversation_cards_clip_all_four_corners() {
        let mut rt = demo_rt(390.0, 844.0);
        for tab in [Tab::Conversation, Tab::NewConversation] {
            rt.update(|s, _| {
                s.drawer_open = false;
                s.mobile_screen = MobileScreen::Detail;
                s.shell.mobile_section = MobileSection::Threads;
                s.tab = tab;
            });
            settle(&mut rt);
            let pixels = rt.capture_subtree_pixels("workspace-card").expect("phone card");
            let (w, h, rgba) = pixels.to_rgba().expect("rgba");
            let alpha = |x: u32, y: u32| rgba[((y * w + x) * 4 + 3) as usize];
            for y in [0, h - 1] {
                assert!(alpha(0, y) < 8 && alpha(w - 1, y) < 8, "{tab:?} corners at {y}");
                assert!(alpha(w / 2, y) > 200, "{tab:?} edge at {y}");
            }
        }
    }

    #[test]
    fn sidebar_has_left_divider_and_vue_insets() {
        let c = crate::ds::c();
        let rt = demo_rt(1280.0, 800.0);
        let rail = find_live(&rt, "mode-rail").expect("rail");
        let panel = find_live(&rt, "sidebar-panel").expect("sidebar");
        assert!((panel.target[0] - (rail.target[0] + rail.target[2])).abs() < 0.5);
        assert_eq!(
            panel.border_color,
            Some(c.border_shell),
            "left hairline beside the rail"
        );
        // `py-2 pl-2 pr-1.5`.
        let header = find_live(&rt, "sb-proj-header").expect("project header");
        assert!(
            (header.target[0] - (panel.target[0] + 8.0)).abs() < 1.5,
            "pl-2: {:?}",
            header.target
        );
        assert!(
            (header.target[1] - (panel.target[1] + 8.0)).abs() < 0.5,
            "pt-2: {:?}",
            header.target
        );
        let right = header.target[0] + header.target[2];
        assert!(
            (right - (panel.target[0] + panel.target[2] - 6.0)).abs() < 0.5,
            "pr-1.5: {right}"
        );
        // `SidebarList.vue:39` `px-0.5` on the list.
        let list = find_live(&rt, "sb-sessions").expect("agents list");
        let first = find_live(&rt, "sb-family-sess_rune_spike").expect("first family");
        assert!((first.target[0] - (list.target[0] + 2.0)).abs() < 0.5, "list px-0.5");
        assert!((first.target[2] - (list.target[2] - 4.0)).abs() < 0.5);
        // Footer: `px-1 pt-2`, `text-[13.5px]` Terminals label.
        let footer = find_live(&rt, "sb-footer").expect("footer");
        let toggle = find_live(&rt, "sb-terminals").expect("terminals toggle");
        assert!((toggle.target[0] - (footer.target[0] + 4.0)).abs() < 0.5);
        let label = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("Terminals") && !e.exiting)
            .expect("Terminals label");
        assert_eq!(label.text_style.as_ref().map(|t| t.size), Some(13.5));
    }

    #[test]
    fn subagent_families_fold_idle_members_and_expand_on_click() {
        let mut rt = demo_rt(1280.0, 800.0);
        let set = |rt: &mut Runtime<AppState>, id: &'static str, activity: &'static str| {
            rt.update(move |s, _| {
                let sess = s.sessions.iter_mut().find(|x| x.id == id).unwrap();
                sess.activity = activity.into();
                sess.asking = None;
                sess.close_request = None;
            });
            settle(rt);
        };
        set(&mut rt, "sess_review", "idle");
        set(&mut rt, "sess_snap", "idle");
        assert!(find_live(&rt, "sess-sess_rune_spike").is_some());
        for kid in ["sess-sess_review", "sess-sess_snap"] {
            assert!(find_live(&rt, kid).is_none(), "{kid} folds away while idle");
        }
        let label = |rt: &Runtime<AppState>| {
            find_live(rt, "sess-fam-sess_rune_spike").and_then(|e| e.label)
        };
        assert_eq!(label(&rt).as_deref(), Some("Show 2 idle subagents"));

        click(&mut rt, "sess-fam-sess_rune_spike");
        for kid in ["sess-sess_review", "sess-sess_snap"] {
            assert!(find_live(&rt, kid).is_some(), "{kid} shows once opened");
        }
        assert_eq!(label(&rt).as_deref(), Some("Hide 2 idle subagents"));
        click(&mut rt, "sess-fam-sess_rune_spike");
        assert!(find_live(&rt, "sess-sess_review").is_none(), "folds again");

        // One at work, waiting or failed keeps its row in a folded family.
        for activity in ["working", "question", "error"] {
            set(&mut rt, "sess_review", activity);
            assert!(
                find_live(&rt, "sess-sess_review").is_some(),
                "{activity} stays in view"
            );
            assert!(find_live(&rt, "sess-sess_snap").is_none());
            assert_eq!(label(&rt).as_deref(), Some("Show 1 idle subagent"));
        }
        // With none idle there is nothing to fold.
        set(&mut rt, "sess_snap", "working");
        assert!(label(&rt).is_none());
        // The open thread keeps its row even when idle.
        set(&mut rt, "sess_review", "idle");
        set(&mut rt, "sess_snap", "idle");
        rt.update(|s, _| s.select_session("sess_snap"));
        settle(&mut rt);
        assert!(
            find_live(&rt, "sess-sess_snap").is_some()
                && find_live(&rt, "sess-sess_review").is_none()
        );
        assert_eq!(label(&rt).as_deref(), Some("Show 1 idle subagent"));
    }

    #[test]
    fn status_ring_is_16px_with_thin_ring_and_the_idle_count_sits_on_its_own_line() {
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| {
            for sess in s.sessions.iter_mut().filter(|x| {
                x.id == "sess_rune_spike" || x.parent_id.as_deref() == Some("sess_rune_spike")
            }) {
                sess.activity = "idle".into();
                sess.asking = None;
                sess.close_request = None;
            }
        });
        settle(&mut rt);
        let elements = rt.elements();
        let status_ix = elements
            .iter()
            .position(|e| {
                e.key.as_deref() == Some("sess-lead-status-sess_rune_spike") && !e.exiting
            })
            .expect("status ring");
        let status = &elements[status_ix];
        assert!((status.target[2] - 16.0).abs() < 0.01 && (status.target[3] - 16.0).abs() < 0.01);
        let ring = elements
            .iter()
            .find(|e| e.parent == Some(status_ix) && e.border_color.is_some())
            .expect("idle ring");
        assert!((ring.target[2] - 14.0).abs() < 0.01, "14px ring: {:?}", ring.target);
        assert_eq!(super::components::chips::IDLE_RING_STROKE, 1.25);
        let title = find_live(&rt, "sess-title-sess_rune_spike").expect("title");
        let toggle = find_live(&rt, "sess-fam-sess_rune_spike").expect("toggle");
        assert!(
            toggle.target[1] >= title.target[1] + title.target[3] - 0.5,
            "below the title"
        );
        assert!(elements.iter().any(|e| e.text.as_deref() == Some("2 idle")));
    }

    #[test]
    fn native_figures_render_in_transcript_by_token_and_send_answers() {
        use crate::state::types::{ChatRow, FigureCreate, FigureSource};
        use patterm_protocol::conversation::{MessageKind, Role};
        let script = r#"
const ui = require("@rune/ui");
const patterm = require("patterm");
let booted = false;
module.exports = {
  render() {
    if (!booted) {
      booted = true;
      patterm.answer("boot", { label: "Auto", value: "auto" });
    }
    return ui.col({ key: "figure-root", pad: 8, gap: 6 }, [
      ui.text("Native figure body", { key: "native-text", color: "text" }),
      ui.row(
        {
          key: "native-pick",
          role: "button",
          px: 8,
          py: 4,
          onPress() { patterm.answer("pick", { label: "Yes", value: "yes" }); },
        },
        ["Pick Yes"]
      ),
      ui.row(
        { key: "native-fake-confirm", role: "button", px: 8, py: 4 },
        ["Send answer"]
      ),
    ]);
  },
};
"#;
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.composer = TextEdit::new("keep this draft");
        state.messages = vec![
            ChatRow {
                id: "fig_tool".into(),
                role: Role::Assistant,
                kind: MessageKind::Tool,
                title: Some("Render figure".into()),
                text: String::new(),
                figure: Some(FigureCreate {
                    id: "fig_demo".into(),
                    title: "Native choice".into(),
                    source: FigureSource::Script {
                        script: script.into(),
                    },
                    height: None,
                    sha256: Some("f".repeat(64)),
                }),
                ..ChatRow::default()
            },
            ChatRow {
                id: "fig_reply".into(),
                role: Role::Assistant,
                kind: MessageKind::Text,
                text: "Here is the choice:\n\n[patterm_figure:fig_demo]\n\nPick one.".into(),
                ..ChatRow::default()
            },
        ];
        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(
            find_live(&rt, "figure-fig_demo-0").is_some(),
            "native figure card renders at its [patterm_figure:id] token"
        );
        assert!(find_live(&rt, "figure-fig_demo-0:title").is_some());
        assert!(find_live(&rt, "native-pick").is_some(), "figure script rendered");

        // An unsolicited answer on load is staged for explicit host
        // confirmation, never sent on its own.
        rt.update(|s, tx| {
            s.poll(0.1, tx);
        });
        settle(&mut rt);
        assert!(
            rt.state.messages.iter().all(|row| row.role != Role::User),
            "a script's on-load answer must not send a prompt"
        );
        assert_eq!(
            find_live(&rt, "figure-fig_demo-0:answer-confirm:text")
                .and_then(|el| el.text)
                .as_deref(),
            Some("Answer to boot: Auto (auto)"),
            "host confirmation shows the exact plain text"
        );
        click(&mut rt, "native-fake-confirm");
        assert!(
            rt.state.messages.iter().all(|row| row.role != Role::User),
            "a script-rendered button cannot send the staged answer"
        );
        click(&mut rt, "figure-fig_demo-0:answer-confirm:cancel");
        settle(&mut rt);
        assert!(find_live(&rt, "figure-fig_demo-0:answer-confirm").is_none());
        assert!(rt.state.messages.iter().all(|row| row.role != Role::User));

        click(&mut rt, "native-pick");
        rt.update(|s, tx| {
            s.poll(0.1, tx);
        });
        settle(&mut rt);
        assert!(
            rt.state.messages.iter().all(|row| row.role != Role::User),
            "a figure click stages an answer for confirmation"
        );
        assert_eq!(
            find_live(&rt, "figure-fig_demo-0:answer-confirm:text")
                .and_then(|el| el.text)
                .as_deref(),
            Some("Answer to pick: Yes (yes)")
        );
        click(&mut rt, "figure-fig_demo-0:answer-confirm:send");
        settle(&mut rt);
        let answer = rt
            .state
            .messages
            .iter()
            .rev()
            .find(|row| row.role == Role::User)
            .map(|row| row.text.as_str());
        assert_eq!(answer, Some("Answer to pick: Yes (yes)"));
        assert_eq!(rt.state.composer.text, "keep this draft");
        assert!(find_live(&rt, "figure-fig_demo-0:answer-confirm").is_none());

        click(&mut rt, "figure-fig_demo-0:source-toggle");
        settle(&mut rt);
        assert!(find_live(&rt, "figure-fig_demo-0:source-view").is_some());

        // An HTML figure from an older conversation is never run; a quiet
        // note stands where the reply put it.
        rt.update(|s, _| {
            s.messages = vec![
                ChatRow {
                    id: "html_tool".into(),
                    role: Role::Assistant,
                    kind: MessageKind::Tool,
                    title: Some("Render figure".into()),
                    tool_name: Some("mcp__patterm__html_render".into()),
                    tool_target: Some("patterm: html_render".into()),
                    tool_family: Some(patterm_protocol::tool_family::ToolFamily::Mcp),
                    text: serde_json::json!({
                        "ok": true,
                        "ref": "[patterm_figure:html_1]",
                        "sha256": "a".repeat(64),
                    })
                    .to_string(),
                    ..ChatRow::default()
                },
                ChatRow {
                    id: "html_reply".into(),
                    role: Role::Assistant,
                    kind: MessageKind::Text,
                    text: "Here it is:\n\n[patterm_figure:html_1]".into(),
                    ..ChatRow::default()
                },
            ];
            s.messages[0].html_figure_id = Some("html_1".into());
            s.figures.reset();
        });
        settle(&mut rt);
        assert_eq!(
            find_live(&rt, "figure-html_1-0").and_then(|el| el.text).as_deref(),
            Some(crate::views::figures::HTML_FIGURE_NOTE)
        );
        assert!(
            find_live(&rt, "html_tool:canvas").is_none(),
            "HTML is never drawn in Rune"
        );
    }

    #[test]
    fn mcp_app_figures_render_automatically_and_by_token_without_duplicating() {
        use crate::state::types::{ChatRow, FigureKind, FigureStoredRef};
        use patterm_protocol::conversation::{MessageKind, Role};

        let sha = "a".repeat(64);
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:8787".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = crate::state::ConnState::Live;
        state.messages = vec![
            ChatRow {
                id: "exec_app".into(),
                role: Role::Assistant,
                kind: MessageKind::Tool,
                title: Some("Run tools".into()),
                tool_target: Some("charts: show_chart".into()),
                execute_figures: vec![FigureStoredRef {
                    id: "app_rev".into(),
                    sha256: sha.clone(),
                    kind: FigureKind::McpApp,
                }],
                ..ChatRow::default()
            },
            ChatRow {
                id: "reply_auto".into(),
                role: Role::Assistant,
                kind: MessageKind::Text,
                text: "Revenue is up 12% this week.".into(),
                ..ChatRow::default()
            },
        ];

        let mut rt = Runtime::new(state, super::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(
            find_live(&rt, "mcp-app-app_rev").is_some(),
            "unplaced MCP App figure renders automatically below its tool group"
        );

        // Deliver the stored MCP App payload and verify native summary card + Source toggle.
        rt.update(|s, _| {
            s.figures_on_reply(
                "figure:1:1",
                true,
                Some(serde_json::json!({
                    "sha256": sha,
                    "serverId": "srv_charts",
                    "serverName": "charts",
                    "toolName": "show_chart",
                    "toolDescription": "Interactive revenue chart",
                    "title": "charts: show_chart",
                    "resourceUri": "ui://charts/revenue",
                    "toolInput": { "range": "7d" },
                    "toolResult": { "content": [{ "type": "text", "text": "Revenue up 12%" }] },
                    "html": "<!doctype html><html><body><h1>Revenue</h1></body></html>",
                    "csp": {},
                    "permissions": {},
                    "prefersBorder": true,
                    "createdAt": "2026-12-30T00:00:00Z"
                })),
                None,
            );
        });
        settle(&mut rt);
        let card = find_live(&rt, "mcp-app-app_rev:native-summary").expect("native summary card");
        assert!(card.rect[2] > 0.0 && card.rect[3] > 0.0);
        assert!(card.rect[0] >= 0.0 && card.rect[0] + card.rect[2] <= 1280.0);

        // Placing `[patterm_figure:app_rev]` moves the card inline under the
        // reply with the same stable `mcp-app-app_rev` key and suppresses any
        // automatic duplicate.
        let auto_y = card.rect[1];
        rt.update(|s, _| {
            s.messages[1].text = "Here is the chart:\n\n[patterm_figure:app_rev]".into();
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "reply-figures-reply_auto").is_some(),
            "explicit token renders reply figure container"
        );
        let placed_card =
            find_live(&rt, "mcp-app-app_rev:native-summary").expect("placed MCP App card");
        assert!(
            placed_card.rect[1] > auto_y,
            "placed MCP App moved below the reply text without duplicating"
        );

        // Mobile viewport bounds check (`390x844`).
        let mut mobile_rt =
            Runtime::new(rt.state, super::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut mobile_rt);
        let mobile_card =
            find_live(&mobile_rt, "mcp-app-app_rev:native-summary").expect("mobile card");
        assert!(mobile_card.rect[0] >= 0.0 && mobile_card.rect[0] + mobile_card.rect[2] <= 390.0);
    }

    #[test]
    fn project_logo_carries_status_bar_for_waiting_and_working() {
        let mut rt = demo_rt(1280.0, 800.0);
        // The demo project has an agent waiting on the user.
        let bar = find_live(&rt, "sb-proj-status-waiting").expect("amber waiting bar");
        let logo = find_live(&rt, "sb-proj-logo").expect("logo");
        assert!((bar.target[3] - 2.0).abs() < 0.01, "2px bar");
        assert!((bar.target[2] - logo.target[2]).abs() < 0.5, "as wide as the logo");
        assert!(
            (bar.target[1] - (logo.target[1] + logo.target[3] + 3.0)).abs() < 0.5,
            "5px below its top edge"
        );
        assert_eq!(bar.fill, crate::ds::c().warning);

        rt.update(|s, _| {
            for sess in s.sessions.iter_mut() {
                sess.asking = None;
                sess.close_request = None;
                if sess.activity.awaits_input()
                    || sess.activity == crate::activity::AgentActivity::Error
                {
                    sess.activity = "idle".into();
                }
            }
        });
        settle(&mut rt);
        assert!(find_live(&rt, "sb-proj-status-waiting").is_none());
        assert!(find_live(&rt, "sb-proj-status-working").is_some(), "working track");

        rt.update(|s, _| {
            for sess in s.sessions.iter_mut() {
                sess.activity = "idle".into();
            }
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "sb-proj-status-working").is_none(),
            "an idle project has no bar"
        );
    }

    #[test]
    fn auto_mode_settings_and_conversation_surfaces_render_and_reset_cleanly() {
        use patterm_protocol::auto_permissions::AutoPermissionMode;
        use patterm_protocol::conversation::{AutoApprovedEntry, DeliveryStatus, Permission};

        // Desktop + phone Settings > Agents > Auto mode
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = demo_rt(vw, vh);
            let clipboard = rune::clipboard::memory();
            rt.use_clipboard(&clipboard);
            rt.update(|s, _| {
                s.tab = Tab::Settings;
                s.settings.section = crate::SettingsSection::AutoMode;
                s.settings.mobile_list_open = false;
            });
            settle(&mut rt);

            let selector =
                find_live(&rt, "settings-auto-mode-selector").expect("mode selector renders");
            assert_within_width(&selector, vw, "settings-auto-mode-selector");
            let test_btn =
                find_live(&rt, "settings-auto-mode-test").expect("test connection button renders");
            assert_within_width(&test_btn, vw, "settings-auto-mode-test");
            let export_btn =
                find_live(&rt, "settings-auto-mode-export").expect("export button renders");
            assert_within_width(&export_btn, vw, "settings-auto-mode-export");

            // Offline test connection and JSONL export work.
            rt.update(|s, _| s.settings_auto_mode_test());
            settle(&mut rt);
            assert!(
                find_live(&rt, "settings-auto-mode-test-result").is_some(),
                "connection test result renders"
            );
            let mut exported = None;
            rt.update(|s, tx| {
                if let Some(lines) = s.settings_auto_mode_export_jsonl() {
                    tx.copy(lines.clone());
                    exported = Some(lines);
                }
            });
            settle(&mut rt);
            let copied = clipboard.text().unwrap_or_default();
            assert!(
                exported.is_some()
                    && copied.contains("auto_demo_1")
                    && copied.contains("auto_demo_2"),
                "JSONL export copies demo decisions"
            );
        }

        // Live constructor starts with zero demo Auto mode data.
        let mut live = AppState::live();
        assert_eq!(live.settings.auto_mode.view.settings.mode, AutoPermissionMode::Off);
        assert!(live.settings.auto_mode.decisions.is_empty());
        assert!(!live.settings.auto_mode.view.has_stored_key);
        // Demo -> live reset clears every Auto mode demo fixture.
        *live.settings = crate::state::settings::SettingsUiState::demo();
        assert!(!live.settings.auto_mode.decisions.is_empty());
        live.settings.reset_for_live();
        assert!(live.settings.auto_mode.decisions.is_empty());
        assert_eq!(live.settings.auto_mode.view.settings.mode, AutoPermissionMode::Off);

        // Conversation Auto pill, reviewing indicator, escalated reason, and collapsible strip.
        let mut rt = demo_rt(1280.0, 800.0);
        rt.update(|s, _| {
            s.tab = Tab::Conversation;
            s.conversation = crate::state::conversation::ConversationUiState::demo_interactive();
            let snap = s.conversation.snapshot.as_mut().expect("demo snapshot");
            snap.auto_managed = Some(true);
            snap.auto_reviewing = Some(true);
            snap.permissions.clear();
            snap.status = DeliveryStatus::Working;
            snap.auto_approved = vec![AutoApprovedEntry {
                request_id: "req_auto_1".into(),
                action: "Read crates/patterm-server/src/app.rs".into(),
                reason: "Workspace file read".into(),
                at: "2026-12-24T19:00:00Z".into(),
            }];
        });
        settle(&mut rt);
        assert!(find_live(&rt, "conv-auto-pill").is_some(), "Auto pill renders");
        assert!(
            find_live(&rt, "conv-auto-reviewing").is_some(),
            "Reviewing permission… indicator renders while evaluating"
        );
        assert!(
            find_live(&rt, "conv-auto-approved").is_some(),
            "Auto-approved strip renders"
        );
        assert!(
            find_live(&rt, "conv-auto-approved-list").is_none(),
            "Auto-approved list starts collapsed"
        );
        click(&mut rt, "conv-auto-approved-toggle");
        assert!(
            find_live(&rt, "conv-auto-approved-list").is_some(),
            "Clicking strip expands auto-approved rows"
        );

        // Escalated permission card shows reason and respects hidden Always allow.
        rt.update(|s, _| {
            if let Some(snap) = s.conversation.snapshot.as_mut() {
                snap.auto_reviewing = Some(false);
                snap.status = DeliveryStatus::Permission;
                snap.permissions = vec![Permission {
                    id: "perm_esc_1".into(),
                    action: "git push origin main".into(),
                    tool_kind: Some("execute".into()),
                    resources: Vec::new(),
                    once: Some(true),
                    always: Some(false),
                    always_label: None,
                    once_label: None,
                    reject_label: None,
                    detail: None,
                    command: Some("git push origin main".into()),
                    cwd: None,
                    patch: None,
                    plan: None,
                    feedback: Some(false),
                    auto_reason: Some("Git push, hard reset, or force clean command".into()),
                }];
            }
        });
        settle(&mut rt);
        assert!(
            find_live(&rt, "perm-auto-reason").is_some(),
            "Escalated card displays Auto mode reason"
        );
    }
}
