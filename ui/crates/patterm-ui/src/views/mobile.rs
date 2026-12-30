//! Mobile F5 shell: bottom navigation with Threads, Bots, Projects and the Library, the
//! Threads list as the sidebar's family tree grouped by day, and the bot slot the bot chat
//! wave plugs into.

use patterm_protocol::context::{ScratchpadStatus, TodoStatus};
use patterm_protocol::conversation::Task;
use patterm_protocol::notifications::NotificationUrgency;
use rune::{
    Color, Cx, El, Key, KeyEvent, ScrollSpec, TextStyle, Tx, col, el, icon, row, spacer, text,
};
use rune_kit::Kit;

use crate::activity::AgentActivity;
use crate::components;
use crate::components::status::WashSide;
use crate::ds::{self, icons, r, sz, ty};
use crate::motion;
use crate::state::context::ProjectPageKind;
use crate::state::onboarding::GetStartedPlacement;
use crate::state::palette::ListGroup;
use crate::state::routines::AutomationStatus;
use crate::state::settings::SettingsSection;
use crate::state::shell::{MobileSection, row_activity, session_attention, session_waiting};
use crate::state::types::{native_task_activity, native_task_attention, native_task_working};
use crate::state::{AppState, MobileScreen, ProjectEntry, SessionEntry, Tab};
use crate::views::get_started::{get_started, pointed_at};
use crate::views::notifications;
use crate::views::project_logo::{self, ProjectAgentState};
use patterm_protocol::projects::ProjectKind;

use super::{bots, context_sidebar, workspace_card};

pub(super) fn connection_status(s: &AppState) -> El {
    let c = ds::c();
    let offline = s.conn == crate::state::ConnState::Disconnected;
    let status = if s.workbench_retrying() {
        "Workspace unavailable · Retrying…"
    } else if offline {
        "Offline · Retrying…"
    } else if s.startup.projects.is_empty() {
        "Connecting…"
    } else {
        "Last saved · Updating…"
    };
    let mut bar = row()
        .key("connection-status")
        .transition(rune::Transition::opacity())
        .transition_motion(motion::backdrop_enter(), motion::backdrop_exit())
        .enter_in_instant()
        .w_full()
        .h(42.0)
        .center_y()
        .px(16.0)
        .gap(8.0)
        .fill(c.frame)
        .child(
            text(status)
                .role("status")
                .font(ty::body())
                .color(c.primary)
                .truncate()
                .grow(1.0),
        );
    if offline {
        bar = bar.child(
            el().key("offline-about")
                .role("button")
                .focusable(true)
                .w(76.0)
                .h(42.0)
                .center()
                .on_press(|st: &mut AppState| st.startup.licences = !st.startup.licences)
                .child(
                    text(if s.startup.licences {
                        "Close"
                    } else {
                        "Licences"
                    })
                    .color(c.primary),
                ),
        );
    }
    bar
}

/// A saved summary is presentation only. Never hydrate the interactive workbench from disk.
pub(super) fn startup(s: &AppState, k: &Kit) -> El {
    let c = ds::c();
    let mut root = col()
        .key("phone-startup")
        .instant_changes()
        .w_full()
        .h_full()
        .fill(c.frame)
        .child(connection_status(s));
    if s.startup.licences {
        return root.child(super::settings::offline_licences(s, k));
    }
    if let Some(thread) = &s.startup.opened {
        let back = el()
            .key("startup-back")
            .role("button")
            .focusable(true)
            .w(54.0)
            .h(44.0)
            .center()
            .on_press(|st: &mut AppState| st.startup.close_saved())
            .child(text("Back").color(c.primary));
        let mut body = col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(12.0)
            .padding(16.0)
            .scroll(ScrollSpec::default())
            .child(text("Saved preview · Read only").font(ty::caption()).color(c.text_muted));
        if s.startup.excerpt.is_empty() {
            body = body.child(text("Waiting for the conversation…").color(c.text_muted));
        }
        for (user, line) in &s.startup.excerpt {
            body = body
                .child(
                    text(if *user { "You" } else { "Assistant" })
                        .font(ty::caption())
                        .color(c.text_muted),
                )
                .child(text(line.clone()).w_full().font(ty::body()).color(c.primary).wrap());
        }
        return root.child(phone_card(
            "startup-detail",
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(phone_page_header(&thread.title, Some(back)))
                .child(body),
        ));
    }
    let saved = &s.startup.threads;
    let mut list = col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default());
    if s.startup.projects.is_empty() && saved.is_empty() {
        for width in [138.0, 102.0, 164.0, 116.0] {
            list = list.child(
                row()
                    .h(56.0)
                    .px(16.0)
                    .gap(12.0)
                    .center_y()
                    .child(el().w(32.0).h(32.0).radius(r::MD).fill(c.border_subtle))
                    .child(el().w(width).h(12.0).radius(r::MD).fill(c.border_subtle)),
            );
        }
    }
    if saved.is_empty() {
        for (i, (name, count)) in s.startup.projects.iter().enumerate() {
            let label = if *count == 1 {
                "1 thread".to_owned()
            } else {
                format!("{count} threads")
            };
            list = list.child(
                row()
                    .key(format!("startup-project-{i}"))
                    .w_full()
                    .h(56.0)
                    .px(16.0)
                    .gap(12.0)
                    .center_y()
                    .child(icon(&icons::FOLDERS, 20.0).color(c.text_muted))
                    .child(text(name.clone()).grow(1.0).min_w(0.0).truncate().color(c.primary))
                    .child(text(label).font(ty::caption()).color(c.text_muted)),
            );
        }
    } else {
        // Taps select only saved data until a live workbench validates the identity.
        list = list.child(
            row().key("startup-saved-note").w_full().h(32.0).px(16.0).center_y().child(
                text("Saved on this device · Read only")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            ),
        );
        for (i, thread) in saved.iter().enumerate() {
            let item = thread.clone();
            list = list.child(
                row()
                    .key(format!("startup-thread-{i}"))
                    .role("button")
                    .focusable(true)
                    .on_press(move |st: &mut AppState| st.startup.open_saved(&item))
                    .w_full()
                    .min_h(56.0)
                    .px(16.0)
                    .py(10.0)
                    .gap(12.0)
                    .center_y()
                    .child(icon(&icons::MESSAGES_SQUARE, 20.0).color(c.text_muted))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(thread.project.clone())
                                    .font(ty::caption())
                                    .color(c.text_muted)
                                    .w_full()
                                    .min_w(0.0)
                                    .truncate(),
                            )
                            .child(
                                text(thread.title.clone())
                                    .font(TextStyle::new(15.0, 400.0).lh(20.0))
                                    .color(c.primary)
                                    .w_full()
                                    .min_w(0.0)
                                    .truncate(),
                            ),
                    ),
            );
        }
    }
    let title = if saved.is_empty() {
        "Projects"
    } else {
        "Saved recent conversations"
    };
    root = root.child(phone_card(
        "startup-projects",
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(phone_page_header(title, None))
            .child(list),
    ));
    if cfg!(target_os = "android") && s.conn == crate::state::ConnState::Disconnected {
        root = root.child(
            text("Use Back to choose a server")
                .font(ty::caption())
                .color(c.text_muted)
                .padding(12.0),
        );
    }
    root
}

/// Keep the key stable across refreshes and session changes within a page.
/// Depth orders push/pop, tab order directs lateral moves between root pages.
fn page(s: &AppState, content: El) -> El {
    let (key, position) = match s.shell.mobile_section {
        MobileSection::Bots => ("Bots".into(), (0, 1)),
        _ if s.mobile_screen == MobileScreen::Detail => match s.tab {
            Tab::Settings if !s.settings.mobile_list_open => {
                (format!("Settings-{:?}", s.settings.section), (3, 0))
            }
            Tab::ProjectPages => (format!("Project-{:?}", s.context.page), (2, 0)),
            tab => (format!("{tab:?}"), (2, 0)),
        },
        MobileSection::Threads if !s.nav.sidebar.all_agents && s.active_project().is_some() => {
            ("ProjectThreads".into(), (1, 2))
        }
        MobileSection::Threads => ("Threads".into(), (0, 0)),
        MobileSection::Projects => ("Projects".into(), (0, 2)),
        MobileSection::Context => ("Library".into(), (0, 3)),
        MobileSection::Terminals => ("Terminals".into(), (1, 3)),
        MobileSection::Diff => ("Diff".into(), (2, 0)),
    };
    let previous = s.shell.mobile_position.replace(Some(position)).unwrap_or(position);
    motion::phone_page(
        col()
            .key(format!("mobile-page-{key}"))
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .fill(ds::c().frame)
            .child(content.instant_changes()),
        position < previous,
        position.0 == 0 && previous.0 == 0,
    )
}

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let safe = cx.safe_area();
    let bottom_pad = safe[2].max(cx.keyboard_inset());
    let tabs_shown = phone_tabs_shown(s);

    let content = if s.shell.mobile_section == MobileSection::Bots {
        bots_section(s, k, cx)
    } else if s.mobile_screen == MobileScreen::Detail {
        col()
            .key("mobile-detail-wrap")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .px(6.0)
            .pt(6.0)
            .pb(if tabs_shown { 0.0 } else { 6.0 })
            .child(workspace_card(s, k, cx, true, layer))
    } else {
        match s.shell.mobile_section {
            MobileSection::Threads => threads_section(s, k, layer),
            MobileSection::Bots => bots_section(s, k, cx),
            MobileSection::Projects => projects_section(s, k),
            MobileSection::Terminals => terminals_section(s),
            MobileSection::Diff => col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .padding(6.0)
                .child(workspace_card(s, k, cx, true, layer)),
            MobileSection::Context => context_section(s),
        }
    };

    // Preview only a real pop back to Threads. Keep menus, editors, search and
    // control drawers on their normal Escape paths. The preview cannot take input.
    let progress = s.shell.back_progress;
    let peek = progress > 0.0
        && !cx.is_reduced_motion()
        && !cx.system_reduced_motion()
        && s.mobile_screen == MobileScreen::Detail
        && s.shell.mobile_section == MobileSection::Threads
        && matches!(s.tab, Tab::Conversation | Tab::Terminal | Tab::NewConversation)
        && cx.keyboard_inset() <= safe[2]
        && !overlay_open(s)
        && !s.conversation.drawer.open
        && s.conversation.task_open.is_none()
        && !s.terminal.ui.search.open
        && layer.is_empty()
        && s.active_mention_query().is_none()
        && s.active_slash_query().is_none();
    let mut front = page(s, content);
    if peek {
        let distance = cx.window_size().0 * 0.42 * progress;
        front = front.offset(distance, 0.0).offset_motion(rune::Anim::INSTANT);
    }
    let mut root = col()
        .key("root-mobile")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .instant_changes()
        // Edge-to-edge: the background reaches the screen edges while the shell sits inside
        // the system bars, display cutouts and (via the bar's own padding) the keyboard.
        .pt(safe[0])
        .pr(safe[1])
        .pb(if tabs_shown { 0.0 } else { bottom_pad })
        .pl(safe[3])
        .child(
            col()
                .key("mobile-content")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .clip_soft(0.0)
                .children(peek.then(|| {
                    col()
                        .key("android-back-preview")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .inert()
                        .a11y_hidden()
                        .instant_changes()
                        .child(threads_section(s, k, &mut Vec::new()))
                        .children((!tabs_shown).then(|| bottom_nav(s, bottom_pad)))
                }))
                .child(front),
        )
        .children(tabs_shown.then(|| bottom_nav(s, bottom_pad)));

    if cfg!(target_os = "android") {
        root = android_back(root, cx.keyboard_inset() > 0.0);
    }
    if s.project_menu_open {
        root = root.child(project_sheet(s, bottom_pad));
    }
    if s.shell.bot_picker_open {
        root = root.child(bot_picker_sheet(s, bottom_pad));
    }
    if s.shell.notification_tray_open {
        root = root.child(notification_sheet(s, bottom_pad));
    }
    if s.context.mobile_sheet_open {
        root = root.child(context_sidebar::mobile_sheet(s, k, bottom_pad));
    }
    if s.nav.sidebar.view_options_open {
        root = root.child(super::sidebar::view_options_sheet(s, bottom_pad));
    }
    if let Some(sheet) = super::sidebar::sidebar_menu_sheet(s, bottom_pad) {
        root = root.child(sheet);
    }
    root
}

fn android_back(root: El, keyboard_visible: bool) -> El {
    // Rune skips ancestor on_key handlers for text fields. Its key layer runs after
    // editor shortcuts and Escape surfaces, but before the default focus-only blur.
    root.on_key(handle_back).key_layer(move |s: &mut AppState, ev, tx| {
        // Android can hide the keyboard without blurring the field. Once hidden, let
        // the next Back navigate. Non-editor focus already went through on_key.
        let defer = if tx.text_focused() {
            keyboard_visible
        } else {
            tx.focused().is_some()
        };
        if defer {
            return false;
        }
        let handled = handle_back(s, ev, tx);
        if handled && tx.text_focused() {
            tx.blur();
        }
        handled
    })
}

/// Android's system Back arrives as `Key::Escape` (Rune routes it through the page). On a phone
/// it walks out of the shell the way the in-app Back buttons do: home leaves a detail page,
/// a project's thread list returns to Projects, and the Library's Terminals return to the
/// Library. Sheets, menus and dialogs close through the window keymap, which runs after this
/// element handler.
fn handle_back(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || ev.mods.ctrl || ev.mods.alt || ev.mods.cmd || ev.mods.logo {
        return false;
    }
    // A row drawer closes on Back before navigation sees it.
    if s.shell.sidebar_menu.is_some() {
        tx.instant();
        s.close_sidebar_menu();
        return true;
    }
    // These close on the same Escape in `app_on_key`, after this handler declines.
    if overlay_open(s) {
        return false;
    }
    // In-page surfaces that Escape closes from their own key handlers, for when nothing on the
    // page holds focus: the control drawer, a task drawer, terminal find and a bot's work log.
    if s.tab == Tab::Conversation && s.conversation.drawer.open {
        tx.instant();
        s.drawer_escape();
        return true;
    }
    if s.tab == Tab::Conversation && s.conversation.task_open.is_some() {
        tx.instant();
        s.task_drawer_back();
        return true;
    }
    if s.tab == Tab::Terminal && s.terminal.ui.search.open {
        tx.instant();
        s.terminal.toggle_search(false);
        return true;
    }
    if s.tab == Tab::Bots && s.bots.work_log_open {
        tx.instant();
        s.close_bot_work_log();
        return true;
    }
    if s.mobile_screen == MobileScreen::Detail
        && s.tab == Tab::Settings
        && !s.settings.mobile_list_open
    {
        tx.animated();
        s.settings.mobile_list_open = true;
        return true;
    }
    // Settings, Usage and Routines leave through `app_on_key`, which returns to the workbench
    // tab they opened from (or the Library when they came from it).
    if s.tab.is_standalone() {
        return false;
    }
    if s.mobile_screen == MobileScreen::Detail {
        tx.animated();
        s.open_mobile_home();
        return true;
    }
    // A project opened from Projects lists its own agents; its header Back returns to Projects.
    if s.shell.mobile_section == MobileSection::Threads
        && !s.nav.sidebar.all_agents
        && s.active_project().is_some()
    {
        tx.animated();
        s.open_mobile_section(MobileSection::Projects);
        return true;
    }
    // The Library's Terminals page has a Back to the Library.
    if s.shell.mobile_section == MobileSection::Terminals {
        tx.animated();
        s.open_mobile_section(MobileSection::Context);
        return true;
    }
    false
}

/// Surfaces the phone shell draws above the page that Escape dismisses through Rune's Escape
/// surfaces or the window keymap (`app_on_key`). Back must not navigate behind one of them.
fn overlay_open(s: &AppState) -> bool {
    s.has_blocking_modal()
        || s.shell.sidebar_menu.is_some()
        || s.project_menu_open
        || s.shell.bot_picker_open
        || (s.attach_menu_open && s.composer_takes_attachments())
        || s.shell.notification_tray_open
        || s.context.mobile_sheet_open
        || s.nav.agent_menu_open
        || s.nav.popover.is_some()
        || s.media_viewer(s.active_agent_process_id()).is_some()
        || s.nav.palette.open
        || s.nav.sidebar.view_options_open
        || s.bots.menu_open
        || s.gallery.selected.is_some()
}

/// Keep navigation in place when opening an agent or composing a new conversation.
pub(crate) fn phone_tabs_shown(s: &AppState) -> bool {
    if s.mobile_screen != MobileScreen::Detail || s.shell.mobile_section == MobileSection::Bots {
        return true;
    }
    !matches!(
        s.tab,
        Tab::Terminal
            | Tab::Diff
            | Tab::Figure
            | Tab::Settings
            | Tab::Usage
            | Tab::Sandboxes
            | Tab::Routines
            | Tab::Feed
    )
}

/// `PHONE_ACTION` in `SidebarList.vue` / `ProjectsPage.vue`: a 44×44 `rounded-lg` ghost header
/// action, transparent at rest, its 19px icon `text-muted-foreground` unless `strong` (the
/// section's own `+`, which Vue draws in `text-foreground`).
fn phone_action(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    strong: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    components::touch_icon_button(
        key,
        label,
        icon(glyph, 19.0).color(if strong { c.primary } else { c.text_muted }),
    )
    .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
        tx.instant();
        on_press(st);
    })
}

/// `NotificationTray` with `trigger-class="h-11 w-11 rounded-lg"`: the same full 44×44 tap
/// target as Search and `+` beside it (Vue's mobile tray branch drops that class and draws a
/// 28px bell; Rune keeps the three equal). The badge keeps the rail bell's `14px` pill.
fn phone_bell(s: &AppState) -> El {
    let c = ds::c();
    let count = s.shell.unread_total();
    let open = s.shell.notification_tray_open;
    let high = s.shell.highest_urgency() == Some(NotificationUrgency::High);
    let label = if count > 0 {
        format!("Notifications, {count} unread")
    } else {
        "Notifications".to_owned()
    };
    let glyph = icon(&icons::BELL, 19.0).color(if open { c.primary } else { c.text_muted });
    components::touch_icon_button("rail-bell", label, glyph)
        .checked(open)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.shell.notification_tray_open = !st.shell.notification_tray_open;
        })
        .children((count > 0).then(|| {
            crate::motion::badge(row().key("rail-bell-badge"))
                .pin(None, Some(7.0), Some(6.0), None)
                .h(14.0)
                .min_w(14.0)
                .px(3.0)
                .radius(r::FULL)
                .center()
                .fill(if high { c.amber_badge } else { c.primary })
                .child(
                    text(if count > 99 {
                        "99+".to_owned()
                    } else {
                        count.to_string()
                    })
                    .font(ty::badge_9())
                    .color(c.surface)
                    .single_line(),
                )
        }))
}

/// The phone list's controls (`SidebarList.vue:43-58`, `ProjectsPage.vue:31-39`): one `px-1`
/// row that scrolls with the list. An optional Back, the list's `15px` semibold title, then
/// Search, Bell and the section's `+`, all 44×44.
/// With `options`, the title is the list's view options menu (`SidebarViewOptions.vue`).
fn phone_list_header(
    s: &AppState,
    title: &str,
    back: Option<El>,
    new: El,
    options: Option<El>,
) -> El {
    let c = ds::c();
    let has_back = back.is_some();
    let heading = match options {
        Some(menu) => menu.ml(if has_back { 4.0 } else { 2.0 }).shrink().min_w(0.0),
        None => text(title.to_owned())
            .font(ty::sidebar_title())
            .color(c.primary)
            .pl(if has_back { 8.0 } else { 10.0 })
            .shrink()
            .min_w(0.0)
            .truncate(),
    };
    row()
        .key("mobile-section-header")
        .w_full()
        .min_w(0.0)
        .px(4.0)
        .center_y()
        .children(back)
        .child(heading)
        .children(has_back.then(|| {
            phone_action(
                "mobile-project-actions",
                &icons::MORE,
                "Project actions",
                false,
                |st| st.project_menu_open = true,
            )
        }))
        .child(spacer())
        .child(phone_action(
            "mobile-search",
            &icons::SEARCH,
            "Search or jump to",
            false,
            |st| st.open_palette(),
        ))
        .child(phone_bell(s))
        .child(new)
}

/// `PhonePageHeader.vue`: a `h-12` page header, its `15px` medium title, and Back only when the
/// page sits under another (the Library is a tab's own page, so it has neither Back nor actions).
fn phone_page_header(title: &str, back: Option<El>) -> El {
    let c = ds::c();
    let has_back = back.is_some();
    row()
        .key("mobile-page-header")
        .w_full()
        .h(48.0)
        .pl(if has_back { 4.0 } else { 16.0 })
        .pr(12.0)
        .gap(2.0)
        .center_y()
        .children(back)
        .child(
            text(title.to_owned())
                .font(TextStyle::new(15.0, 500.0).lh(20.0))
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

/// Vue `WorkbenchLayout.vue:45`: a phone list sits in a `bg-background` card
/// (`mx-1.5 mt-1.5 rounded-xl border-t white/5`).
fn phone_card(key: &'static str, body: El) -> El {
    let c = ds::c();
    col().key(key).grow(1.0).min_w(0.0).min_h(0.0).w_full().px(6.0).pt(6.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .radius(r::XL)
            .clip_soft(0.0)
            .fill(c.surface)
            .border_sides([1.0, 0.0, 0.0, 0.0], c.tool_section)
            .child(body),
    )
}

// ── Threads: the sidebar's family tree on a phone ─────────────────────────

/// `countInRing`: a subagent count sits inside the status ring unless a mark holds it.
fn count_in_ring(activity: AgentActivity) -> bool {
    !activity.is_mark()
}

fn children_of<'a>(scope: &[&'a SessionEntry], parent: &str) -> Vec<&'a SessionEntry> {
    scope
        .iter()
        .copied()
        .filter(|sess| sess.parent_id.as_deref() == Some(parent))
        .collect()
}

fn descendants<'a>(scope: &[&'a SessionEntry], parent: &str) -> Vec<&'a SessionEntry> {
    let mut out = Vec::new();
    for child in children_of(scope, parent) {
        out.push(child);
        out.extend(descendants(scope, &child.id));
    }
    out
}

/// `subagentPulse`: the most pressing prompt or failure among the subagents below.
fn subagent_pulse(below: &[&SessionEntry]) -> Option<AgentActivity> {
    let acts: Vec<AgentActivity> = below.iter().map(|x| row_activity(x)).collect();
    [
        AgentActivity::Permission,
        AgentActivity::Question,
        AgentActivity::Error,
    ]
    .into_iter()
    .find(|want| acts.contains(want))
}

fn native_fold_id(session_id: &str, task_id: &str) -> String {
    format!("native:{session_id}:{task_id}")
}

/// The native children of one session row and its managed descendants.
fn family_native_tasks<'a>(scope: &[&'a SessionEntry], sess: &'a SessionEntry) -> Vec<&'a Task> {
    let mut tasks: Vec<&Task> = sess.native_tasks().collect();
    for kid in descendants(scope, &sess.id) {
        tasks.extend(kid.native_tasks());
    }
    tasks
}

fn native_pulse(tasks: &[&Task]) -> Option<AgentActivity> {
    tasks
        .iter()
        .any(|task| native_task_attention(task))
        .then_some(AgentActivity::Error)
}

/// `subagentCountClass`: amber for a waiting subagent, red for a failed one, else muted.
fn subagent_count_color(pulse: Option<AgentActivity>) -> Color {
    let c = ds::c();
    match pulse {
        Some(AgentActivity::Permission | AgentActivity::Question) => c.warning,
        Some(AgentActivity::Error) => c.danger,
        _ => c.text_muted,
    }
}

/// Families start folded, as `SidebarFamily.vue` does; `folded_families` holds the opened ones.
fn family_open(s: &AppState, id: &str) -> bool {
    s.nav.sidebar.folded_families.contains(id)
}

/// `familyUrgency` / `nodeUrgency`: open, the agent's own unread; folded, `high` while anyone
/// below needs the user, else the most urgent unread in the family.
fn row_urgency(
    s: &AppState,
    sess: &SessionEntry,
    below: &[&SessionEntry],
    native_below: &[&Task],
    folded: bool,
) -> Option<NotificationUrgency> {
    if !folded {
        return s.unread_urgency(&sess.process_id);
    }
    if session_attention(sess)
        || below.iter().any(|x| session_attention(x))
        || native_below.iter().any(|x| native_task_attention(x))
    {
        return Some(NotificationUrgency::High);
    }
    std::iter::once(sess)
        .chain(below.iter().copied())
        .filter_map(|x| s.unread_urgency(&x.process_id))
        .max()
}

/// `RowStatus.vue`: the status ring, with the subagent count inside it (`RingCount.vue`).
fn row_status(
    activity: AgentActivity,
    count: usize,
    in_ring: bool,
    color: Color,
    key: String,
) -> El {
    let ring = components::status_dot(activity).key(key.clone());
    if count > 0 && in_ring {
        ring.child(components::chips::ring_count(count, color).key(format!("{key}-count")))
    } else {
        ring
    }
}

/// `MemberCount.vue` toggle (`h-5 rounded px-1`, tinted by the subagents' state): the `10px`
/// count and its small chevron side by side on one line, so a 56px phone row never squeezes
/// them into a column. The chevron flips while the members show; `bare` drops the count when
/// the status ring already holds it.
fn member_toggle(id: &str, members: usize, folded: bool, bare: bool, color: Color) -> El {
    let c = ds::c();
    let label = if members == 1 {
        "1 subagent".to_owned()
    } else {
        format!("{members} subagents")
    };
    let toggle_id = id.to_owned();
    row()
        .key(format!("m-fam-{id}"))
        .role("button")
        .label(format!("{} {label}", if folded { "Show" } else { "Hide" }))
        .checked(!folded)
        .h(20.0)
        .px(4.0)
        .gap(4.0)
        .radius(r::BASE)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.chip_hover)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.toggle_family(&toggle_id);
        })
        .children((!bare).then(|| {
            text(members.to_string())
                .key(format!("m-fam-count-{id}"))
                .font(TextStyle::new(10.0, 500.0).lh(10.0))
                .color(color)
                .single_line()
        }))
        .child(
            icon(
                if folded {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_UP
                },
                8.0,
            )
            .key(format!("m-fam-chevron-{id}"))
            .color(color),
        )
}

/// The unread dot's `20×20` slot at the end of the first line (`UnreadDot.vue`, 6px).
fn unread_slot(id: &str, urgency: Option<NotificationUrgency>) -> El {
    row().key(format!("m-thread-trail-{id}")).w(20.0).h(20.0).center().children(
        components::status::urgency_dot(urgency)
            .map(|dot| dot.key(format!("m-thread-unread-{id}"))),
    )
}

/// `SidebarFamily.vue` on a phone (`styles.css` `[data-phone-list]`: `py-3`, `15.5px`): the
/// root agent's compact line, a second line only for what a waiting agent asks or a snooze
/// reminder. The status ring (with the subagent count inside it) always holds the status
/// column; in Threads the project's `15px` logo sits in its own slot beside the title, so it
/// never paints over a working comet. The member toggle opens the family below.
fn family_row(s: &AppState, scope: &[&SessionEntry], sess: &SessionEntry, all: bool) -> El {
    let c = ds::c();
    let folded = !family_open(s, &sess.id);
    let below = descendants(scope, &sess.id);
    let native_below = family_native_tasks(scope, sess);
    let members = below.len() + native_below.len();
    let own = row_activity(sess);
    let pulse = subagent_pulse(&below).or_else(|| native_pulse(&native_below));
    let working = own.is_working()
        || below.iter().any(|x| row_activity(x).is_working())
        || native_below.iter().any(|x| native_task_working(x));
    let in_ring = count_in_ring(own);
    let project = all.then(|| s.projects.iter().find(|p| p.id == sess.project_id)).flatten();
    let waiting = session_waiting(sess);
    let second_line = sess.asking.clone().or_else(|| {
        sess.snooze.as_ref().and_then(|z| z.reminder.clone()).filter(|r| !r.is_empty())
    });
    let parent_host = if all {
        project.and_then(|p| p.host.clone())
    } else {
        s.active_project().and_then(|p| p.host.clone())
    };

    let leading = row_status(
        if in_ring && working {
            AgentActivity::Working
        } else {
            own
        },
        members,
        in_ring,
        subagent_count_color(pulse),
        format!("m-thread-status-{}", sess.id),
    );

    let first_line = row()
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .gap(6.0)
        .center_y()
        .children(project.map(|p| {
            row()
                .key(format!("m-thread-logo-{}", sess.id))
                .w(15.0)
                .h(15.0)
                .center()
                .child(project_logo::project_logo(s, p, 15.0))
        }))
        .child(
            text(sess.title.clone())
                .key(format!("m-thread-title-{}", sess.id))
                .font(TextStyle::new(15.5, 400.0).lh(20.0))
                .color(c.text_soft)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(super::sandboxes::sidebar_badge(sess))
        .children(
            sess.status_label
                .as_ref()
                .map(|label| components::status_label_pill(&label.name, label.color, true)),
        )
        .children(
            sess.host
                .as_deref()
                .filter(|h| Some(*h) != parent_host.as_deref())
                .map(components::host_badge),
        )
        .child(spacer())
        .children(sess.is_snoozed().then(components::snooze_indicator))
        .children((members > 0).then(|| {
            member_toggle(&sess.id, members, folded, in_ring, subagent_count_color(pulse))
        }))
        .child(unread_slot(
            &sess.id,
            row_urgency(s, sess, &below, &native_below, folded),
        ));

    let id = sess.id.clone();
    let menu_id = sess.id.clone();
    let row_el =
        row()
            .key(format!("m-thread-{}", sess.id))
            .role("button")
            .label(sess.title.clone())
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .min_h(sz::TOUCH_MIN_H)
            .pl(8.0)
            .pr(6.0)
            .py(12.0)
            .gap(10.0)
            .radius(r::TAB)
            .items_start()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.50))
            .press_fill(c.row_active)
            .on_secondary_press_local(move |st: &mut AppState, ev, _| {
                // A stationary touch hold opens the row drawer; Rune cancels the tap.
                st.open_sidebar_session_menu(&menu_id, ev.window(), true);
            })
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.animated();
                st.select_session(&id);
            })
            .children(
                components::status::tab_wash(own, WashSide::Start)
                    .or_else(|| pulse.and_then(|p| components::status::tab_wash(p, WashSide::End))),
            )
            .child(row().w(16.0).h(20.0).center().child(leading))
            .child(col().grow(1.0).min_w(0.0).gap(2.0).child(first_line).children(
                second_line.map(|line| {
                    text(line)
                        .font(TextStyle::new(13.5, 400.0).lh(20.0))
                        .color(if waiting {
                            c.primary.alpha(0.75)
                        } else {
                            c.text_muted
                        })
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                }),
            ));

    let mut block = col().key(format!("m-family-{}", sess.id)).w_full().child(row_el);
    if !folded {
        block = block.children(member_tree(s, scope, sess, 1));
    }
    crate::motion::apply_accordion(block)
}

/// `SidebarNode.vue` + `.sidebar-tree`: the members below `parent` hang off a 1px `white/8%`
/// line (`ml-4 pl-1`) with a 9px stub into each row, indented up to `MAX_INDENT_DEPTH` (5).
/// Phone member rows are `48px` tall, so the stub meets the middle of the row.
fn member_tree(
    s: &AppState,
    scope: &[&SessionEntry],
    parent: &SessionEntry,
    depth: usize,
) -> Option<El> {
    const MAX_INDENT_DEPTH: usize = 5;
    const STUB_Y: f32 = PHONE_MEMBER_H / 2.0;
    let c = ds::c();
    let kids = children_of(scope, &parent.id);
    let natives = parent.native_root_tasks();
    let total = kids.len() + natives.len();
    if total == 0 {
        return None;
    }
    let indent = depth <= MAX_INDENT_DEPTH;
    let last = total - 1;
    let managed = kids.len();
    let mut members: Vec<El> = Vec::with_capacity(total);
    for (i, kid) in kids.into_iter().enumerate() {
        let folded = !family_open(s, &kid.id);
        let mut member =
            col()
                .key(format!("m-member-{}", kid.id))
                .w_full()
                .pl(if indent { 4.0 } else { 0.0 });
        if indent {
            let vertical = if i == last {
                el().pin(Some(0.0), Some(0.0), None, None).w(1.0).h(STUB_Y + 1.0)
            } else {
                el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(1.0)
            };
            member = member
                .child(
                    vertical.key(format!("m-tree-line-{}", kid.id)).fill(c.tree_line).a11y_hidden(),
                )
                .child(
                    el().key(format!("m-tree-stub-{}", kid.id))
                        .pin(Some(1.0), Some(STUB_Y), None, None)
                        .w(9.0)
                        .h(1.0)
                        .fill(c.tree_line)
                        .a11y_hidden(),
                );
        }
        member = member.child(member_row(s, scope, kid, parent.host.as_deref(), folded));
        if !folded {
            member = member.children(member_tree(s, scope, kid, depth + 1));
        }
        members.push(crate::motion::apply_accordion(member));
    }
    for (offset, task) in natives.iter().copied().enumerate() {
        let i = managed + offset;
        let fold_id = native_fold_id(&parent.id, &task.id);
        let folded = !family_open(s, &fold_id);
        let mut member = col()
            .key(format!("m-member-native-{}-{}", parent.id, task.id))
            .w_full()
            .pl(if indent { 4.0 } else { 0.0 });
        if indent {
            let vertical = if i == last {
                el().pin(Some(0.0), Some(0.0), None, None).w(1.0).h(STUB_Y + 1.0)
            } else {
                el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(1.0)
            };
            member = member
                .child(
                    vertical
                        .key(format!("m-tree-line-native-{}-{}", parent.id, task.id))
                        .fill(c.tree_line)
                        .a11y_hidden(),
                )
                .child(
                    el().key(format!("m-tree-stub-native-{}-{}", parent.id, task.id))
                        .pin(Some(1.0), Some(STUB_Y), None, None)
                        .w(9.0)
                        .h(1.0)
                        .fill(c.tree_line)
                        .a11y_hidden(),
                );
        }
        member = member.child(native_member_row(s, parent, task, parent.host.as_deref(), folded));
        if !folded {
            member = member.children(native_member_tree(s, parent, task, depth + 1));
        }
        members.push(crate::motion::apply_accordion(member));
    }
    Some(
        col()
            .key(format!("m-tree-{}", parent.id))
            .animated_changes()
            .growth(rune::GrowthSpec::default())
            .w_full()
            .pl(if indent { 16.0 } else { 0.0 })
            .children(members),
    )
}

/// Native children below one native child, using the same tree line and indent as sessions.
fn native_member_tree(
    s: &AppState,
    sess: &SessionEntry,
    parent: &Task,
    depth: usize,
) -> Option<El> {
    const MAX_INDENT_DEPTH: usize = 5;
    const STUB_Y: f32 = PHONE_MEMBER_H / 2.0;
    let c = ds::c();
    let kids = sess.native_children_of(&parent.id);
    if kids.is_empty() {
        return None;
    }
    let indent = depth <= MAX_INDENT_DEPTH;
    let last = kids.len() - 1;
    Some(
        col()
            .key(format!("m-tree-native-{}-{}", sess.id, parent.id))
            .animated_changes()
            .growth(rune::GrowthSpec::default())
            .w_full()
            .pl(if indent { 16.0 } else { 0.0 })
            .children(kids.into_iter().enumerate().map(|(i, kid)| {
                let fold_id = native_fold_id(&sess.id, &kid.id);
                let folded = !family_open(s, &fold_id);
                let mut member = col()
                    .key(format!("m-member-native-{}-{}", sess.id, kid.id))
                    .w_full()
                    .pl(if indent { 4.0 } else { 0.0 });
                if indent {
                    let vertical = if i == last {
                        el().pin(Some(0.0), Some(0.0), None, None).w(1.0).h(STUB_Y + 1.0)
                    } else {
                        el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(1.0)
                    };
                    member = member
                        .child(
                            vertical
                                .key(format!("m-tree-line-native-{}-{}", sess.id, kid.id))
                                .fill(c.tree_line)
                                .a11y_hidden(),
                        )
                        .child(
                            el().key(format!("m-tree-stub-native-{}-{}", sess.id, kid.id))
                                .pin(Some(1.0), Some(STUB_Y), None, None)
                                .w(9.0)
                                .h(1.0)
                                .fill(c.tree_line)
                                .a11y_hidden(),
                        );
                }
                member =
                    member.child(native_member_row(s, sess, kid, sess.host.as_deref(), folded));
                if !folded {
                    member = member.children(native_member_tree(s, sess, kid, depth + 1));
                }
                crate::motion::apply_accordion(member)
            })),
    )
}

/// A phone subagent row (`[data-phone-list] [data-sidebar-row]:not([data-family])`: `h-12`,
/// `15px`): one line, its own toggle when it has subagents of its own.
const PHONE_MEMBER_H: f32 = 48.0;

fn member_row(
    s: &AppState,
    scope: &[&SessionEntry],
    sess: &SessionEntry,
    parent_host: Option<&str>,
    folded: bool,
) -> El {
    let c = ds::c();
    let below = descendants(scope, &sess.id);
    let native_below = family_native_tasks(scope, sess);
    let members = below.len() + native_below.len();
    let own = row_activity(sess);
    let pulse = subagent_pulse(&below).or_else(|| native_pulse(&native_below));
    let working = own.is_working()
        || below.iter().any(|x| row_activity(x).is_working())
        || native_below.iter().any(|x| native_task_working(x));
    let in_ring = count_in_ring(own);
    let id = sess.id.clone();
    let menu_id = sess.id.clone();
    row()
        .key(format!("m-thread-{}", sess.id))
        .role("button")
        .label(sess.title.clone())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .h(PHONE_MEMBER_H)
        .pl(8.0)
        .pr(6.0)
        .gap(10.0)
        .radius(r::TAB)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.50))
        .press_fill(c.row_active)
        .on_secondary_press_local(move |st: &mut AppState, ev, _| {
            // A stationary touch hold opens the row drawer; Rune cancels the tap.
            st.open_sidebar_session_menu(&menu_id, ev.window(), true);
        })
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.select_session(&id);
        })
        .children(
            components::status::tab_wash(own, WashSide::Start)
                .or_else(|| pulse.and_then(|p| components::status::tab_wash(p, WashSide::End))),
        )
        .child(row_status(
            if in_ring && working {
                AgentActivity::Working
            } else {
                own
            },
            members,
            in_ring,
            subagent_count_color(pulse),
            format!("m-thread-status-{}", sess.id),
        ))
        .child(
            text(sess.title.clone())
                .key(format!("m-thread-title-{}", sess.id))
                .font(TextStyle::new(15.0, 400.0).lh(20.0))
                .color(c.text_soft)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(super::sandboxes::sidebar_badge(sess))
        .children(
            sess.status_label
                .as_ref()
                .map(|label| components::status_label_pill(&label.name, label.color, true)),
        )
        .children(
            sess.host
                .as_deref()
                .filter(|h| Some(*h) != parent_host)
                .map(components::host_badge),
        )
        .child(spacer())
        .children((members > 0).then(|| {
            member_toggle(&sess.id, members, folded, in_ring, subagent_count_color(pulse))
        }))
        .child(unread_slot(
            &sess.id,
            row_urgency(s, sess, &below, &native_below, folded),
        ))
}

/// A phone native child row: one read-only line, selecting it opens the child's own output.
/// It carries no managed actions (no hold drawer, close request or timer).
fn native_member_row(
    s: &AppState,
    sess: &SessionEntry,
    task: &Task,
    parent_host: Option<&str>,
    folded: bool,
) -> El {
    let c = ds::c();
    let below = sess.native_descendants_of(&task.id);
    let members = below.len();
    let own = native_task_activity(task);
    let pulse = below.iter().any(|x| native_task_attention(x)).then_some(AgentActivity::Error);
    let working = native_task_working(task) || below.iter().any(|x| native_task_working(x));
    let in_ring = count_in_ring(own);
    let selected = s.tab == Tab::Conversation
        && s.selected_session_id.as_deref() == Some(sess.id.as_str())
        && s.selected_native_agent() == Some(task.id.as_str());
    let fold_id = native_fold_id(&sess.id, &task.id);
    let row_id = format!("native-{}-{}", sess.id, task.id);
    let session_id = sess.id.clone();
    let task_id = task.id.clone();
    row()
        .key(format!("m-thread-{row_id}"))
        .role("button")
        .label(task.label.clone())
        .focusable(true)
        .press_on_return()
        .w_full()
        .min_w(0.0)
        .h(PHONE_MEMBER_H)
        .pl(8.0)
        .pr(6.0)
        .gap(10.0)
        .radius(r::TAB)
        .center_y()
        .fill(if selected {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected {
            c.row_active
        } else {
            c.muted.alpha(0.50)
        })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.open_native_agent(&session_id, &task_id);
        })
        .children(
            components::status::tab_wash(own, WashSide::Start)
                .or_else(|| pulse.and_then(|p| components::status::tab_wash(p, WashSide::End))),
        )
        .child(row_status(
            if in_ring && working {
                AgentActivity::Working
            } else {
                own
            },
            members,
            in_ring,
            subagent_count_color(pulse),
            format!("m-thread-status-{row_id}"),
        ))
        .child(
            text(task.label.clone())
                .key(format!("m-thread-title-{row_id}"))
                .font(TextStyle::new(15.0, 400.0).lh(20.0))
                .color(c.text_soft)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(
            sess.host
                .as_deref()
                .filter(|h| Some(*h) != parent_host)
                .map(components::host_badge),
        )
        .child(spacer())
        .children((members > 0).then(|| {
            member_toggle(&fold_id, members, folded, in_ring, subagent_count_color(pulse))
        }))
        .child(unread_slot(&row_id, None))
}

/// `PHONE_NEEDS`: the one-tap "Needs you" filter (`h-11 px-2.5 gap-1.5 rounded-lg
/// text-[13px] font-medium`, muted, `amber-300` while pressed) with the question mark and the
/// waiting count in `amber-400`; pressed, it reads "Show all".
fn needs_you_button(only: bool, waiting: usize) -> El {
    let c = ds::c();
    let tone = if only { c.warning } else { c.text_muted };
    row()
        .key("m-needs-you")
        .role("button")
        .label(format!("Needs you, {waiting}"))
        .checked(only)
        .focusable(true)
        .h(sz::TOUCH_MIN_H)
        .px(10.0)
        .gap(6.0)
        .radius(r::LG)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.toggle_only_waiting();
        })
        .child(icon(&icons::QUESTION_MARK, 14.0).color(c.warning))
        .child(
            text(if only { "Show all" } else { "Needs you" })
                .font(TextStyle::new(13.0, 500.0).lh(18.0))
                .color(tone)
                .single_line(),
        )
        .children((waiting > 0 && !only).then(|| {
            text(waiting.to_string())
                .font(TextStyle::new(13.0, 500.0).lh(18.0))
                .color(c.amber_badge)
                .font_features([(*b"tnum", 1)])
                .single_line()
        }))
}

/// `SidebarList.vue:59-64`: the list's first line when it isn't grouped by day: what it lists
/// (`All threads`, `Agents`, or `Needs you`) in `13px` muted, then the filter.
fn triage_row(only: bool, all: bool, waiting: usize) -> El {
    let c = ds::c();
    row()
        .key("m-triage")
        .w_full()
        .pl(12.0)
        .center_y()
        .child(
            text(if only {
                "Needs you"
            } else if all {
                "All threads"
            } else {
                "Agents"
            })
            .font(TextStyle::new(13.0, 400.0).lh(18.0))
            .color(c.text_muted)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
        )
        .child(needs_you_button(only, waiting))
}

/// `SidebarList.vue:77-104`: a heading in the list, `h-11` on a phone, `13.5px` semibold. Folded,
/// it steps back to 30% (80% under the pointer) and shows who needs you, its projects' logos
/// and its count. The first line also holds Needs you.
fn group_row(
    s: &AppState,
    scope: &[&SessionEntry],
    group: ListGroup,
    roots: &[&SessionEntry],
    first: bool,
    needs: Option<El>,
) -> El {
    let c = ds::c();
    let open = !s.nav.sidebar.folded_groups.contains(group.id());
    let waiting = roots
        .iter()
        .filter(|x| !x.is_snoozed() && AppState::family_waiting(scope, x))
        .count();
    let fold = |el: El| {
        if open {
            el
        } else {
            el.group_opacity(0.30, 0.80)
        }
    };
    let mut logos: Vec<&ProjectEntry> = Vec::new();
    for root in roots {
        if let Some(p) = s.projects.iter().find(|p| p.id == root.project_id)
            && !logos.iter().any(|x| x.id == p.id)
        {
            logos.push(p);
        }
    }
    let button = row()
        .key(format!("m-day-{}", group.id()))
        .hover_group()
        .role("button")
        .label(format!("{}, {} agents", group.label(), roots.len()))
        .checked(open)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(sz::TOUCH_MIN_H)
        .px(8.0)
        .gap(6.0)
        .radius(r::TAB)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.50))
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.toggle_list_group(group);
        })
        .child(fold(
            icon(&icons::CHEVRON_RIGHT, 14.0)
                .color(c.text_muted)
                .rotate(if open {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.0
                })
                .rotate_motion(motion::ACCORDION),
        ))
        .child(fold(
            text(group.label())
                .font(ty::day_heading())
                .color(c.primary.alpha(0.90))
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        ))
        .children((!open && waiting > 0).then(|| {
            fold(
                text(format!("{waiting} need you"))
                    .font(ty::caption())
                    .color(c.amber_badge)
                    .single_line(),
            )
        }))
        .children((!open).then(|| {
            fold(
                row()
                    .gap(2.0)
                    .center_y()
                    .children(logos.iter().take(3).map(|p| project_logo::project_logo(s, p, 14.0))),
            )
        }))
        .child(fold(
            text(roots.len().to_string())
                .font(ty::caption())
                .color(c.text_muted)
                .font_features([(*b"tnum", 1)])
                .single_line(),
        ));
    row()
        .key(format!("m-day-line-{}", group.id()))
        .w_full()
        .mt(if first { 0.0 } else { 8.0 })
        .center_y()
        .child(button)
        .children(needs)
}

/// `PhoneHome.vue` → `SidebarList.vue` (`placement="phone"`): Threads (every project's agents,
/// by day) or one project's list opened from Projects, as families with their subagent trees.
fn threads_section(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    // Threads lists every project's agents; a project opened from Projects lists its own.
    let all = s.nav.sidebar.all_agents || s.active_project().is_none();
    let only = s.nav.sidebar.only_waiting;
    let scope = if all {
        s.threads_scope()
    } else {
        s.sidebar_scope()
    };
    let waiting = AppState::family_roots(&scope)
        .into_iter()
        .filter(|root| !root.is_snoozed() && AppState::family_waiting(&scope, root))
        .count();
    // Needs you, Hide working, sorting and day/project grouping, as on the desktop.
    let sections = s.sidebar_sections(&scope, all);

    let title = if all {
        "Threads".to_owned()
    } else {
        s.active_project()
            .map(|p| s.display_project_name(p).to_owned())
            .unwrap_or_else(|| "Threads".into())
    };
    let back = (!all).then(|| {
        components::touch_icon_button(
            "mobile-back-projects",
            "Back to Projects",
            icon(&icons::CHEVRON_LEFT, 24.0).color(c.text_muted),
        )
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.open_mobile_section(MobileSection::Projects);
        })
    });
    let new = pointed_at(
        s,
        phone_action(
            "mobile-new-agent",
            &icons::SQUARE_PEN,
            "New conversation",
            true,
            |st| st.open_new_conversation(),
        ),
    );

    let mut list = col()
        .key("mobile-threads-list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .pb(8.0)
        .scroll(ScrollSpec::default())
        .child({
            let options = super::sidebar::view_options(s, k, layer, &title, "m");
            phone_list_header(s, &title, back, new, Some(options))
        })
        .children(phone_get_started(s, k, GetStartedPlacement::Phone));

    let mut rows = col()
        .key("m-thread-rows")
        .animated_changes()
        .growth(rune::GrowthSpec::default())
        .w_full()
        .px(2.0)
        .gap(2.0);
    if all {
        rows = rows.children(super::sidebar::snoozed_projects(s));
    }
    // Under headings, the first one's line holds Needs you.
    if sections.first().is_none_or(|x| x.group.is_none()) {
        list = list.child(triage_row(only, all, waiting));
    }
    if sections.iter().all(|x| x.is_empty()) {
        let empty = if only {
            "Nothing needs you right now"
        } else if scope.is_empty() {
            "No agents running"
        } else {
            "No agents to show"
        };
        rows = rows.child(
            text(empty)
                .key("mobile-threads-empty")
                .font(TextStyle::new(14.0, 400.0).lh(20.0))
                .color(c.text_muted)
                .px(10.0)
                .py(8.0)
                .wrap(),
        );
    } else {
        for (i, section) in sections.iter().enumerate() {
            let Some(group) = section.group else {
                rows = rows.children(section.roots().map(|root| family_row(s, &scope, root, all)));
                continue;
            };
            let roots: Vec<&SessionEntry> = section.roots().collect();
            let needs = (i == 0).then(|| needs_you_button(only, waiting));
            rows = rows.child(group_row(s, &scope, group, &roots, i == 0, needs));
            if s.nav.sidebar.folded_groups.contains(group.id()) {
                continue;
            }
            for part in &section.groups {
                if let Some(pid) = part.project_id.as_deref() {
                    rows = rows.child(project_subheading(s, group, pid, part.roots.len()));
                }
                rows =
                    rows.children(part.roots.iter().map(|root| family_row(s, &scope, root, all)));
            }
        }
    }

    phone_card("mobile-threads", list.child(rows))
}

/// A project sub-heading inside a day (Then by project): compact logo and name.
fn project_subheading(s: &AppState, day: ListGroup, project_id: &str, count: usize) -> El {
    let c = ds::c();
    let project = s.projects.iter().find(|p| p.id == project_id);
    let name =
        project.map_or_else(|| project_id.to_owned(), |p| s.display_project_name(p).to_owned());
    row()
        .key(format!("m-day-{}-project-{project_id}", day.id()))
        .label(format!("{name}, {count} agents"))
        .w_full()
        .h(32.0)
        .mt(4.0)
        .pl(12.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .children(project.map(|p| project_logo::project_logo(s, p, 14.0)))
        .child(
            text(name)
                .font(ty::caption())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            text(count.to_string())
                .font(ty::caption())
                .color(c.text_muted)
                .font_features([(*b"tnum", 1)])
                .single_line(),
        )
}

/// `projectOverview.ts` `agentState` folded over a project's agents for its logo's bar: any
/// agent at a prompt, failed or stopped makes the project wait; otherwise any working agent
/// works it. A ready-to-close agent is idle for the project summary.
fn project_agent_state(sessions: &[&SessionEntry]) -> Option<ProjectAgentState> {
    let mut working = false;
    for sess in sessions {
        if session_attention(sess) || sess.native_tasks().any(native_task_attention) {
            return Some(ProjectAgentState::Waiting);
        }
        working |= sess.activity.is_working() || sess.native_tasks().any(native_task_working);
    }
    working.then_some(ProjectAgentState::Working)
}

/// `ProjectOverviewList.vue` on a phone: each project's status logo (32px), its `16px` medium
/// name, a summary (`1 needs you` in `amber-300` · `1 working` · `1 idle`), the unread dot,
/// its agent count and a chevron, in a `rounded-xl` row.
fn project_row(s: &AppState, p: &ProjectEntry) -> El {
    let c = ds::c();
    let hidden = s.closing_sessions();
    let sessions: Vec<&SessionEntry> = s
        .sessions
        .iter()
        .filter(|x| x.project_id == p.id && !hidden.contains(&x.id))
        .collect();
    let roots = AppState::family_roots(&sessions);
    let mut waiting = 0;
    let mut working = 0;
    for root in &roots {
        let mut members = vec![*root];
        members.extend(descendants(&sessions, &root.id));
        let family_waiting = members.iter().any(|x| session_attention(x))
            || members.iter().any(|x| x.native_tasks().any(native_task_attention));
        if family_waiting {
            waiting += 1;
        } else if members.iter().any(|x| x.activity.is_working())
            || members.iter().any(|x| x.native_tasks().any(native_task_working))
        {
            working += 1;
        }
    }
    let idle = roots.len() - waiting - working;
    let font = TextStyle::new(13.5, 400.0).lh(18.0);
    let mut summary = row().min_w(0.0).center_y();
    if sessions.is_empty() {
        summary =
            summary.child(text("No active agents").font(font).color(c.text_muted).single_line());
    } else {
        let mut parts: Vec<(String, Color)> = Vec::new();
        if waiting > 0 {
            let verb = if waiting == 1 { "needs" } else { "need" };
            parts.push((format!("{waiting} {verb} you"), c.warning));
        }
        if working > 0 {
            parts.push((format!("{working} working"), c.text_muted));
        }
        if idle > 0 {
            parts.push((format!("{idle} idle"), c.text_muted));
        }
        for (i, (part, color)) in parts.into_iter().enumerate() {
            if i > 0 {
                summary = summary.child(text(" · ").font(font).color(c.text_muted).single_line());
            }
            summary = summary.child(text(part).font(font).color(color).single_line());
        }
    }
    let unread = if waiting > 0 {
        Some(NotificationUrgency::High)
    } else {
        sessions.iter().filter_map(|x| s.unread_urgency(&x.process_id)).max()
    };
    let id = p.id.clone();
    let menu_id = p.id.clone();
    row()
        .key(format!("m-proj-{}", p.id))
        .role("button")
        .label(s.display_project_name(p).to_owned())
        .focusable(true)
        .w_full()
        .min_h(62.0)
        .px(10.0)
        .py(12.0)
        .gap(14.0)
        .radius(r::XL)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_secondary_press_local(move |st: &mut AppState, ev, _| {
            st.open_sidebar_project_menu(&menu_id, ev.window(), true);
        })
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.show_mobile_library();
            st.select_project(&id);
            st.nav.sidebar.all_agents = false;
            st.shell.mobile_section = MobileSection::Threads;
        })
        .child(project_logo::project_status_logo(
            s,
            p,
            32.0,
            project_agent_state(&sessions),
            &format!("m-proj-bar-{}", p.id),
        ))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(8.0)
                        .min_w(0.0)
                        .center_y()
                        .child(
                            text(s.display_project_name(p).to_owned())
                                .font(TextStyle::new(16.0, 500.0).lh(20.0))
                                .color(c.primary)
                                .shrink()
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(p.host.as_deref().map(components::host_badge)),
                )
                .child(summary),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .children(
                    components::status::urgency_dot(unread)
                        .map(|dot| dot.key(format!("m-proj-unread-{}", p.id))),
                )
                .children((!sessions.is_empty()).then(|| {
                    text(sessions.len().to_string())
                        .font(font)
                        .color(c.text_muted)
                        .font_features([(*b"tnum", 1)])
                        .min_w(20.0)
                        .single_line()
                }))
                .child(icon(&icons::CHEVRON_RIGHT, 16.0).color(c.text_muted.alpha(0.50))),
        )
}

fn phone_get_started(s: &AppState, k: &Kit, placement: GetStartedPlacement) -> Option<El> {
    get_started(s, k, placement).map(|card| row().w_full().px(8.0).pt(4.0).pb(8.0).child(card))
}

/// `ProjectsPage.vue` on a phone: the controls row, then every project.
fn projects_section(s: &AppState, k: &Kit) -> El {
    let mut list = col()
        .key("mobile-projects-list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .pb(16.0)
        .scroll(ScrollSpec::default())
        .child(phone_list_header(
            s,
            "Projects",
            None,
            phone_action("mobile-new-project", &icons::PLUS, "New project", true, |st| {
                st.open_new_project()
            }),
            None,
        ));
    let mut rows = col().w_full().px(8.0).pt(4.0).gap(2.0);
    if s.projects.is_empty() {
        rows = rows.child(components::empty_state(
            "mobile-projects-empty",
            "No projects yet",
            Some("Add a project to start launching agents.".into()),
            false,
        ));
    } else {
        rows = rows.children(s.projects.iter().map(|p| project_row(s, p)));
    }
    list = list
        .children(phone_get_started(s, k, GetStartedPlacement::Projects))
        .child(rows);
    phone_card("mobile-projects", list)
}

fn terminals_section(s: &AppState) -> El {
    let c = ds::c();
    let count = s.processes.len();
    let mut list = col()
        .key("mobile-terminals-list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default());

    if s.processes.is_empty() {
        list = list.child(components::empty_state(
            "mobile-terminals-empty",
            "No terminals",
            Some("Processes started in a project appear here.".into()),
            false,
        ));
    } else {
        list = list.children(s.processes.iter().map(|proc| {
            let pty_id = proc.pty_process_id.clone();
            let menu_id = proc.id.clone();
            row()
                .key(format!("m-term-{}", proc.id))
                .role("button")
                .label(proc.name.clone())
                .focusable(true)
                .w_full()
                .min_h(52.0)
                .px(10.0)
                .py(8.0)
                .gap(10.0)
                .radius(11.0)
                .items_center()
                .fill(rune::Color::TRANSPARENT)
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_secondary_press_local(move |st: &mut AppState, ev, _| {
                    st.open_sidebar_process_menu(&menu_id, ev.window(), true);
                })
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.animated();
                    st.select_pty(&pty_id);
                })
                .child(icon(&icons::TERMINAL, 16.0).color(c.text_muted))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text(proc.name.clone())
                                .font(TextStyle::new(14.5, 520.0).lh(18.0))
                                .color(c.primary)
                                .truncate(),
                        )
                        .child(
                            text(if proc.command.is_empty() {
                                "shell".to_owned()
                            } else {
                                proc.command.clone()
                            })
                            .font(TextStyle::new(12.0, 400.0).lh(15.0))
                            .color(c.text_muted)
                            .truncate(),
                        ),
                )
                .children(proc.host.as_ref().map(|h| components::host_badge(h)))
                .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(c.text_faint))
        }));
    }

    col()
        .key("mobile-terminals")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .child(phone_page_header(
            &format!("Terminals · {count}"),
            Some(phone_action(
                "mobile-back-library",
                &icons::CHEVRON_LEFT,
                "Back",
                false,
                |st| st.open_mobile_section(MobileSection::Context),
            )),
        ))
        .child(list)
}

fn bots_section(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let c = ds::c();
    col()
        .key("mobile-bots")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .padding(6.0)
        .child(
            col()
                .key("mobile-bots-card")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .radius(12.0)
                .clip_soft(0.0)
                .instant_changes()
                .fill(c.surface)
                .border(1.0, c.border_shell)
                .child(bots::view(s, k, cx, true)),
        )
}

/// `LibraryPage.vue` `ROW`: `min-h-12 gap-3 rounded-lg px-3 py-1.5 text-[15px]` (`15.5px` for
/// the project's own pages), an 18px muted icon, and a muted count.
fn library_row(
    key: impl Into<String>,
    glyph: &'static rune::Icon,
    label: &str,
    size: f32,
    count: usize,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    row()
        .key(key.into())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .w_full()
        .min_h(sz::PHONE_ROW_H)
        .px(12.0)
        .py(6.0)
        .gap(12.0)
        .radius(r::LG)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.50))
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            on_press(st);
        })
        .child(icon(glyph, 18.0).color(c.text_muted))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(size, 400.0).lh(22.0))
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children((count > 0).then(|| {
            text(count.to_string())
                .font(TextStyle::new(14.0, 400.0).lh(20.0))
                .color(c.text_muted)
                .font_features([(*b"tnum", 1)])
                .single_line()
        }))
}

/// `LibraryPage.vue` on a phone: a plain `PhonePageHeader` (the Library is a tab's own page,
/// so no Back, Search, Bell or `+`), the project's pages and Terminals, a calm divider, then
/// Patterm's own Scheduled, Usage and Settings.
fn context_section(s: &AppState) -> El {
    let c = ds::c();
    let pid = s.selected_project_id.as_deref();
    let personal = s.active_project().is_some_and(|p| p.kind == ProjectKind::Personal);
    let worktrees = s.worktrees.iter().filter(|w| pid.is_none_or(|id| w.project_id == id)).count();
    let todos = s.context.todos.iter().filter(|t| t.status != TodoStatus::Completed).count();
    let pads = s
        .context
        .scratchpads
        .iter()
        .filter(|p| p.status == ScratchpadStatus::Active)
        .count();
    let page = |page: ProjectPageKind, glyph: &'static rune::Icon, count: usize| -> El {
        library_row(
            format!("ctx-page-{}", page.label()),
            glyph,
            page.label(),
            15.5,
            count,
            move |st| {
                st.context.page = page;
                st.open_mobile_tab(Tab::ProjectPages);
            },
        )
    };

    let body = col()
        .key("mobile-context-body")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .px(8.0)
        .pt(1.0)
        .pb(24.0)
        .scroll(ScrollSpec::default())
        .children(
            (!personal).then(|| page(ProjectPageKind::Worktrees, &icons::FOLDER_GIT_2, worktrees)),
        )
        .child(page(ProjectPageKind::History, &icons::HISTORY, 0))
        .child(page(ProjectPageKind::Media, &icons::IMAGE, 0))
        .child(page(ProjectPageKind::Todos, &icons::LIST_TODO, todos))
        .child(page(ProjectPageKind::Scratchpads, &icons::NOTEBOOK_PEN, pads))
        .child(library_row(
            "ctx-open-terminals",
            &icons::SQUARE_TERMINAL,
            "Terminals",
            15.0,
            s.processes.len(),
            |st| st.open_mobile_section(MobileSection::Terminals),
        ))
        .child(
            el().key("ctx-divider")
                .mx(12.0)
                .my(8.0)
                .h(1.0)
                .fill(c.tool_section)
                .a11y_hidden(),
        )
        .child(library_row(
            "ctx-open-feed",
            &icons::ACTIVITY,
            "Feed",
            15.0,
            s.feed.waiting_count(),
            |st| st.open_mobile_tab(Tab::Feed),
        ))
        .child(library_row(
            "ctx-open-scheduled",
            &icons::CALENDAR_CLOCK,
            "Automations",
            15.0,
            s.routines
                .routines
                .iter()
                .filter(|r| r.status == AutomationStatus::Active)
                .count(),
            |st| {
                st.open_routines_list();
                st.open_mobile_tab(Tab::Routines);
            },
        ))
        .child(library_row("ctx-open-usage", &icons::GAUGE, "Usage", 15.0, 0, |st| {
            st.open_mobile_tab(Tab::Usage)
        }))
        .child(library_row(
            "ctx-open-sandboxes",
            &icons::CUBE,
            "Sandboxes",
            15.0,
            s.sessions
                .iter()
                .filter(|sess| {
                    sess.sandbox.as_ref().is_some_and(|sb| {
                        matches!(
                            sb.state,
                            patterm_protocol::sandboxes::SandboxState::Provisioning
                                | patterm_protocol::sandboxes::SandboxState::Ready
                        )
                    })
                })
                .count(),
            |st| st.open_mobile_tab(Tab::Sandboxes),
        ))
        .child(library_row(
            "ctx-open-settings",
            &icons::SETTINGS,
            "Settings",
            15.0,
            0,
            |st| st.open_mobile_settings(),
        ))
        .children(s.onboarding.dismissed().then(|| {
            library_row(
                "ctx-get-started",
                &icons::LIST_CHECKS,
                "Reopen Get started",
                15.0,
                0,
                |st| {
                    st.restore_get_started();
                    st.open_mobile_section(MobileSection::Threads);
                },
            )
        }));

    phone_card(
        "mobile-context",
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(phone_page_header("Library", None))
            .child(body),
    )
}

/// One tab in `PhoneTabBar.vue`: the whole `h-14` column is the hit area, a `56×28`
/// `rounded-full bg-white/[0.12]` pill behind the active 21px icon, and an `11px` label.
fn phone_tab_item(
    key: &'static str,
    label: String,
    active: bool,
    glyph: El,
    badge: usize,
    on_press: impl Fn(&mut AppState, &mut rune::Tx) + 'static,
) -> El {
    let c = ds::c();
    let badge_el = (badge > 0).then(|| {
        motion::badge(row().key(format!("{key}-badge")))
            .pin(None, Some(-2.0), Some(10.0), None)
            .h(16.0)
            .min_w(16.0)
            .px(4.0)
            .radius(r::FULL)
            .center()
            .fill(c.amber_badge)
            .border(2.0, c.frame)
            .child(text(badge.to_string()).font(ty::meta_11()).color(c.primary_fg).single_line())
    });
    col()
        .key(key)
        .role("tab")
        .label(label.clone())
        .checked(active)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(sz::PHONE_TAB_BAR_H)
        .radius(r::XL)
        .items_center()
        .justify_center()
        .fill(Color::TRANSPARENT)
        .on_press(on_press)
        .child(
            row()
                .w(56.0)
                .h(28.0)
                .radius(r::FULL)
                .center()
                .children(active.then(|| {
                    el().key(format!("{key}-selection"))
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .radius(r::FULL)
                        .fill(c.rail_active)
                        .animated_changes()
                        .matched("mobile-tab-selection")
                        .matched_motion(motion::INDICATOR)
                        .a11y_hidden()
                }))
                .child(glyph)
                .children(badge_el),
        )
        .child(
            text(label)
                .font(ty::phone_tab(active))
                .color(if active { c.primary } else { c.text_muted })
                .mt(2.0)
                .px(2.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn short_bot_name(name: &str) -> String {
    let first = name.split_whitespace().next().unwrap_or(name);
    if first.chars().count() > 10 {
        format!("{}…", first.chars().take(9).collect::<String>())
    } else {
        first.to_owned()
    }
}

/// Vue `PhoneTabBar.vue:108-116` & Penpot Page 04:
/// 4 tabs (`Threads`, active bot avatar + name, `Projects`, `Library`) on `#080808` (`h-14` = 56px)
/// with **no top border**!
fn bottom_nav(s: &AppState, bottom_pad: f32) -> El {
    let c = ds::c();
    let threads_active = s.shell.mobile_section == MobileSection::Threads
        && s.nav.sidebar.all_agents
        && !s.project_menu_open;
    let bots_active = s.shell.mobile_section == MobileSection::Bots && !s.project_menu_open;
    // A project opened from Projects is that tab's page; Threads is All agents.
    let projects_active = s.project_menu_open
        || s.shell.mobile_section == MobileSection::Projects
        || (s.shell.mobile_section == MobileSection::Threads && !s.nav.sidebar.all_agents);
    let library_active = matches!(
        s.shell.mobile_section,
        MobileSection::Context | MobileSection::Terminals | MobileSection::Diff
    ) && !s.project_menu_open;

    let active_bot = s.bots.selected();
    let active_bot_name: Option<&str> = active_bot
        .map(|b| b.name.as_str())
        .or_else(|| s.shell.active_bot().map(|b| b.name.as_str()));
    let bot_label = active_bot_name.map(short_bot_name).unwrap_or_else(|| "Bots".to_owned());
    // `PhoneTabBar.vue`: the active bot's own 22px `BotAvatar`, never a monogram tile.
    let bot_glyph = match (active_bot, active_bot_name) {
        (Some(bot), _) => bots::bot_avatar(s, bot, 22.0, false),
        (None, Some(name)) => components::avatar_tile(name, 22.0),
        (None, None) => {
            icon(&icons::BOT, 21.0).color(if bots_active { c.primary } else { c.text_muted })
        }
    };

    row()
        .key("mobile-nav")
        .w_full()
        .h(sz::PHONE_TAB_BAR_H + bottom_pad)
        .px(4.0)
        .pb(bottom_pad)
        .items_start()
        .fill(c.frame)
        .child(phone_tab_item(
            "mobile-nav-Threads",
            "Threads".into(),
            threads_active,
            icon(&icons::MESSAGES_SQUARE, 21.0).color(if threads_active {
                c.primary
            } else {
                c.text_muted
            }),
            s.phone_waiting_count(),
            |st, tx| {
                tx.animated();
                st.project_menu_open = false;
                st.nav.sidebar.all_agents = true;
                st.open_mobile_section(MobileSection::Threads);
            },
        ))
        .child(phone_tab_item(
            "mobile-nav-Bots",
            bot_label,
            bots_active,
            bot_glyph,
            0,
            |st, tx| {
                tx.animated();
                st.project_menu_open = false;
                if st.shell.mobile_section == MobileSection::Bots {
                    st.shell.bot_picker_open = !st.shell.bot_picker_open;
                } else {
                    st.open_mobile_section(MobileSection::Bots);
                }
            },
        ))
        .child(phone_tab_item(
            "mobile-nav-Projects",
            "Projects".into(),
            projects_active,
            icon(&icons::FOLDERS, 21.0).color(if projects_active {
                c.primary
            } else {
                c.text_muted
            }),
            0,
            |st, tx| {
                tx.animated();
                st.project_menu_open = false;
                st.open_mobile_section(MobileSection::Projects);
            },
        ))
        .child(phone_tab_item(
            "mobile-nav-Library",
            "Library".into(),
            library_active,
            icon(&icons::LIBRARY, 21.0).color(if library_active {
                c.primary
            } else {
                c.text_muted
            }),
            0,
            |st, tx| {
                tx.animated();
                st.project_menu_open = false;
                st.open_mobile_section(MobileSection::Context);
            },
        ))
}

fn project_sheet(s: &AppState, bottom_pad: f32) -> El {
    let items = vec![super::sidebar::project_actions(s, true)];
    components::bottom_sheet(
        "mobile-proj",
        "Project actions",
        bottom_pad,
        |st: &mut AppState| st.project_menu_open = false,
        items,
    )
}

/// `PhoneTabBar.vue`'s bot sheet: "Switch bot", every bot, a calm divider, then Manage bots
/// (`min-h-12 gap-3 rounded-lg px-3 text-[15px] text-muted-foreground`, an 18px `Settings2`).
fn bot_picker_sheet(s: &AppState, bottom_pad: f32) -> El {
    let c = ds::c();
    let mut items = bots::bot_picker_list(s);
    if items.is_empty() {
        items.push(components::empty_state(
            "bot-picker-empty",
            "No bots yet",
            Some("Create a bot to pick one here.".into()),
            false,
        ));
    }

    items.push(
        el().key("bot-picker-divider")
            .mx(12.0)
            .my(8.0)
            .h(1.0)
            .fill(c.tool_section)
            .a11y_hidden(),
    );
    items.push(
        row()
            .key("bot-picker-manage")
            .role("button")
            .label("Manage bots")
            .focusable(true)
            .w_full()
            .min_h(sz::PHONE_ROW_H)
            .px(12.0)
            .gap(12.0)
            .radius(r::LG)
            .center_y()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.muted.alpha(0.50))
            .press_fill(c.row_active)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.shell.bot_picker_open = false;
                st.enter_mobile_detail();
                st.open_settings(SettingsSection::Bots);
            })
            .child(icon(&icons::SETTINGS, 18.0).color(c.text_muted))
            .child(
                text("Manage bots")
                    .font(TextStyle::new(15.0, 400.0).lh(20.0))
                    .color(c.text_muted)
                    .single_line(),
            ),
    );
    components::bottom_sheet(
        "mobile-bots",
        "Switch bot",
        bottom_pad,
        |st: &mut AppState| st.shell.bot_picker_open = false,
        items,
    )
}

/// The phone's `NotificationHistory` drawer: All / Unread and Mark all read above the rows.
/// The rows sit in the sheet's own scroll (a scroll nested in it lays out with no height and
/// takes no taps), and a sentinel at their end pages older records in as it nears view.
fn notification_sheet(s: &AppState, bottom_pad: f32) -> El {
    let mut body = vec![notifications::list_header(s, false).px(0.0)];
    body.extend(notifications::tray_items(s, true));
    body.extend(notifications::tray_sentinel(
        s,
        "notif-sheet",
        "mobile-notifications-scroll",
    ));
    components::bottom_sheet(
        "mobile-notifications",
        "Notifications",
        bottom_pad,
        |st: &mut AppState| st.shell.notification_tray_open = false,
        body,
    )
}

/// Shared back button (`<-` to Phone Home list) matching `PhoneBackButton.vue`.
pub fn mobile_back_button() -> El {
    let c = ds::c();
    components::touch_icon_button(
        "mobile-back-btn",
        "Back to home",
        icon(&icons::ARROW_LEFT, 18.0).color(c.primary),
    )
    .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
        tx.animated();
        st.open_mobile_home();
    })
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::state::shell::MobileSection;
    use crate::state::{AppState, ConnState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn tap(rt: &mut Runtime<AppState>, key: &str) {
        let [x, y, w, h] = find(rt, key).unwrap_or_else(|| panic!("{key}")).target;
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(rt);
    }

    fn threads() -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Home;
        state.shell.mobile_section = MobileSection::Threads;
        state.nav.sidebar.all_agents = true;
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn settings_links_leave_the_bots_section() {
        let links: [&[&str]; 2] = [
            &["mobile-nav-Bots", "bot-picker-manage"],
            &["bot-menu-trigger", "bot-menu-settings"],
        ];
        for link in links {
            let mut rt = threads();
            rt.update(|s, _| s.settings.search = rune::TextEdit::new("font"));
            tap(&mut rt, "mobile-nav-Bots");
            assert!(find(&rt, "bots-mobile").is_some());
            for key in link {
                tap(&mut rt, key);
            }
            assert!(find(&rt, "settings-scroll").is_some(), "{link:?}");
            assert!(find(&rt, "bots-mobile").is_none(), "{link:?}");
            assert!(!rt.state.settings.searching(), "{link:?}");

            rt.update(|s, _| assert!(s.leave_standalone_page()));
            settle(&mut rt);
            assert!(find(&rt, "bots-mobile").is_some(), "{link:?}");
            tap(&mut rt, "mobile-nav-Bots");
            assert!(find(&rt, "bot-picker-manage").is_some(), "{link:?}");
        }
    }

    #[test]
    fn a_row_in_a_bots_session_context_opens_its_page() {
        for (row, tab) in [
            ("ctx-pad-open-", Tab::ProjectPages),
            ("ctx-wt-open-", Tab::Diff),
        ] {
            let mut rt = threads();
            for key in ["mobile-nav-Bots", "bot-menu-trigger", "bot-menu-context"] {
                tap(&mut rt, key);
            }
            let row = rt
                .elements()
                .into_iter()
                .filter_map(|e| e.key)
                .find(|key| key.starts_with(row))
                .unwrap_or_else(|| panic!("{row}"));
            rt.click(&row);
            settle(&mut rt);
            assert_eq!(rt.state.tab, tab);
            assert!(!rt.state.context.mobile_sheet_open, "{row}");
            assert!(find(&rt, "bots-mobile").is_none(), "{row}");
        }
    }

    #[test]
    fn startup_lists_saved_threads_read_only_instead_of_project_counts() {
        let mut state = AppState::demo();
        state.conn = ConnState::Disconnected;
        state.startup.ready = false;
        state.startup.projects = vec![("Patterm".into(), 3)];
        state.startup.threads = vec![crate::state::SavedThread {
            project: "Patterm".into(),
            title: "Fix the relay".into(),
            project_id: "p".into(),
            session: "s".into(),
            process: "proc".into(),
            peer: None,
        }];
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(find(&rt, "startup-saved-note").is_some(), "saved list is labelled");
        assert!(find(&rt, "startup-thread-0").is_some(), "thread shown");
        assert!(find(&rt, "startup-project-0").is_none(), "counts give way to threads");
        tap(&mut rt, "startup-thread-0");
        assert!(find(&rt, "startup-back").is_some());
        assert!(find(&rt, "conv-transcript-col").is_none());
        tap(&mut rt, "startup-back");
        assert!(find(&rt, "startup-thread-0").is_some());
    }

    #[test]
    fn back_after_android_hides_the_keyboard_leaves_the_thread_with_its_draft() {
        use rune::{Key, KeyEvent, Mods};
        let mut state = AppState::demo();
        state.open_mobile_tab(Tab::Conversation);
        state.composer = rune::TextEdit::new("Unsent draft");
        let mut rt = Runtime::new(
            state,
            |s, cx| super::android_back(crate::views::view(s, cx), cx.keyboard_inset() > 0.0),
            (390.0, 844.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Message composer"))
            .expect("composer")
            .rect;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        settle(&mut rt);
        let base = rt.presented("conv-composer-card").unwrap().0[1];
        for inset in [40.0, 115.0, 210.0, 270.0, 300.0, 260.0, 160.0, 65.0] {
            rt.set_keyboard_inset(inset);
            rt.frame(1.0 / 60.0);
            let y = rt.presented("conv-composer-card").unwrap().0[1];
            assert!((base - y - inset).abs() <= 1.0, "IME {inset}: composer {base} -> {y}");
        }
        settle(&mut rt);
        let draft = rt.state.composer.text.clone();
        assert!(!draft.is_empty());

        // Android consumes the first gesture. Rune receives only the inset change.
        rt.set_keyboard_inset(0.0);
        settle(&mut rt);
        assert!(
            rt.state.composer.focused,
            "the IME closed without blurring the composer"
        );
        assert_eq!(rt.state.mobile_screen, MobileScreen::Detail);

        // A cancelled edge swipe previews the destination without committing Back.
        rt.update(|s, _| s.shell.back_progress = 0.6);
        rt.frame(1.0 / 60.0);
        assert!(find(&rt, "android-back-preview").is_some());
        assert!(rt.presented("mobile-page-Conversation").unwrap().0[0] > 40.0);
        assert_eq!(rt.state.mobile_screen, MobileScreen::Detail);
        rt.update(|s, _| s.shell.back_progress = 0.0);
        settle(&mut rt);
        assert!(find(&rt, "android-back-preview").is_none());
        assert_eq!(rt.presented("mobile-page-Conversation").unwrap().0[0], 0.0);
        assert_eq!(rt.state.composer.text, draft);
        assert!(rt.state.composer.focused);

        rt.set_system_reduced_motion(true);
        rt.update(|s, _| s.shell.back_progress = 0.6);
        settle(&mut rt);
        assert!(find(&rt, "android-back-preview").is_none());
        rt.update(|s, _| s.shell.back_progress = 0.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.mobile_screen, MobileScreen::Home);
        assert!(find(&rt, "mobile-nav").is_some());
        assert_eq!(rt.state.composer.text, draft);
        assert!(!rt.state.composer.focused);
    }

    #[test]
    fn ready_to_close_shows_the_vue_tick_and_counts_on_a_phone() {
        let mut rt = threads();
        rt.update(|s, _| {
            for sess in &mut s.sessions {
                sess.close_request = None;
                sess.asking = None;
                sess.activity = "idle".into();
                sess.snooze = None;
                if crate::state::conversation::session_ended(&sess.status)
                    || sess.status == "exited"
                {
                    sess.status = "running".into();
                }
            }
            let root = s.sessions.iter_mut().find(|s| s.id == "sess_rune_spike").unwrap();
            root.close_request = Some(patterm_protocol::workbench::CloseRequestDto {
                summary: "Done".into(),
                requested_at: "2026-12-15T09:00:00Z".into(),
            });
        });
        settle(&mut rt);
        let c = crate::ds::c();
        let status = find(&rt, "m-thread-status-sess_rune_spike").expect("phone root status");
        let elements = rt.elements();
        let tick = elements
            .iter()
            .find(|e| {
                e.text.as_deref() == Some("✓")
                    && e.rect[0] >= status.target[0] - 0.5
                    && e.rect[1] >= status.target[1] - 0.5
                    && e.rect[0] + e.rect[2] <= status.target[0] + status.target[2] + 0.5
                    && e.rect[1] + e.rect[3] <= status.target[1] + status.target[3] + 0.5
            })
            .expect("phone ready-to-close row shows the tick");
        let style = tick.text_style.as_ref().expect("tick style");
        assert!((style.size - 14.0).abs() < 0.01, "{style:?}");
        // The mono face may lack `✓` and borrow it, but never from the interface face.
        assert_ne!(style.family.as_deref(), Some(rt.font_families().0), "{style:?}");
        assert_eq!(tick.text_color, Some(c.primary.alpha(0.75)));
        assert_eq!(
            find(&rt, "m-needs-you").unwrap().label.as_deref(),
            Some("Needs you, 0")
        );
        assert_eq!(
            rt.state.phone_waiting_count(),
            0,
            "phone tab badge skips ready-to-close"
        );
        assert!(find(&rt, "mobile-nav-Threads-badge").is_none());
        assert_eq!(
            rt.state.threads_waiting_count(),
            0,
            "desktop rail badge excludes ready-to-close"
        );
        tap(&mut rt, "m-needs-you");
        assert!(
            find(&rt, "m-thread-sess_rune_spike").is_none(),
            "phone Needs you excludes ready-to-close alone"
        );
        tap(&mut rt, "m-needs-you");

        // A waiting child shows the real question and the phone tab badge counts it, once.
        rt.update(|s, _| {
            let kid = s.sessions.iter_mut().find(|s| s.id == "sess_review").unwrap();
            kid.activity = "question".into();
            kid.asking = Some("Which branch?".into());
        });
        settle(&mut rt);
        tap(&mut rt, "m-fam-sess_rune_spike");
        assert_eq!(
            find(&rt, "m-needs-you").unwrap().label.as_deref(),
            Some("Needs you, 1")
        );
        assert_eq!(rt.state.phone_waiting_count(), 1);
        assert_eq!(rt.state.threads_waiting_count(), 1);
        tap(&mut rt, "m-needs-you");
        assert!(
            find(&rt, "m-thread-sess_rune_spike").is_some(),
            "ready parent stays for its waiting child"
        );
        assert!(find(&rt, "m-thread-sess_review").is_some());
        tap(&mut rt, "m-needs-you");
        let badge = find(&rt, "mobile-nav-Threads-badge").expect("phone Threads badge");
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("1")
            && e.rect[0] >= badge.target[0] - 0.5
            && e.rect[1] >= badge.target[1] - 0.5
            && e.rect[0] + e.rect[2] <= badge.target[0] + badge.target[2] + 0.5
            && e.rect[1] + e.rect[3] <= badge.target[1] + badge.target[3] + 0.5));
        let child_status = find(&rt, "m-thread-status-sess_review").expect("child status");
        let elements = rt.elements();
        assert!(
            !elements.iter().any(|e| e.text.as_deref() == Some("✓")
                && e.rect[0] >= child_status.target[0] - 0.5
                && e.rect[1] >= child_status.target[1] - 0.5
                && e.rect[0] + e.rect[2] <= child_status.target[0] + child_status.target[2] + 0.5
                && e.rect[1] + e.rect[3] <= child_status.target[1] + child_status.target[3] + 0.5),
            "child question is not a tick"
        );
        let root_status = find(&rt, "m-thread-status-sess_rune_spike").expect("root status");
        assert!(elements.iter().any(|e| e.text.as_deref() == Some("✓")
            && e.rect[0] >= root_status.target[0] - 0.5
            && e.rect[1] >= root_status.target[1] - 0.5
            && e.rect[0] + e.rect[2] <= root_status.target[0] + root_status.target[2] + 0.5
            && e.rect[1] + e.rect[3] <= root_status.target[1] + root_status.target[3] + 0.5));
    }

    #[test]
    fn threads_nest_subagents_under_their_family_and_filter_by_needs_you() {
        let mut rt = threads();
        assert!(find(&rt, "m-day-today").is_some(), "All threads groups by day");
        assert!(find(&rt, "m-thread-sess_review").is_none(), "families start folded");

        let family = "m-family-sess_rune_spike";
        let closed = rt.presented(family).unwrap().0[3];
        rt.click("m-fam-sess_rune_spike");
        let mut heights = Vec::new();
        for _ in 0..18 {
            rt.frame(1.0 / 60.0);
            heights.push(rt.presented(family).unwrap().0[3]);
        }
        settle(&mut rt);
        let opened = rt.presented(family).unwrap().0[3];
        assert!(
            heights.iter().filter(|&&h| h > closed && h < opened).count() >= 2,
            "family should expand over several frames: {closed} {heights:?} {opened}"
        );
        let root = find(&rt, "m-thread-sess_rune_spike").expect("root row").target;
        let member = find(&rt, "m-thread-sess_review").expect("subagent row").target;
        assert!(member[0] > root[0] + 15.0, "subagents indent under their parent");
        assert!(member[1] > root[1], "subagents sit below their parent");
        assert!(find(&rt, "m-tree-stub-sess_review").is_some(), "tree connector drawn");
        assert_eq!(member[3], super::PHONE_MEMBER_H);

        tap(&mut rt, "m-needs-you");
        assert!(rt.state.nav.sidebar.only_waiting);
        assert!(
            find(&rt, "m-thread-sess_protocol").is_none(),
            "a working family is filtered out"
        );
        assert!(find(&rt, "m-thread-sess_tokens").is_some(), "a waiting family stays");
    }

    fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    }

    fn centre_y(r: [f32; 4]) -> f32 {
        r[1] + r[3] * 0.5
    }

    fn set_activity(rt: &mut Runtime<AppState>, id: &str, activity: &str) {
        if let Some(sess) = rt.state.sessions.iter_mut().find(|s| s.id == id) {
            sess.activity = activity.into();
            sess.asking = None;
        }
        settle(rt);
    }

    #[test]
    fn all_threads_row_keeps_logo_beside_the_ring_and_count_beside_the_chevron() {
        let mut rt = threads();
        let id = "sess_rune_spike";
        // A working family: the comet ring holds the count; the logo gets its own slot.
        set_activity(&mut rt, id, "working");
        let ring = find(&rt, &format!("m-thread-status-{id}")).expect("status ring").target;
        let logo = find(&rt, &format!("m-thread-logo-{id}")).expect("project logo").target;
        assert!(!overlaps(ring, logo), "logo {logo:?} paints over ring {ring:?}");
        assert!(logo[0] >= ring[0] + ring[2], "logo sits right of the ring");
        assert_eq!(logo[2], 15.0, "15px logo");
        assert!(
            find(&rt, &format!("m-thread-status-{id}-count")).is_some(),
            "count in the ring"
        );
        assert!(find(&rt, &format!("m-fam-count-{id}")).is_none(), "bare toggle");
        let toggle = find(&rt, &format!("m-fam-{id}")).expect("toggle").target;
        let chevron = find(&rt, &format!("m-fam-chevron-{id}")).expect("chevron").target;
        assert!((centre_y(chevron) - centre_y(toggle)).abs() < 1.0, "chevron centred");

        // A failed family: the mark holds the column, so the toggle shows its count, on one
        // line with the chevron.
        set_activity(&mut rt, id, "error");
        let ring = find(&rt, &format!("m-thread-status-{id}")).expect("status mark").target;
        let logo = find(&rt, &format!("m-thread-logo-{id}")).expect("project logo").target;
        assert!(!overlaps(ring, logo));
        let count = find(&rt, &format!("m-fam-count-{id}")).expect("count").target;
        let chevron = find(&rt, &format!("m-fam-chevron-{id}")).expect("chevron").target;
        assert!(
            count[0] + count[2] <= chevron[0],
            "count {count:?} left of chevron {chevron:?}"
        );
        assert!(
            (centre_y(count) - centre_y(chevron)).abs() < 1.0,
            "count {count:?} and chevron {chevron:?} share a line"
        );
        assert!(!overlaps(count, chevron));
    }

    #[test]
    fn phone_header_actions_are_all_full_tap_targets() {
        let rt = threads();
        for key in ["mobile-search", "rail-bell", "mobile-new-agent"] {
            let [_, _, w, h] = find(&rt, key).unwrap_or_else(|| panic!("{key}")).target;
            assert_eq!((w, h), (44.0, 44.0), "{key} is 44×44");
        }
        let [_, _, _, tab_h] = find(&rt, "mobile-nav-Projects").expect("projects tab").target;
        assert_eq!(
            tab_h,
            crate::ds::sz::PHONE_TAB_BAR_H,
            "tabs press across the whole bar"
        );

        // The bell's sheet carries the desktop list's views and Mark all read, and a row
        // opens its page and closes the sheet.
        let mut rt = rt;
        tap(&mut rt, "rail-bell");
        for key in [
            "notif-tab-all",
            "notif-tab-unread",
            "notif-mark-all",
            "notif-notif_turn",
        ] {
            assert!(find(&rt, key).is_some(), "{key} in the phone sheet");
        }
        let row = find(&rt, "notif-notif_turn").expect("row").target;
        assert!(row[3] > 0.0, "the row is laid out: {row:?}");
        tap(&mut rt, "notif-notif_turn");
        assert!(
            !rt.state.shell.notification_tray_open,
            "opening a row closes the sheet, as in Vue"
        );
        assert!(rt.state.shell.notifications.iter().all(|n| n.id != "notif_turn" || !n.unread()));
    }

    #[test]
    fn threads_title_opens_view_options_on_a_phone() {
        let mut rt = threads();
        tap(&mut rt, "m-view-options");
        assert!(rt.state.nav.sidebar.view_options_open);
        for key in ["m-vo-day", "m-vo-project", "m-vo-sort", "m-vo-hide-working"] {
            let r = find(&rt, key).unwrap_or_else(|| panic!("{key} listed")).target;
            assert!(
                r[0] >= 0.0 && r[0] + r[2] <= 390.5 && r[1] >= 0.0 && r[1] + r[3] <= 844.5,
                "{key} inside the phone: {r:?}"
            );
        }
        tap(&mut rt, "m-vo-project");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("m-day-today-project-"))),
            "today splits by project"
        );
        tap(&mut rt, "m-vo-day");
        assert!(
            find(&rt, "m-day-today").is_none(),
            "Group by day off flattens the list"
        );
    }

    fn touch_hold(rt: &mut Runtime<AppState>, key: &str) {
        use rune::TouchPhase;
        let [x, y, w, h] = find(rt, key).unwrap_or_else(|| panic!("{key}")).target;
        let (x, y) = (x + w * 0.5, y + h * 0.5);
        rt.touch(1, TouchPhase::Started, x, y, 1.0);
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        rt.touch(1, TouchPhase::Ended, x, y, 1.7);
        settle(rt);
    }

    #[test]
    fn mobile_long_press_opens_the_row_drawer_without_activating_the_row() {
        let clipboard = rune::clipboard::memory();
        let mut rt = threads();
        rt.use_clipboard(&clipboard);
        rt.set_touch_controls(true);
        rt.on_key = Some(crate::app_on_key);
        let selected = rt.state.selected_session_id.clone();
        assert_eq!(rt.state.mobile_screen, MobileScreen::Home);

        // Holding the family toggle opens the row drawer without folding the family.
        touch_hold(&mut rt, "m-fam-sess_rune_spike");
        assert!(rt.state.shell.sidebar_menu.is_some());
        assert!(
            find(&rt, "m-thread-sess_review").is_none(),
            "the toggle was not activated"
        );
        tap(&mut rt, "sb-ctx-backdrop");

        touch_hold(&mut rt, "m-thread-sess_rune_spike");
        assert_eq!(
            rt.state.mobile_screen,
            MobileScreen::Home,
            "long press does not open the thread"
        );
        assert_eq!(rt.state.selected_session_id, selected, "long press does not select");
        assert!(find(&rt, "sb-ctx-sheet").is_some(), "a bottom drawer opens");
        for key in [
            "sb-ctx-rename",
            "sb-ctx-snooze",
            "sb-ctx-timer",
            "sb-ctx-members",
            "sb-ctx-copy-id",
            "sb-ctx-close",
        ] {
            let r = find(&rt, key).unwrap_or_else(|| panic!("{key} in the drawer")).target;
            assert!(
                r[0] >= 0.0 && r[0] + r[2] <= 390.5 && r[1] >= 0.0 && r[1] + r[3] <= 844.5,
                "{key}: {r:?}"
            );
            assert!(r[3] >= 44.0, "{key} is a touch target: {r:?}");
        }

        // Status unfolds its labels in place; Clear status unpins the agent's.
        tap(&mut rt, "sb-ctx-status");
        let clear = find(&rt, "sb-ctx-status-clear").expect("Clear status").target;
        assert!(clear[3] >= 44.0 && clear[0] + clear[2] <= 390.5, "{clear:?}");
        rt.click("sb-ctx-status-clear");
        settle(&mut rt);
        let labelled = |rt: &Runtime<AppState>| {
            let session = rt.state.sessions.iter().find(|s| s.id == "sess_rune_spike").unwrap();
            session.status_label.is_some()
        };
        assert!(!labelled(&rt) && rt.state.shell.sidebar_menu.is_none());
        touch_hold(&mut rt, "m-thread-sess_rune_spike");

        tap(&mut rt, "sb-ctx-copy-id");
        assert_eq!(clipboard.text().unwrap().as_str(), "agent_1");
        assert!(
            rt.state.shell.sidebar_menu.is_none(),
            "choosing an action closes the drawer"
        );
        assert_eq!(rt.state.mobile_screen, MobileScreen::Home);

        // A short tap still selects the row.
        tap(&mut rt, "m-thread-sess_rune_spike");
        assert_eq!(rt.state.mobile_screen, MobileScreen::Detail);
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_rune_spike"));

        // A drag scrolls rather than opening the drawer or selecting.
        rt.update(|s, _| {
            s.mobile_screen = MobileScreen::Home;
            s.shell.mobile_section = MobileSection::Threads;
            s.nav.sidebar.all_agents = true;
            s.selected_session_id = None;
        });
        settle(&mut rt);
        use rune::TouchPhase;
        let [x, y, w, h] = find(&rt, "m-thread-sess_rune_spike").unwrap().target;
        let (x, y) = (x + w * 0.5, y + h * 0.5);
        rt.touch(2, TouchPhase::Started, x, y, 2.0);
        for n in 1..=5 {
            rt.touch(2, TouchPhase::Moved, x, y + 18.0 * n as f32, 2.0 + n as f64 / 60.0);
            rt.frame(1.0 / 60.0);
        }
        rt.touch(2, TouchPhase::Ended, x, y + 90.0, 2.1);
        settle(&mut rt);
        assert!(
            rt.state.shell.sidebar_menu.is_none(),
            "a swipe never opens the drawer"
        );
        assert_eq!(rt.state.mobile_screen, MobileScreen::Home);
        assert_eq!(rt.state.selected_session_id, None);

        // Secondary press and Back/outside dismissal.
        rt.update(|s, _| {
            s.mobile_screen = MobileScreen::Home;
            s.shell.mobile_section = MobileSection::Threads;
            s.nav.sidebar.all_agents = true;
        });
        settle(&mut rt);
        let [x, y, w, h] = find(&rt, "m-thread-sess_rune_spike").unwrap().target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        rt.secondary_down(x + w * 0.5, y + h * 0.5);
        rt.secondary_up(x + w * 0.5, y + h * 0.5);
        settle(&mut rt);
        assert!(
            rt.state.shell.sidebar_menu.is_some(),
            "secondary press opens the phone drawer"
        );
        tap(&mut rt, "sb-ctx-backdrop");
        assert!(
            rt.state.shell.sidebar_menu.is_none(),
            "tapping outside closes the drawer"
        );

        touch_hold(&mut rt, "m-thread-sess_rune_spike");
        assert!(rt.state.shell.sidebar_menu.is_some());
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        settle(&mut rt);
        assert!(rt.state.shell.sidebar_menu.is_none(), "Escape closes the drawer");
    }

    #[test]
    fn mobile_back_closes_the_row_drawer_before_navigating() {
        use crate::state::shell::MobileSection;
        use rune::{Key, KeyEvent, Mods};
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Home;
        state.shell.mobile_section = MobileSection::Threads;
        state.nav.sidebar.all_agents = true;
        let mut rt = Runtime::new(
            state,
            |s, cx| super::android_back(crate::views::view(s, cx), cx.keyboard_inset() > 0.0),
            (390.0, 844.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        touch_hold(&mut rt, "m-thread-sess_rune_spike");
        assert!(rt.state.shell.sidebar_menu.is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(rt.state.shell.sidebar_menu.is_none(), "Back closes the drawer");
        assert_eq!(
            rt.state.mobile_screen,
            MobileScreen::Home,
            "and stays on the same page"
        );
    }

    #[test]
    fn mobile_subagent_project_and_process_rows_offer_their_own_actions() {
        use crate::state::MobileScreen;
        use crate::state::shell::ConfirmAction;

        let clipboard = rune::clipboard::memory();
        let mut rt = threads();
        rt.use_clipboard(&clipboard);
        rt.set_touch_controls(true);

        // Subagent: same agent actions, no members action for a leaf.
        tap(&mut rt, "m-fam-sess_rune_spike");
        settle(&mut rt);
        let selected = rt.state.selected_session_id.clone();
        touch_hold(&mut rt, "m-thread-sess_review");
        assert!(find(&rt, "sb-ctx-members").is_none());
        tap(&mut rt, "sb-ctx-close");
        assert_eq!(
            rt.state.selected_session_id, selected,
            "closing asks without changing selection"
        );
        match &rt.state.shell.confirm {
            Some(crate::state::shell::ConfirmDialog {
                action: ConfirmAction::CloseSession { session_id, .. },
                ..
            }) => assert_eq!(session_id, "sess_review"),
            other => panic!("expected close confirmation, got {other:?}"),
        }
        rt.state.cancel_confirm();
        settle(&mut rt);

        // Snooze asks in the modal prompt on a phone too, with selection still untouched.
        touch_hold(&mut rt, "m-thread-sess_review");
        tap(&mut rt, "sb-ctx-snooze");
        assert!(find(&rt, "agent-snooze-reminder").is_some());
        assert_eq!(rt.state.selected_session_id, selected);
        rt.state.close_project_action();
        settle(&mut rt);

        // Rename opens the globally mounted palette on its rename page, leaving selection alone.
        touch_hold(&mut rt, "m-thread-sess_review");
        tap(&mut rt, "sb-ctx-rename");
        assert!(rt.state.nav.palette.open, "rename opens the palette");
        assert!(matches!(
            rt.state.nav.palette.page(),
            crate::state::palette::PalettePage::Rename
        ));
        assert_eq!(rt.state.selected_session_id, selected);
        rt.state.close_palette();
        settle(&mut rt);

        // Project row: project actions; Copy path, then hide from Threads.
        rt.update(|s, _| {
            s.shell.mobile_section = MobileSection::Projects;
        });
        settle(&mut rt);
        touch_hold(&mut rt, "m-proj-proj_patterm");
        for key in [
            "sb-ctx-new-conversation",
            "sb-ctx-toggle-threads",
            "sb-ctx-project-rename",
            "sb-ctx-project-logo",
            "sb-ctx-project-snooze",
            "sb-ctx-copy-path",
            "sb-ctx-project-remove",
        ] {
            assert!(find(&rt, key).is_some(), "{key} in the project drawer");
        }
        tap(&mut rt, "sb-ctx-copy-path");
        assert_eq!(clipboard.text().unwrap().as_str(), "~/Dev/patterm-desktop");
        assert_eq!(rt.state.selected_project_id.as_deref(), Some("proj_patterm"));
        assert_eq!(
            rt.state.shell.mobile_section,
            MobileSection::Projects,
            "the row did not open"
        );
        assert_eq!(rt.state.mobile_screen, MobileScreen::Home);
        touch_hold(&mut rt, "m-proj-proj_patterm");
        tap(&mut rt, "sb-ctx-toggle-threads");
        assert!(!rt.state.project_shown_in_threads("proj_patterm"));
        rt.update(|s, _| {
            s.shell.mobile_section = MobileSection::Threads;
            s.nav.sidebar.all_agents = true;
        });
        settle(&mut rt);
        assert!(
            find(&rt, "m-thread-sess_rune_spike").is_none(),
            "hidden project leaves Threads"
        );
        assert!(find(&rt, "m-thread-sess_mobile").is_some(), "other projects remain");

        // Process row: rename, copy id and close with confirmation.
        rt.update(|s, _| {
            s.shell.mobile_section = MobileSection::Terminals;
            s.mobile_screen = MobileScreen::Home;
        });
        settle(&mut rt);
        let tab = rt.state.tab;
        touch_hold(&mut rt, "m-term-proc_shell");
        assert_eq!(rt.state.tab, tab, "long press does not open the terminal");
        assert_eq!(rt.state.mobile_screen, MobileScreen::Home);
        for key in ["sb-ctx-rename", "sb-ctx-copy-id", "sb-ctx-close"] {
            assert!(find(&rt, key).is_some(), "{key} in the process drawer");
        }
        tap(&mut rt, "sb-ctx-copy-id");
        assert_eq!(clipboard.text().unwrap().as_str(), "proc_shell");
        touch_hold(&mut rt, "m-term-proc_shell");
        tap(&mut rt, "sb-ctx-close");
        match &rt.state.shell.confirm {
            Some(crate::state::shell::ConfirmDialog {
                action: ConfirmAction::CloseProcess { process_id, .. },
                ..
            }) => assert_eq!(process_id, "proc_shell"),
            other => panic!("expected process close confirmation, got {other:?}"),
        }
        rt.state.cancel_confirm();
        settle(&mut rt);
    }

    #[test]
    fn mobile_view_options_and_row_drawers_are_bottom_sheets() {
        let mut rt = threads();
        rt.set_touch_controls(true);
        tap(&mut rt, "m-view-options");
        assert!(
            find(&rt, "m-view-options-sheet").is_some(),
            "view options is a bottom drawer"
        );
        assert!(
            find(&rt, "m-view-options-pop-menu").is_none(),
            "no desktop popover on a phone"
        );
        for key in ["m-vo-day", "m-vo-project", "m-vo-sort", "m-vo-hide-working"] {
            let r = find(&rt, key).unwrap_or_else(|| panic!("{key} in the sheet")).target;
            assert!(r[3] >= 44.0, "{key} is a touch row: {r:?}");
        }
        tap(&mut rt, "m-view-options-backdrop");
        assert!(
            !rt.state.nav.sidebar.view_options_open,
            "outside tap closes the view options"
        );
        assert!(find(&rt, "m-view-options-sheet").is_none());
    }

    #[test]
    fn a_live_reorder_slides_phone_thread_rows() {
        use crate::views::sidebar::{agent_list_order, animate_agent_reorder};

        let y =
            |rt: &Runtime<AppState>, id: &str| find(rt, &format!("m-family-{id}")).unwrap().rect[1];
        for reduced in [false, true] {
            let mut rt = threads();
            rt.state.nav.sidebar.group_by_day = false;
            rt.state.nav.sidebar.sort_by_activity = true;
            // Snoozed families stay last whatever their activity.
            rt.state.sessions.iter_mut().for_each(|x| x.snooze = None);
            settle(&mut rt);
            let roots: Vec<String> = agent_list_order(&rt.state)
                .desktop
                .iter()
                .filter_map(|k| k.strip_prefix("fam:"))
                .map(str::to_owned)
                .collect();
            assert!(roots.len() >= 3, "{roots:?}");
            let (top, last) = (roots[0].clone(), roots[roots.len() - 1].clone());
            let (top0, last0) = (y(&rt, &top), y(&rt, &last));
            rt.set_system_reduced_motion(reduced);
            rt.update(|s, tx| {
                tx.instant();
                let before = agent_list_order(s);
                s.sessions.iter_mut().find(|x| x.id == last).unwrap().activity_at =
                    Some("2999-01-01T00:00:00Z".into());
                assert!(animate_agent_reorder(&before, s, tx));
            });
            let frames: Vec<(f32, f32)> = (0..90)
                .map(|_| {
                    rt.frame(1.0 / 120.0);
                    (y(&rt, &last), y(&rt, &top))
                })
                .collect();
            let end = frames[89];
            assert!((end.0 - top0).abs() < 0.01 && end.1 > end.0, "{end:?} from {top0}");
            if reduced {
                assert_eq!(frames[0], end, "reduced motion lands the reorder at once");
            } else {
                let mid = frames[0];
                assert!(
                    mid.0 < last0 - 0.5 && mid.0 > end.0 + 0.5,
                    "moved row mid-slide: {mid:?}"
                );
                assert!(
                    mid.1 > top0 + 0.01 && mid.1 < end.1 - 0.5,
                    "passed row mid-slide: {mid:?}"
                );
                assert!(
                    frames.windows(2).all(|w| w[1].0 <= w[0].0 + 0.01 && w[1].1 >= w[0].1 - 0.01),
                    "one way: {frames:?}"
                );
            }
        }
    }

    #[test]
    fn mobile_native_children_nest_open_and_keep_the_managed_parent() {
        use patterm_protocol::conversation::{NativeAgent, Task, TaskStatus};
        use rune::{Key, KeyEvent, Mods};

        let mut rt = threads();
        rt.update(|s, _| {
            s.sessions.iter_mut().find(|x| x.id == "sess_rune_spike").unwrap().native_agents = vec![
                Task {
                    native_agent: Some(NativeAgent {
                        parent_native_id: None,
                        tool_ids: vec!["mob_spawn_a".into()],
                        readable: true,
                    }),
                    id: "mob_child_a".into(),
                    label: "Mobile delegate".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Running,
                    detail: None,
                    stoppable: false,
                    stops_all: false,
                },
                Task {
                    native_agent: Some(NativeAgent {
                        parent_native_id: Some("mob_child_a".into()),
                        tool_ids: vec!["mob_spawn_b".into()],
                        readable: true,
                    }),
                    id: "mob_child_b".into(),
                    label: "Nested mobile check".into(),
                    kind: Some("subagent".into()),
                    status: TaskStatus::Failed,
                    detail: None,
                    stoppable: false,
                    stops_all: false,
                },
            ];
        });
        settle(&mut rt);
        assert!(
            find(&rt, "m-thread-native-sess_rune_spike-mob_child_a").is_none(),
            "phone families start folded"
        );
        rt.click("m-fam-sess_rune_spike");
        settle(&mut rt);
        let root = find(&rt, "m-thread-sess_rune_spike").expect("root row").target;
        let child_a = find(&rt, "m-thread-native-sess_rune_spike-mob_child_a")
            .expect("native child row")
            .target;
        assert!(child_a[0] > root[0] + 15.0, "native child indents under the session");
        assert!(child_a[1] > root[1], "native child sits below its parent");
        assert!(
            find(&rt, "m-thread-native-sess_rune_spike-mob_child_b").is_none(),
            "nested native row stays folded"
        );

        rt.click("m-fam-native:sess_rune_spike:mob_child_a");
        for _ in 0..18 {
            rt.frame(1.0 / 60.0);
        }
        settle(&mut rt);
        let child_b = find(&rt, "m-thread-native-sess_rune_spike-mob_child_b")
            .expect("nested native child row")
            .target;
        assert!(
            child_b[0] > child_a[0] + 15.0,
            "native grandchild indents under its native parent"
        );
        assert_eq!(child_b[3], super::PHONE_MEMBER_H);

        tap(&mut rt, "m-thread-native-sess_rune_spike-mob_child_b");
        assert_eq!(rt.state.selected_native_agent(), Some("mob_child_b"));
        assert_eq!(
            rt.state.selected_session_id.as_deref(),
            Some("sess_rune_spike"),
            "active session stays the managed parent"
        );
        rt.state.open_mobile_home();
        rt.set_touch_controls(true);
        settle(&mut rt);
        touch_hold(&mut rt, "m-thread-native-sess_rune_spike-mob_child_b");
        assert!(
            rt.state.shell.sidebar_menu.is_none(),
            "native rows have no managed hold drawer"
        );
        rt.state.open_mobile_home();
        settle(&mut rt);

        rt.on_key = Some(crate::app_on_key);
        rt.focus_by_role("button", "Nested mobile check");
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.selected_native_agent(), Some("mob_child_b"));
    }
}
