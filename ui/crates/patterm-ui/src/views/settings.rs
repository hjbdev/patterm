//! Settings surface (`SettingsPage.vue` + `SettingsPanel` / `SettingsSection` / `SettingsRow` /
//! `SettingsItem`), matching Penpot Page 05 Section 3:
//! - a 208px section rail with group headings (desktop) or a back-nav section list (phone),
//! - a scrolling `max-w 760` panel: 15/600 title, caption description, `border-b white/6`,
//! - sections divided by `divide-y white/6`, each with a 168px heading column when wide,
//! - list sections framed `rounded-lg border white/6` with `divide-y` item rows,
//! - a "Search settings" field atop the rail that filters its sections by title, group and
//!   keywords and stacks the matching pages, as `SettingsPage.vue` does.

pub mod figures;
mod history;
mod sandboxes;
mod usage;

use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::notifications::{DeliveryLevel, NotificationUrgency};
use patterm_protocol::settings::{DiffViewer, TerminalFontPreset, UiFontPreset};
use patterm_protocol::status_labels::StatusLabelColor;
use patterm_protocol::updates::UpdateStatus;
use rune::{Color, Cx, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{Badge, BadgeVariant, ComboboxOption, Kit, Placement, TextArea, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, faces, icons, r, status_label_palette, sz, ty};
use crate::views::host_picker;
use rune::{Key, KeyEvent, Tx};

use crate::state::hosts::HostList;
use crate::state::settings::{
    CONVERSATION_BREAKOUTS, CONVERSATION_WIDTHS, IDLE_COMPACTION_HARNESSES, LICENCE_TEXT,
    NOTIFICATION_SOURCES, STATUS_LABEL_LIMIT, SettingsConfirm, SettingsSection, TERMINAL_FONTS,
    UI_FONTS, bounded_value, idle_compaction_on, idle_minutes_for, sections_for_host, source_level,
    wire_name,
};
use crate::state::{AppState, ConnState};

mod access;
mod auto_mode;
mod bots;
mod mcp;
mod notifications;
mod presets;
mod summaries;
mod telemetry;
mod updates;

/// Desktop section rail width (`sm:w-56`, including its `pr-5` and right border).
const NAV_W: f32 = 224.0;
/// The panel's widest measure (`max-w-3xl`).
const PANEL_MAX_W: f32 = 768.0;
/// The centred page container (`max-w-5xl`), its `sm:px-6` and the `sm:gap-10` between the
/// rail and the panel (`SettingsPage.vue:13`).
const PAGE_MAX_W: f32 = 1024.0;
const PAGE_PX: f32 = 24.0;
const PAGE_GAP: f32 = 40.0;
/// `SettingsSection` heading column at `@container(min-width:40rem)`.
const HEADING_W: f32 = 168.0;

/// How wide the settings panel lays out, so sections and rows pick their columns like
/// Vue's container queries.
#[derive(Clone, Copy)]
struct Fit {
    mobile: bool,
    /// Sections put their heading in a 168px column.
    wide: bool,
    /// Rows put wide controls beside their label; item actions sit inline.
    roomy: bool,
}

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let (w, _) = cx.window_size();
    let panel_w = if mobile {
        w - 12.0 - 32.0
    } else {
        // Standalone full-screen card (`mx-2 mb-2` = 16px horizontal inset), then the
        // centred container less its padding, the rail and the gap.
        let page = (w - 16.0).min(PAGE_MAX_W);
        (page - 2.0 * PAGE_PX - NAV_W - PAGE_GAP).min(PANEL_MAX_W)
    };
    let fit = Fit {
        mobile,
        wide: panel_w >= 600.0,
        roomy: panel_w >= 440.0,
    };

    let body = if mobile {
        if s.settings.mobile_list_open {
            mobile_list(s, k)
        } else {
            col()
                .key("settings-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(col().w_full().px(16.0).pt(4.0).pb(40.0).child(panel(
                    s,
                    s.settings.section,
                    cx,
                    k,
                    fit,
                    layer,
                )))
        }
    } else {
        // One scroller for the page, as Vue's: the rail sticks to its top while the
        // panel scrolls, both inside a centred `max-w-5xl px-6 pt-6 pb-10` row.
        col()
            .key("settings-scroll")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec::default())
            .child(
                col().w_full().min_w(0.0).items_center().child(
                    row()
                        .key("settings-page")
                        .w_full()
                        .max_w(PAGE_MAX_W)
                        .px(PAGE_PX)
                        .pt(24.0)
                        .pb(40.0)
                        .gap(PAGE_GAP)
                        .items_start()
                        .child(nav_rail(s, k, layer))
                        .child(
                            col()
                                .key("settings-content")
                                .grow(1.0)
                                .min_w(0.0)
                                .max_w(PANEL_MAX_W)
                                .child(if s.settings.searching() {
                                    search_results(s, cx, k, fit, layer)
                                } else {
                                    panel(s, s.settings.section, cx, k, fit, layer)
                                }),
                        ),
                ),
            )
    };

    col()
        .key("settings-root")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .on_key_preview(slash_focuses_search)
        .children(mobile.then(|| header(s, true, k, layer)))
        .child(body)
}

/// `/` jumps to the rail's search unless a settings field is taking text.
fn slash_focuses_search(st: &mut AppState, ev: &KeyEvent, _: &mut Tx) -> bool {
    let slash = matches!(&ev.key, Key::Text(t) if t == "/");
    if !slash || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || st.settings_text_focused() {
        return false;
    }
    if st.has_blocking_modal() {
        return false;
    }
    st.settings_focus_search();
    true
}

/// Every matching page stacked, or a no-results note (`SettingsPage.vue` search mode).
fn search_results(s: &AppState, cx: &Cx<AppState>, k: &Kit, fit: Fit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let hits = shown_sections(s);
    if hits.is_empty() {
        return col()
            .key("settings-search-empty")
            .w_full()
            .py(64.0)
            .gap(4.0)
            .items_center()
            .child(
                text(format!("No settings match “{}”", s.settings.search.text.trim()))
                    .font(ty::body())
                    .color(c.primary)
                    .wrap(),
            )
            .child(
                text("Try another word, such as font, push, password, or model.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            );
    }
    col()
        .key("settings-search-results")
        .w_full()
        .gap(48.0)
        .children(hits.into_iter().map(|section| panel(s, section, cx, k, fit, layer)))
}

/// The rail's "Search settings" field with its `/` keycap (`SettingsPage.vue`).
fn search_field(s: &AppState, k: &Kit) -> El {
    let c = ds::c();
    let mut field = TextInput::new(&s.settings.search)
        .placeholder("Search settings")
        .label("Search settings")
        .leading_icon(&icons::SEARCH)
        .leading_icon_size(14.0)
        .width(None)
        .height(32.0)
        .on_edit(|st: &mut AppState| &mut st.settings.search)
        .on_change(|st: &mut AppState, _| st.settings_search_changed())
        .on_key(|st: &mut AppState, ev: &KeyEvent, _| {
            if ev.key == Key::Escape && !st.settings.search.text.is_empty() {
                st.settings_clear_search();
                return true;
            }
            false
        });
    if s.settings.search.text.is_empty() {
        field = field.trailing(
            // `rounded border border-white/10 px-1.5 font-mono text-[10px]`.
            text("/")
                .key("settings-search-keycap")
                .px(6.0)
                .radius(r::BASE)
                .border(1.0, Color::WHITE.alpha(0.10))
                .font(rune::TextStyle::new(10.0, 400.0).mono().lh(14.0))
                .color(c.text_muted)
                .single_line(),
        );
    } else {
        field = field.trailing(
            row()
                .key("settings-search-clear")
                .role("button")
                .label("Clear search")
                .focusable(true)
                .w(20.0)
                .h(20.0)
                .radius(r::SM)
                .center()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState| st.settings_clear_search())
                .child(icon(&icons::CLOSE, 14.0).color(c.text_muted)),
        );
    }
    field.build(k).key("settings-search").w_full()
}

/// The rail's pages for the search and the chosen host: a paired host offers only the pages
/// that follow it.
fn shown_sections(s: &AppState) -> Vec<SettingsSection> {
    sections_for_host(&s.settings.search.text, s.settings.host.selected().is_some())
}

/// `SettingsPage.vue`'s Host select: This host, each connected paired host, and the chosen
/// host marked offline. `None` without paired hosts.
fn settings_host_picker(s: &AppState, k: &Kit, layer: &mut Vec<El>, mobile: bool) -> Option<El> {
    let choose = |st: &mut AppState, host, _: &mut Tx| st.settings_choose_host(host);
    host_picker::host_picker(
        "settings-host",
        s,
        HostList::Connected,
        &s.settings.host,
        |st: &mut AppState| &mut st.settings.host,
        choose,
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    )
}

fn header(s: &AppState, mobile: bool, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let in_page = mobile && !s.settings.mobile_list_open;
    let mut bar = row()
        .key("settings-header")
        .w_full()
        .h(if mobile { 52.0 } else { 44.0 })
        .pl(if mobile { 4.0 } else { 16.0 })
        .pr(16.0)
        .gap(6.0)
        .center_y();
    if in_page {
        bar = bar.child(
            components::touch_icon_button(
                "settings-back",
                "All settings",
                icon(&icons::ARROW_LEFT, 18.0).color(c.primary),
            )
            .on_press(|st: &mut AppState| st.settings.mobile_list_open = true),
        );
    } else if mobile {
        bar = bar.child(crate::views::mobile::mobile_back_button());
    }
    let title = if in_page {
        s.settings.section.label()
    } else {
        "Settings"
    };
    bar.child(
        text(title)
            .font(ty::sidebar_title())
            .color(c.primary)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    )
    .children(settings_host_picker(s, k, layer, mobile))
    .children(
        conn_hint(s).map(|hint| text(hint).font(ty::caption()).color(c.text_muted).single_line()),
    )
}

fn conn_hint(s: &AppState) -> Option<&'static str> {
    match s.conn {
        ConnState::Demo => Some("Offline demo"),
        ConnState::Live => None,
        _ => Some("Not connected"),
    }
}

// ── Navigation ────────────────────────────────────────────────────────────

fn nav_rail(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    // `sm:gap-0`: items sit flush; group headings carry the spacing.
    let mut list = col().w_full().gap(0.0);
    let mut last_group = "";
    for section in shown_sections(s) {
        if section.group() != last_group {
            let first = last_group.is_empty();
            last_group = section.group();
            list = list.child(
                text(last_group)
                    .px(12.0)
                    .pt(if first { 0.0 } else { 12.0 })
                    .pb(4.0)
                    .font(ty::label_11())
                    .color(c.text_muted.alpha(0.7))
                    .single_line(),
            );
        }
        list = list.child(nav_item(s, section, false));
    }
    // `sm:sticky sm:top-0 sm:w-56 sm:self-start sm:border-r sm:border-white/5 sm:pr-5`.
    col()
        .key("settings-nav")
        .role("navigation")
        .label("Settings")
        .w(NAV_W)
        .shrink_by(0.0)
        .pr(20.0)
        .gap(12.0)
        .fill(c.surface)
        .border_sides([0.0, 1.0, 0.0, 0.0], Color::WHITE.alpha(0.05))
        .sticky_top(0.0)
        .children(settings_host_picker(s, k, layer, false))
        .child(search_field(s, k))
        .child(list)
}

fn section_icon(section: SettingsSection) -> &'static rune::Icon {
    match section {
        SettingsSection::LookAndFeel => &icons::PALETTE,
        SettingsSection::Conversations => &icons::MESSAGES_SQUARE,
        SettingsSection::Terminal => &icons::SQUARE_TERMINAL,
        SettingsSection::Harnesses => &icons::CPU,
        SettingsSection::Bots => &icons::BOT,
        SettingsSection::AutoMode => &icons::SHIELD_CHECK,
        SettingsSection::AutoSummaries => &icons::SCROLL_TEXT,
        SettingsSection::IdleCompaction => &icons::MINIMIZE_2,
        SettingsSection::StatusLabels => &icons::TAG,
        SettingsSection::Figures => &icons::CHART_COLUMN,
        SettingsSection::Notifications => &icons::BELL,
        SettingsSection::History => &icons::HISTORY,
        SettingsSection::Usage => &icons::GAUGE,
        SettingsSection::McpServers => &icons::PLUG,
        SettingsSection::Hosts => &icons::SERVER,
        SettingsSection::RemoteAccess => &icons::KEY_ROUND,
        SettingsSection::Sandboxes => &icons::CUBE,
        SettingsSection::About => &icons::INFO,
        SettingsSection::Telemetry => &icons::ACTIVITY,
    }
}

fn nav_item(s: &AppState, section: SettingsSection, mobile: bool) -> El {
    let c = ds::c();
    let active = !mobile && s.settings.section == section;
    let hint = nav_hint(s, section);
    // `aria-[current=page]:bg-white/[0.07]`, `hover:bg-white/[0.04]`.
    let active_fill = Color::WHITE.alpha(0.07);
    row()
        .key(format!("settings-nav-{}", section.slug()))
        .role(if mobile { "button" } else { "tab" })
        .label(section.label())
        .focusable(true)
        .w_full()
        .h(if mobile { sz::PHONE_ROW_H } else { 32.0 })
        .px(12.0)
        .gap(10.0)
        .radius(r::MD)
        .center_y()
        .fill(if active {
            active_fill
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active {
            active_fill
        } else {
            Color::WHITE.alpha(0.04)
        })
        .press_fill(active_fill)
        // The current page's `2×16` bar, pinned to the item's left edge.
        .children(active.then(|| {
            el().key("settings-active-bar")
                .pin(Some(0.0), Some(8.0), None, None)
                .w(2.0)
                .h(16.0)
                .radius(r::FULL)
                .fill(Color::WHITE.alpha(0.75))
        }))
        .press_scale(0.98)
        .on_press(move |st: &mut AppState| st.settings_select(section))
        .child(icon(section_icon(section), 16.0).color(if active {
            c.primary
        } else {
            c.text_muted
        }))
        .child(
            text(section.label())
                .font(if active {
                    ty::tool_row_medium()
                } else {
                    ty::tool_row()
                })
                .color(if active || mobile {
                    c.primary
                } else {
                    c.text_muted
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(
            hint.map(|h| text(h).font(ty::phone_tab(false)).color(c.text_muted_80).single_line()),
        )
        .children(mobile.then(|| icon(&icons::CHEVRON_RIGHT, 14.0).color(c.text_muted)))
}

/// Muted count beside a rail item (`useSettingsNavHints`).
fn nav_hint(s: &AppState, section: SettingsSection) -> Option<String> {
    let st = &s.settings;
    match section {
        SettingsSection::StatusLabels if !st.labels.is_empty() => Some(st.labels.len().to_string()),
        SettingsSection::Bots if !st.bots.is_empty() => Some(st.bots.len().to_string()),
        SettingsSection::McpServers if !st.mcp.servers.is_empty() => {
            Some(st.mcp.servers.len().to_string())
        }
        SettingsSection::Hosts => st
            .hosts
            .as_ref()
            .filter(|h| !h.peers.is_empty())
            .map(|h| h.peers.len().to_string()),
        SettingsSection::About
            if st.host.selected().is_none()
                && st
                    .updates
                    .state
                    .as_ref()
                    .is_some_and(|state| state.status == UpdateStatus::Available) =>
        {
            Some("Update".into())
        }
        SettingsSection::RemoteAccess => st.access.nav_hint(st.remote.as_ref()).map(str::to_owned),
        SettingsSection::Sandboxes => st.sandboxes.view.as_ref().and_then(|v| {
            if v.active_count > 0 {
                Some(v.active_count.to_string())
            } else if v.settings.enabled {
                Some("On".into())
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn mobile_list(s: &AppState, k: &Kit) -> El {
    let c = ds::c();
    let mut list = col()
        .w_full()
        .gap(2.0)
        .px(8.0)
        .pb(32.0)
        .child(row().w_full().px(4.0).pt(4.0).pb(4.0).child(search_field(s, k)));
    let sections = shown_sections(s);
    if sections.is_empty() {
        list = list.child(
            text(format!("No settings match “{}”", s.settings.search.text.trim()))
                .key("settings-search-empty")
                .px(12.0)
                .pt(14.0)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    let mut last_group = "";
    for section in sections {
        if section.group() != last_group {
            last_group = section.group();
            list = list.child(
                text(last_group)
                    .px(12.0)
                    .pt(14.0)
                    .pb(4.0)
                    .font(ty::compact_125())
                    .color(c.text_muted)
                    .single_line(),
            );
        }
        list = list.child(nav_item(s, section, true));
    }
    col()
        .key("settings-mobile-list")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(list)
}

#[cfg(not(target_arch = "wasm32"))]
const TERMINAL_DESCRIPTION: &str = "Fonts are bundled with Patterm, except the installed Nerd Font option, which falls back to JetBrains Mono. Custom uses fonts installed on this device. Font changes resize running terminals.";
#[cfg(target_arch = "wasm32")]
const TERMINAL_DESCRIPTION: &str = "Fonts are bundled with Patterm. A browser can’t use fonts installed on your device, so those options fall back to JetBrains Mono. Font changes resize running terminals.";

// ── Panel primitives ──────────────────────────────────────────────────────

fn panel(
    s: &AppState,
    section: SettingsSection,
    cx: &Cx<AppState>,
    k: &Kit,
    fit: Fit,
    layer: &mut Vec<El>,
) -> El {
    if let Some(host) = s.settings.host.selected()
        && !s.host_connected(HostList::Connected, host)
    {
        return settings_panel(
            section,
            section.label(),
            &format!("{host} is offline. Reconnect to edit these settings."),
            None,
            None,
            vec![],
            fit,
        );
    }
    if section == SettingsSection::Notifications {
        return notifications::panel(s, k, fit);
    }
    if section == SettingsSection::Bots {
        return bots::panel(s, k, fit, layer);
    }
    let (title, description, actions, sections): (&str, &str, Option<El>, Vec<El>) = match section {
        SettingsSection::Bots => unreachable!("handled above"),
        SettingsSection::LookAndFeel => (
            "Look & feel",
            "Workspace projects, the interface font and diff review. Changes apply as soon as you make them.",
            None,
            look_sections(s, k, fit, layer),
        ),
        SettingsSection::Conversations => (
            "Conversations",
            "Text size, reading width, and wide media in agent conversations. Changes apply as soon as you make them.",
            None,
            conversation_sections(s, k, fit),
        ),
        SettingsSection::Terminal => (
            "Terminal",
            TERMINAL_DESCRIPTION,
            None,
            terminal_sections(s, k, fit, layer),
        ),
        SettingsSection::AutoMode => (
            "Auto mode",
            "Built-in central permission approver across Claude Code, Codex, Antigravity, OpenCode, and code-mode MCP tools.",
            None,
            auto_mode::auto_mode_sections(s, k, fit),
        ),
        SettingsSection::AutoSummaries => (
            "Auto-summaries",
            "Conversation recaps that retain earlier goals and decisions, without interrupting the agent.",
            None,
            summaries::summary_sections(s, k, fit, layer),
        ),
        SettingsSection::IdleCompaction => (
            "Idle compaction",
            "Compacts an idle Integrated agent once, just before its prompt cache expires. The compaction reads the conversation from the cache, so your next message starts from a short summary instead of caching the whole conversation again. Only a new turn makes the agent eligible again, and changing its model skips the compaction until the next turn.",
            None,
            idle_compaction_sections(s, k, fit),
        ),
        SettingsSection::RemoteAccess => (
            "Remote access",
            "Who can open Patterm in a browser. Only your account on this machine can connect; other accounts here are refused.",
            None,
            access::remote_sections(s, fit, k, layer),
        ),
        SettingsSection::Sandboxes => (
            "Sandboxes",
            sandboxes::DESCRIPTION,
            None,
            sandboxes::sections(s, k, fit),
        ),
        SettingsSection::StatusLabels => (
            "Status labels",
            "A status label says why an agent is waiting, such as for a review or for CI. Agents pin one on themselves while they wait, and you can pin one from an agent's menu.",
            None,
            label_sections(s, k, fit),
        ),
        SettingsSection::Figures => (
            "Figures",
            "Agents can show charts, tables, diagrams, mockups, and questions in their replies as native figures, with figure_render. Each figure runs in a sandboxed VM that cannot reach Patterm or your files.",
            None,
            figures::figure_sections(s, cx, k, fit),
        ),
        SettingsSection::Harnesses => (
            "Harnesses",
            "The agent CLIs Patterm found on this host, the models each one lists, and the presets the launch menu offers.",
            Some(
                forms::compact_outline_button(
                    if s.settings.models_refreshing {
                        "Rescanning…"
                    } else {
                        "Rescan"
                    },
                    s.settings.models_refreshing,
                    |st: &mut AppState| st.settings_refresh_models(),
                    k,
                )
                .key("settings-models-refresh"),
            ),
            presets::harness_sections(s, k, fit),
        ),
        SettingsSection::McpServers => (
            "MCP servers",
            "Servers added here are given to every agent Patterm starts, in addition to the agents’ own configuration. Changes apply to agents started afterwards.",
            mcp::panel_actions(s, k),
            mcp::sections(s, k, fit),
        ),
        SettingsSection::Hosts => (
            "Hosts",
            "Pair Patterm on another machine to see all of its projects and agents here. Optionally link matching repositories to combine them into one project and let agents message across machines.",
            access::host_actions(s, k),
            access::host_sections(s, fit, k, layer),
        ),
        SettingsSection::Notifications => (
            "Notifications",
            "Which events reach you, and how far each goes: only in the app, or also on the desktop and subscribed phones.",
            None,
            notification_sections(s, k, fit),
        ),
        SettingsSection::History => (
            "Conversation history",
            "Patterm imports conversations from every agent CLI it finds on this host, so you can search and resume them. New conversations import automatically.",
            None,
            history::sections(s, k, fit, layer),
        ),
        SettingsSection::Usage => (
            "Usage",
            "What each subscription costs, so the Usage page can compare it with what its quota buys at API prices. Leave a price empty to skip that comparison.",
            None,
            usage::sections(s, k, fit),
        ),
        SettingsSection::About => (
            "About",
            "Version, updates and licences. This page works offline.",
            None,
            about_sections(s, k, fit),
        ),
        SettingsSection::Telemetry => (
            "Usage telemetry",
            telemetry::DESCRIPTION,
            None,
            telemetry::sections(s, k, fit),
        ),
    };
    let error = match section {
        SettingsSection::About => {
            s.settings.updates.error.clone().or_else(|| s.settings.error.clone())
        }
        SettingsSection::Telemetry => s.settings.telemetry.error.clone(),
        SettingsSection::Sandboxes => s.settings.sandboxes.error.clone(),
        _ => s.settings.error.clone(),
    };
    settings_panel(section, title, description, actions, error, sections, fit)
}

/// `SettingsPanel.vue`: title + description header (`border-b white/6 pb-5`), then sections
/// divided by `divide-y white/6`.
fn settings_panel(
    section: SettingsSection,
    title: &str,
    description: &str,
    actions: Option<El>,
    error: Option<String>,
    sections: Vec<El>,
    fit: Fit,
) -> El {
    let c = ds::c();
    let heading = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .children((!fit.mobile).then(|| {
            text(title.to_owned()).font(ty::sidebar_title()).color(c.primary).single_line()
        }))
        .child(
            text(description.to_owned())
                .font(ty::caption())
                .color(c.text_muted)
                .max_w(576.0)
                .wrap(),
        );
    let head = if fit.roomy {
        row().w_full().gap(16.0).items_start().child(heading).children(actions)
    } else {
        col()
            .w_full()
            .gap(12.0)
            .child(heading)
            .children(actions.map(|a| row().child(a)))
    };

    let mut stack = col()
        .key(format!("settings-panel-{}", section.slug()))
        .w_full()
        .min_w(0.0)
        .child(
            col()
                .w_full()
                .pb(20.0)
                .gap(8.0)
                .child(head)
                .children(error.map(components::error_line)),
        )
        .child(divider());
    let count = sections.len();
    for (i, sec) in sections.into_iter().enumerate() {
        stack = stack.child(sec);
        if i + 1 < count {
            stack = stack.child(divider());
        }
    }
    stack
}

fn divider() -> El {
    el().w_full().h(1.0).fill(ds::c().border_shell)
}

/// `SettingsSection.vue`: heading column (168px) beside the content when wide, stacked otherwise.
fn settings_section(
    key: &str,
    title: &str,
    description: Option<&str>,
    actions: Option<El>,
    content: El,
    fit: Fit,
) -> El {
    let c = ds::c();
    let heading = col()
        .min_w(0.0)
        .gap(4.0)
        .child(text(title.to_owned()).font(ty::tool_row_medium()).color(c.primary).wrap())
        .children(
            description.map(|d| text(d.to_owned()).font(ty::caption()).color(c.text_muted).wrap()),
        )
        .children(actions.map(|a| row().pt(8.0).gap(8.0).child(a)));
    if fit.wide {
        row()
            .key(format!("settings-section-{key}"))
            .w_full()
            .py(28.0)
            .gap(32.0)
            .items_start()
            .child(heading.w(HEADING_W))
            .child(content.grow(1.0).min_w(0.0))
    } else {
        col()
            .key(format!("settings-section-{key}"))
            .w_full()
            .py(24.0)
            .gap(16.0)
            .child(heading.w_full())
            .child(content.w_full())
    }
}

/// `SettingsRow.vue`: 13px label + caption description; switches stay beside the label,
/// wider controls drop below it in narrow columns.
fn settings_row(
    label: &str,
    description: Option<String>,
    control: El,
    toggle: bool,
    fit: Fit,
) -> El {
    settings_row_with(label, description, None, control, toggle, fit)
}

/// [`settings_row`] with a note, such as an error, under its description.
fn settings_row_with(
    label: &str,
    description: Option<String>,
    below: Option<El>,
    control: El,
    toggle: bool,
    fit: Fit,
) -> El {
    let c = ds::c();
    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(label.to_owned()).font(ty::tool_row()).color(c.primary).wrap())
        .children(description.map(|d| text(d).font(ty::caption()).color(c.text_muted).wrap()))
        .children(below);
    if toggle || fit.roomy {
        row()
            .w_full()
            .gap(if toggle { 16.0 } else { 24.0 })
            .center_y()
            .child(left)
            .child(control)
    } else {
        col().w_full().gap(10.0).child(left).child(control)
    }
}

/// `SettingsSection list`: `rounded-lg border white/6` with `divide-y white/6` items.
fn settings_list(key: &str, items: Vec<El>, empty: &str) -> El {
    let c = ds::c();
    let mut frame = col()
        .key(format!("settings-list-{key}"))
        .w_full()
        .radius(r::LG)
        .border(1.0, c.border_shell);
    if items.is_empty() {
        return frame.child(
            text(empty.to_owned())
                .px(14.0)
                .py(12.0)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    let count = items.len();
    for (i, item) in items.into_iter().enumerate() {
        frame = frame.child(item);
        if i + 1 < count {
            frame = frame.child(divider());
        }
    }
    frame
}

/// A settings list item: `main` with its actions and trailing control beside it when roomy, or
/// the actions on their own line below.
fn item_shell(key: String, main: El, actions: Vec<El>, control: Option<El>, fit: Fit) -> El {
    let actions_row =
        (!actions.is_empty()).then(|| row().gap(2.0).center_y().flex_wrap().children(actions));
    let header = if fit.roomy {
        row()
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(12.0)
            .center_y()
            .child(main)
            .children(actions_row)
            .children(control)
    } else {
        col()
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(6.0)
            .child(row().w_full().gap(12.0).center_y().child(main).children(control))
            .children(actions_row.map(|actions| actions.ml(-8.0)))
    };
    col().key(key).w_full().min_w(0.0).child(header)
}

/// `SettingsItem.vue`: title row, truncated meta, and actions inline when roomy or on their own
/// line below otherwise; an optional trailing control (switch).
fn settings_item(
    key: String,
    title: El,
    meta: Option<String>,
    actions: Vec<El>,
    control: Option<El>,
    fit: Fit,
) -> El {
    let c = ds::c();
    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(title)
        .children(meta.map(|m| text(m).font(ty::caption()).color(c.text_muted).truncate()));
    item_shell(key, main, actions, control, fit)
}

fn item_title(name: String) -> El {
    text(name)
        .font(ty::tool_row_medium())
        .color(ds::c().primary)
        .min_w(0.0)
        .truncate()
}

fn subtle_badge(label: &str, k: &Kit) -> El {
    Badge::new(label.to_owned()).variant(BadgeVariant::Subtle).build(k)
}

fn field(label: &str, control: El) -> El {
    col().w_full().gap(6.0).child(forms::field_label(label)).child(control)
}

fn input(edit: &rune::TextEdit, placeholder: &str, label: &str) -> TextInput {
    TextInput::new(edit)
        .placeholder(placeholder.to_owned())
        .label(label.to_owned())
        .width(None)
        .height(32.0)
}

/// A form-field trigger for a searchable select (`SelectTrigger.vue`: `h-8`, 1px `#27272A`,
/// `rounded-md`, 12px text, chevron).
fn field_trigger(label: &str, width: f32) -> El {
    let c = ds::c();
    row()
        .role("button")
        .focusable(true)
        .label(label.to_owned())
        .w(width)
        .h(sz::BTN_SM)
        .px(12.0)
        .gap(8.0)
        .radius(r::MD)
        .center_y()
        .border(1.0, c.border)
        .hover_fill(c.row_hover)
        .press_scale(0.99)
        .child(
            text(label.to_owned())
                .font(ty::compact())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(c.text_muted))
}

/// `rounded-lg bg-white/[0.03] px-3 py-3` font preview.
fn preview_box(title: &str, sub: &str, mono: Option<rune::Family>) -> El {
    let c = ds::c();
    let (title_font, sub_font) = match mono {
        Some(family) => (ty::mono().family(family), ty::mono_xs().family(family)),
        None => (ty::body(), ty::caption()),
    };
    col()
        .w_full()
        .padding(12.0)
        .gap(4.0)
        .radius(r::LG)
        .fill(c.row_hover)
        .child(text(title.to_owned()).font(title_font).color(c.primary).wrap())
        .child(text(sub.to_owned()).font(sub_font).color(c.text_muted).wrap())
}

/// What a font picker says under its label: the font standing in for one that isn't here.
fn font_note(pick: Option<&crate::fonts::Pick>, custom: bool) -> Option<String> {
    if let Some((pick, missing)) = pick.and_then(|pick| Some((pick, pick.missing.as_ref()?))) {
        let why = if cfg!(target_arch = "wasm32") {
            "can’t be used in a browser"
        } else {
            "isn’t installed on this device"
        };
        return Some(format!("{missing} {why}, so {} is shown.", pick.family));
    }
    custom.then(|| {
        if cfg!(target_arch = "wasm32") {
            "Only fonts bundled with Patterm work in a browser. Press Enter to apply.".into()
        } else {
            "Use the name of a font installed on this device. Press Enter to apply.".into()
        }
    })
}

/// A `− 14 px +` stepper for a whole-pixel size between `min` and `max`.
fn stepper(
    key: &str,
    label: &str,
    value: u8,
    min: u8,
    max: u8,
    k: &Kit,
    on_set: impl Fn(&mut AppState, u8) + Clone + 'static,
) -> El {
    let c = ds::c();
    let down = on_set.clone();
    row()
        .key(key.to_owned())
        .role("group")
        .label(label.to_owned())
        .gap(6.0)
        .center_y()
        .child(forms::xs_secondary_button(
            "−",
            value <= min,
            move |st: &mut AppState| down(st, value.saturating_sub(1).max(min)),
            k,
        ))
        .child(text(format!("{value} px")).font(ty::compact()).color(c.text_soft).single_line())
        .child(forms::xs_secondary_button(
            "+",
            value >= max,
            move |st: &mut AppState| on_set(st, value.saturating_add(1).min(max)),
            k,
        ))
}

// ── Look & feel ───────────────────────────────────────────────────────────

fn look_sections(s: &AppState, k: &Kit, fit: Fit, layer: &mut Vec<El>) -> Vec<El> {
    let a = &s.settings.appearance;
    let trigger_w = if fit.roomy { 224.0 } else { 260.0 };

    let projects = settings_section(
        "projects",
        "Projects",
        Some("Which project lists show in the sidebar."),
        None,
        settings_row(
            "Personal project",
            Some("List a project for agents outside any repository. Turned off, it still shows while something runs there or you have no other projects.".into()),
            forms::switch_only(
                a.personal_project,
                "Personal project",
                false,
                |st: &mut AppState| {
                    let on = !st.settings.appearance.personal_project;
                    st.settings_set_personal_project(on);
                },
                k,
            ),
            true,
            fit,
        ),
        fit,
    );

    let ui_options: Vec<ComboboxOption> = UI_FONTS
        .iter()
        .map(|(p, label)| ComboboxOption::new(wire_name(p), *label))
        .collect();
    let ui_label = UI_FONTS
        .iter()
        .find(|(p, _)| *p == a.ui_font.preset)
        .map(|(_, l)| *l)
        .unwrap_or("Inter");
    let ui_current = wire_name(&a.ui_font.preset);
    let ui_trigger = field_trigger(ui_label, trigger_w);
    let choose_ui_font = |st: &mut AppState, val: &str, _: &mut Tx| st.settings_set_ui_font(val);
    let ui_select = components::searchable_select(
        "settings-ui-font",
        &s.settings.ui_font_combo,
        &ui_options,
        |st: &mut AppState| &mut st.settings.ui_font_combo,
        Some(ui_current.as_str()),
        "Interface font",
        "Search fonts…",
        trigger_w,
        Placement::BottomEnd,
        Some(ui_trigger),
        None,
        choose_ui_font,
        k,
        layer,
        fit.mobile.then(|| s.sheet_bottom_inset()),
    );
    // `SettingsSection` content is `space-y-5`.
    let mut ui_col = col().w_full().gap(20.0).child(settings_row(
        "Font",
        font_note(s.typefaces.interface(), a.ui_font.preset == UiFontPreset::Custom),
        ui_select,
        false,
        fit,
    ));
    if a.ui_font.preset == UiFontPreset::Custom {
        ui_col = ui_col.child(
            row().w_full().child(
                input(
                    &s.settings.ui_font_custom,
                    "Aptos, ui-sans-serif, system-ui",
                    "Custom interface font family",
                )
                .on_edit(|st: &mut AppState| &mut st.settings.ui_font_custom)
                .on_submit(|st: &mut AppState, _| st.settings_sync_custom_fonts(true))
                .on_blur(|st: &mut AppState, _| st.settings_sync_custom_fonts(true))
                .build(k)
                .key("settings-ui-font-custom")
                .max_w(384.0),
            ),
        );
    }
    ui_col = ui_col.child(
        preview_box(
            "A space for your next idea.",
            "Projects, agents, and everything in between.",
            None,
        )
        .key("settings-ui-preview"),
    );
    let interface = settings_section(
        "interface",
        "Interface",
        Some("Font for tabs, menus, and project views."),
        None,
        ui_col,
        fit,
    );

    let diff_idx = match a.diff_viewer {
        DiffViewer::Drawer => 0,
        DiffViewer::Deck => 1,
    };
    let diff_desc = match a.diff_viewer {
        DiffViewer::Drawer => "Browse changed files in a tree beside the open file.",
        DiffViewer::Deck => "Step through each changed file as a card, one at a time.",
    };
    let diff = settings_section(
        "diff",
        "Diff review",
        Some("How a worktree's changes open from the session sidebar."),
        None,
        settings_row(
            "Layout",
            Some(diff_desc.into()),
            forms::segmented(
                &["File tree", "Review deck"],
                Some(diff_idx),
                "Diff review layout",
                false,
                |st: &mut AppState, i, _| {
                    st.settings_set_diff_viewer(if i == 0 {
                        DiffViewer::Drawer
                    } else {
                        DiffViewer::Deck
                    })
                },
            )
            .key("settings-diff-layout"),
            false,
            fit,
        ),
        fit,
    );
    vec![projects, interface, diff]
}

// ── Terminal ──────────────────────────────────────────────────────────────

fn terminal_sections(s: &AppState, k: &Kit, fit: Fit, layer: &mut Vec<El>) -> Vec<El> {
    let a = &s.settings.appearance;
    let trigger_w = if fit.roomy { 224.0 } else { 260.0 };
    let term_options: Vec<ComboboxOption> = TERMINAL_FONTS
        .iter()
        .map(|(p, label)| ComboboxOption::new(wire_name(p), *label))
        .collect();
    let term_label = TERMINAL_FONTS
        .iter()
        .find(|(p, _)| *p == a.terminal_font.preset)
        .map(|(_, l)| *l)
        .unwrap_or("JetBrains Mono");
    let term_current = wire_name(&a.terminal_font.preset);
    let term_trigger = field_trigger(term_label, trigger_w);
    let choose_term_font =
        |st: &mut AppState, val: &str, _: &mut Tx| st.settings_set_terminal_font(val);
    let term_select = components::searchable_select(
        "settings-terminal-font",
        &s.settings.terminal_font_combo,
        &term_options,
        |st: &mut AppState| &mut st.settings.terminal_font_combo,
        Some(term_current.as_str()),
        "Terminal font",
        "Search fonts…",
        trigger_w,
        Placement::BottomEnd,
        Some(term_trigger),
        None,
        choose_term_font,
        k,
        layer,
        fit.mobile.then(|| s.sheet_bottom_inset()),
    );
    let mut term_col = col().w_full().gap(20.0).child(settings_row(
        "Font",
        font_note(
            s.typefaces.terminal(),
            a.terminal_font.preset == TerminalFontPreset::Custom,
        ),
        term_select,
        false,
        fit,
    ));
    if a.terminal_font.preset == TerminalFontPreset::Custom {
        term_col = term_col.child(
            row().w_full().child(
                input(
                    &s.settings.terminal_font_custom,
                    "Berkeley Mono, ui-monospace",
                    "Custom terminal font family",
                )
                .on_edit(|st: &mut AppState| &mut st.settings.terminal_font_custom)
                .on_submit(|st: &mut AppState, _| st.settings_sync_custom_fonts(true))
                .on_blur(|st: &mut AppState, _| st.settings_sync_custom_fonts(true))
                .build(k)
                .key("settings-terminal-font-custom")
                .max_w(384.0),
            ),
        );
    }
    let phone = fit.mobile;
    let size = bounded_value(if fit.mobile {
        &a.mobile_terminal_font_size_px
    } else {
        &a.terminal_font_size_px
    });
    term_col = term_col.child(settings_row(
        "Font size",
        Some(if fit.mobile {
            "From 10 to 24 px on phones. Saved separately from desktop.".into()
        } else {
            "From 10 to 24 px.".into()
        }),
        stepper(
            "settings-terminal-size",
            "Terminal font size",
            size,
            10,
            24,
            k,
            move |st, px| st.settings_set_terminal_font_size(phone, px),
        ),
        false,
        fit,
    ));
    if !fit.mobile {
        let mobile_size = bounded_value(&a.mobile_terminal_font_size_px);
        term_col = term_col.child(settings_row(
            "Mobile font size",
            Some("From 10 to 24 px on phones. Independent of desktop.".into()),
            stepper(
                "settings-terminal-mobile-size",
                "Mobile terminal font size",
                mobile_size,
                10,
                24,
                k,
                |st, px| st.settings_set_terminal_font_size(true, px),
            ),
            false,
            fit,
        ));
    }
    term_col = term_col
        .child(
            preview_box(
                "$ cargo check --workspace",
                "Finished dev profile in 2.23s  ✓ 0 warnings",
                Some(s.typefaces.terminal_family()),
            )
            .key("settings-terminal-preview"),
        )
        .child(settings_row(
            "Frame terminals",
            Some("Limit terminals to 960 px wide and centre them in a frame. Turn off to use the full width.".into()),
            forms::switch_only(
                a.terminal_container,
                "Frame terminals",
                false,
                |st: &mut AppState| {
                    let on = !st.settings.appearance.terminal_container;
                    st.settings_set_terminal_container(on);
                },
                k,
            ),
            true,
            fit,
        ));
    vec![settings_section(
        "terminal",
        "Terminal",
        Some("Font for process terminals and shells."),
        None,
        term_col,
        fit,
    )]
}

// ── Conversations ─────────────────────────────────────────────────────────

fn conversation_preview(s: &AppState, fit: Fit) -> El {
    let c = ds::c();
    let size = s.conversation_size(fit.mobile);
    let scale = if fit.roomy { 0.4 } else { 0.3 };
    let width = s.conversation_width();
    let media = s.conversation_breakout_width().unwrap_or(width);
    col()
        .key("settings-conversation-preview")
        .w_full()
        .items_center()
        .padding(12.0)
        .gap(8.0)
        .radius(r::LG)
        .fill(c.row_hover)
        .child(
            col().w_full().max_w(width.min(1600.0) * scale).child(
                text("The tests passed. Here’s the change in response time.")
                    .font(rune::TextStyle::new(size, 400.0).lh(size * 1.5))
                    .color(c.primary)
                    .wrap(),
            ),
        )
        .child(
            row()
                .w_full()
                .max_w(media.min(1600.0) * scale)
                .padding(8.0)
                .gap(12.0)
                .radius(r::LG)
                .fill(c.surface)
                .child(text("Before   84 ms").font(ty::mono_xs()).color(c.text_muted))
                .child(text("After   32 ms").font(ty::mono_xs()).color(c.primary)),
        )
}

fn conversation_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let a = &s.settings.appearance;
    let phone = fit.mobile;
    let size = bounded_value(if fit.mobile {
        &a.mobile_conversation_font_size_px
    } else {
        &a.conversation_font_size_px
    });
    let mut sizes = col().w_full().gap(20.0).child(settings_row(
        "Font size",
        Some(if fit.mobile {
            "Phone text size (12 to 22 px). Saved separately from desktop.".into()
        } else {
            "From 12 to 22 px. Headings, code blocks, and prompts scale with it.".into()
        }),
        stepper(
            "settings-conversation-size",
            "Conversation font size",
            size,
            12,
            22,
            k,
            move |st, px| st.settings_set_conversation_font_size(phone, px),
        ),
        false,
        fit,
    ));
    if !fit.mobile {
        let mobile_size = bounded_value(&a.mobile_conversation_font_size_px);
        sizes = sizes.child(settings_row(
            "Mobile font size",
            Some("From 12 to 22 px on phones. Independent of desktop.".into()),
            stepper(
                "settings-conversation-mobile-size",
                "Mobile conversation font size",
                mobile_size,
                12,
                22,
                k,
                |st, px| st.settings_set_conversation_font_size(true, px),
            ),
            false,
            fit,
        ));
    }
    {
        sizes = sizes.child(settings_row(
            "Prefetch conversations",
            Some(if cfg!(target_os = "android") { "Automatic reads ahead on unmetered connections. Never disables read-ahead. Recently opened threads still keep an encrypted preview for up to 24 hours." } else if cfg!(target_arch = "wasm32") {
                "Read ahead on focus or when idle. Never also clears this tab’s saved text previews."
            } else {
                "Automatic reads ahead on a local server. Always also allows remote servers. Never clears prefetched previews and stops read-ahead."
            }.into()),
            forms::segmented(
                &["Automatic", "Always", "Never"],
                Some(s.prefetch_choice()),
                "Prefetch conversations",
                false,
                |st: &mut AppState, index, _| st.set_prefetch_choice(index),
            )
            .key("settings-conversation-prefetch"),
            false,
            fit,
        ));
    }
    let width_idx = CONVERSATION_WIDTHS.iter().position(|(w, _, _)| *w == a.conversation_width);
    let width_desc = width_idx.map(|i| CONVERSATION_WIDTHS[i].2).unwrap_or_default();
    let width_labels: Vec<&str> = CONVERSATION_WIDTHS.iter().map(|(_, l, _)| *l).collect();
    let full = a.conversation_width == patterm_protocol::settings::ConversationWidth::Full;
    let breakout_idx = CONVERSATION_BREAKOUTS
        .iter()
        .position(|(b, _, _)| *b == a.conversation_breakout);
    let breakout_desc = if full {
        "Conversations already use the full pane width."
    } else {
        breakout_idx.map(|i| CONVERSATION_BREAKOUTS[i].2).unwrap_or_default()
    };
    let breakout_labels: Vec<&str> = CONVERSATION_BREAKOUTS.iter().map(|(_, l, _)| *l).collect();
    // The saved choice stays, and applies again once the column is narrower than the pane.
    let breakout = forms::segmented(
        &breakout_labels,
        breakout_idx,
        "Wide tables and media",
        full,
        |st: &mut AppState, i, _| {
            if let Some((b, _, _)) = CONVERSATION_BREAKOUTS.get(i) {
                st.settings_set_conversation_breakout(*b);
            }
        },
    );
    vec![settings_section(
        "conversation-text",
        "Text and width",
        Some("How agent conversations read."),
        None,
        sizes
            .child(settings_row(
                "Width",
                Some(width_desc.into()),
                forms::segmented(
                    &width_labels,
                    width_idx,
                    "Conversation width",
                    false,
                    |st: &mut AppState, i, _| {
                        if let Some((w, _, _)) = CONVERSATION_WIDTHS.get(i) {
                            st.settings_set_conversation_width(*w);
                        }
                    },
                )
                .key("settings-conversation-width"),
                false,
                fit,
            ))
            .child(settings_row(
                "Wide tables and media",
                Some(breakout_desc.into()),
                breakout.key("settings-conversation-breakout"),
                false,
                fit,
            ))
            .child(settings_row(
                "Tool names",
                Some("Name the skills and MCP tools in a collapsed group of tool calls, such as MCP (list_issues).".into()),
                forms::switch_only(
                    a.conversation_tool_names,
                    "Tool names",
                    false,
                    |st: &mut AppState| {
                        let on = !st.settings.appearance.conversation_tool_names;
                        st.settings_set_tool_names(on);
                    },
                    k,
                ),
                false,
                fit,
            ))
            .child(settings_row(
                "Agent messages",
                Some("Show messages and reports from other agents in a conversation. Agents get them either way.".into()),
                forms::switch_only(
                    a.conversation_agent_messages,
                    "Agent messages",
                    false,
                    |st: &mut AppState| {
                        let on = !st.settings.appearance.conversation_agent_messages;
                        st.settings_set_agent_messages(on);
                    },
                    k,
                ),
                true,
                fit,
            ))
            .child(conversation_preview(s, fit))
            .child(settings_row(
                "Import notices",
                Some("Show a notice when Patterm can’t import a conversation from an agent CLI.".into()),
                forms::switch_only(
                    a.history_import_toasts,
                    "Import notices",
                    false,
                    |st: &mut AppState| {
                        let on = !st.settings.appearance.history_import_toasts;
                        st.settings_set_import_toasts(on);
                    },
                    k,
                ),
                true,
                fit,
            )),
        fit,
    )]
}

// ── Status labels ─────────────────────────────────────────────────────────

fn label_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let st = &s.settings;
    let items: Vec<El> = st
        .labels
        .iter()
        .map(|label| {
            let pill = components::status_label_pill(&label.name, label.color, false);
            let title = row().min_w(0.0).gap(8.0).center_y().flex_wrap().child(pill).children(
                (label.created_by == patterm_protocol::status_labels::StatusLabelCreator::Agent)
                    .then(|| subtle_badge("Added by an agent", k)),
            );
            let edit_id = label.id.clone();
            let del_id = label.id.clone();
            settings_item(
                format!("settings-label-{}", label.id),
                title,
                Some(label.description.clone()).filter(|d| !d.is_empty()),
                vec![
                    forms::xs_ghost_button(
                        "Edit",
                        move |st: &mut AppState| st.settings_edit_label(&edit_id),
                        k,
                    ),
                    forms::xs_ghost_danger_button("Delete", move |st: &mut AppState| {
                        st.settings_delete_label(&del_id)
                    }),
                ],
                None,
                Fit {
                    roomy: false,
                    ..fit
                },
            )
        })
        .collect();
    let add = forms::compact_outline_button(
        "Add label",
        st.labels.len() >= STATUS_LABEL_LIMIT,
        |st: &mut AppState| st.settings_add_label(),
        k,
    )
    .key("settings-add-label");
    vec![settings_section(
        "labels",
        "Labels",
        Some(&format!(
            "Agents choose from these, guided by each description. They add their own only when you ask them to. Up to {STATUS_LABEL_LIMIT}."
        )),
        Some(add),
        settings_list(
            "labels",
            items,
            "No labels. Agents can't set a status until you add one.",
        ),
        fit,
    )]
}

// ── Idle compaction ───────────────────────────────────────────────────────

fn idle_compaction_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let st = &s.settings;
    let mut rows = col().w_full().gap(20.0);
    for (harness, label) in IDLE_COMPACTION_HARNESSES {
        let idle = st
            .idle_minutes
            .as_ref()
            .map(|m| idle_minutes_for(m, harness))
            .filter(|m| *m > 0)
            .map(|m| format!("After {m} minutes idle. "))
            .unwrap_or_default();
        let note = match harness {
            "claude" => {
                "Claude Code keeps its cache for an hour on a subscription within its usage limits."
            }
            "codex" => "Only on GPT-5.6 and later, which keep their cache for 30 minutes.",
            _ => {
                "Only on OpenAI's GPT-5.6 and later, and on the Claude Agent provider, which compacts after Claude's idle time. Other providers keep their cache for hours, or only 5 minutes."
            }
        };
        rows = rows.child(settings_row(
            label,
            Some(format!("{idle}{note}")),
            forms::switch_only(
                idle_compaction_on(&st.idle_compaction, harness),
                format!("Compact idle {label} agents"),
                false,
                move |st: &mut AppState| st.settings_toggle_idle_compaction(harness),
                k,
            )
            .key(format!("settings-idle-{harness}")),
            true,
            fit,
        ));
    }
    vec![settings_section(
        "idle-agents",
        "Agents",
        None,
        None,
        rows,
        fit,
    )]
}

// ── Notifications ─────────────────────────────────────────────────────────

fn notification_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let n = &s.settings.notifications;
    let levels = ["Off", "In app", "All"];
    let mut sources = col().w_full().gap(16.0);
    for (key, label) in NOTIFICATION_SOURCES {
        let idx = match source_level(n, key) {
            DeliveryLevel::Off => 0,
            DeliveryLevel::InApp => 1,
            DeliveryLevel::All => 2,
        };
        sources = sources.child(settings_row(
            label,
            None,
            forms::segmented(&levels, Some(idx), label, false, move |st: &mut AppState, i, _| {
                let level = match i {
                    0 => DeliveryLevel::Off,
                    1 => DeliveryLevel::InApp,
                    _ => DeliveryLevel::All,
                };
                st.settings_set_source(key, level);
            })
            .key(format!("settings-source-{key}")),
            false,
            fit,
        ));
    }
    let urgency_idx = match n.minimum_urgency {
        NotificationUrgency::Low => 0,
        NotificationUrgency::Normal => 1,
        NotificationUrgency::High => 2,
    };
    let delivery = col()
        .w_full()
        .gap(20.0)
        .child(settings_row(
            "Minimum urgency",
            Some("Quieter notifications stay in the app.".into()),
            forms::segmented(
                &["Low", "Normal", "High"],
                Some(urgency_idx),
                "Minimum urgency",
                false,
                |st: &mut AppState, i, _| {
                    st.settings_set_urgency(match i {
                        0 => NotificationUrgency::Low,
                        1 => NotificationUrgency::Normal,
                        _ => NotificationUrgency::High,
                    })
                },
            ),
            false,
            fit,
        ))
        .child(toggle_row(
            "Toasts",
            "Show notifications as toasts while Patterm is open.",
            n.toasts,
            "toasts",
            k,
            fit,
        ))
        .child(toggle_row(
            "Subagent notifications",
            "Requests from child agents reach you as well as their parent.",
            n.subagent_notifications,
            "subagents",
            k,
            fit,
        ))
        .child(toggle_row(
            "Quiet routine turns",
            "Turns that only report progress or wait on other agents stay in the app.",
            n.quiet_routine_turns,
            "quiet",
            k,
            fit,
        ));
    vec![
        settings_section(
            "delivery",
            "Delivery",
            Some("How notifications reach you."),
            None,
            delivery,
            fit,
        ),
        settings_section(
            "sources",
            "Sources",
            Some("Off, only in the app, or also on the desktop and phones."),
            None,
            sources,
            fit,
        ),
    ]
}

fn toggle_row(label: &str, desc: &str, on: bool, key: &'static str, k: &Kit, fit: Fit) -> El {
    settings_row(
        label,
        Some(desc.into()),
        forms::switch_only(
            on,
            label.to_owned(),
            false,
            move |st: &mut AppState| st.settings_toggle_notification(key),
            k,
        ),
        true,
        fit,
    )
}

// ── About ─────────────────────────────────────────────────────────────────

/// Keep the bundled texts available even when the server is unreachable.
pub(super) fn offline_licences(s: &AppState, k: &Kit) -> El {
    let fit = Fit {
        mobile: true,
        wide: false,
        roomy: false,
    };
    col()
        .key("offline-licences")
        .w_full()
        .max_w(PANEL_MAX_W)
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .children(about_sections(s, k, fit))
}

fn about_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let open = s.settings.licence_open;
    let mut licence = col().w_full().gap(12.0).child(settings_row(
        "Licence",
        Some("Patterm is released under the MIT licence.".into()),
        forms::xs_ghost_button(
            if open { "Hide" } else { "View" },
            |st: &mut AppState| st.settings.licence_open = !st.settings.licence_open,
            k,
        )
        .key("settings-licence-toggle"),
        true,
        fit,
    ));
    if open {
        licence = licence.child(
            text(LICENCE_TEXT.trim().to_owned())
                .key("settings-licence-text")
                .w_full()
                .padding(12.0)
                .radius(r::LG)
                .fill(c.row_hover)
                .font(ty::mono_xs())
                .color(c.text_muted)
                .wrap(),
        );
    }
    let version = crate::state::settings::updates::version_text(
        s.settings.updates.state.as_ref(),
        s.settings.host.selected().is_some(),
    );
    let version_row = settings_row(
        "Patterm",
        Some("The release this interface was built from.".into()),
        text(version)
            .key("settings-version")
            .font(ty::mono())
            .color(c.primary)
            .single_line(),
        false,
        fit,
    )
    .key("settings-version-row");
    let mut notices = settings_row(
        "Third-party licences",
        Some("Open-source components included in Patterm, and the licences they are used under. THIRD_PARTY_NOTICES.md ships with every build, generated by scripts/third-party-notices.mjs.".into()),
        forms::xs_ghost_button(
            if s.settings.notices_page.is_some() { "Hide" } else { "View" },
            |st: &mut AppState| st.settings.notices_page = st.settings.notices_page.is_none().then_some(0),
            k,
        ).key("settings-notices-toggle"),
        true,
        fit,
    );
    if let Some(page) = s.settings.notices_page {
        let pages = crate::state::settings::notices_pages();
        let mut controls = row().gap(10.0).center_y();
        if page > 0 {
            controls = controls.child(forms::xs_ghost_button(
                "Previous",
                move |st: &mut AppState| {
                    st.settings.notices_page = Some(page - 1);
                },
                k,
            ));
        }
        controls = controls.child(text(format!("{} / {}", page + 1, pages.len())).color(c.primary));
        if page + 1 < pages.len() {
            controls = controls.child(forms::xs_ghost_button(
                "Next",
                move |st: &mut AppState| {
                    st.settings.notices_page = Some(page + 1);
                },
                k,
            ));
        }
        notices = col().w_full().gap(12.0).child(notices).child(controls).child(
            text(pages[page].clone())
                .key("settings-notices-text")
                .w_full()
                .font(ty::mono_xs())
                .color(c.text_muted)
                .wrap(),
        );
    }
    vec![
        settings_section(
            "version",
            "Version",
            None,
            None,
            col()
                .w_full()
                .gap(20.0)
                .child(updates::about_block(s, k, fit))
                .child(version_row),
            fit,
        ),
        settings_section(
            "licences",
            "Licences",
            None,
            None,
            col().w_full().gap(20.0).child(licence).child(notices),
            fit,
        ),
    ]
}

// ── Dialogs ───────────────────────────────────────────────────────────────

/// Mount the Settings dialogs (label, bot, preset, MCP editors and confirmations).
pub fn mount_modals(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    if s.tab != crate::state::Tab::Settings {
        return;
    }
    label_dialog(s, k, mobile, layer);
    bots::mount_modals(s, k, mobile, layer);
    presets::preset_dialog(s, k, mobile, layer);
    mcp::mount_dialogs(s, k, mobile, layer);
    updates::mount_dialog(s, k, mobile, layer);
    sandboxes::mount_modals(s, k, mobile, layer);
    confirm(s, k, mobile, layer);
    super::host_edit::mount_modals(s, k, mobile, layer);
}

fn dialog_width(mobile: bool) -> f32 {
    if mobile { 356.0 } else { 448.0 }
}

/// `grid sm:grid-cols-[90px_minmax(0,1fr)]` editor row.
fn form_row(label: &str, control: El, mobile: bool) -> El {
    let c = ds::c();
    let lbl = text(label.to_owned()).font(ty::caption()).color(c.text_muted).single_line();
    if mobile {
        col().w_full().gap(6.0).child(lbl).child(control)
    } else {
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(row().w(90.0).pt(8.0).child(lbl))
            .child(col().grow(1.0).min_w(0.0).child(control))
    }
}

fn dialog_footer(
    cancel: impl Fn(&mut AppState) + 'static,
    submit_label: &str,
    submit: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    row()
        .gap(8.0)
        .center_y()
        .child(forms::compact_outline_button("Cancel", false, cancel, k))
        .child(forms::compact_primary_button(
            submit_label.to_owned(),
            false,
            submit,
            k,
        ))
}

/// One 24px OKLCH swatch (`h-6 w-6 rounded-full border`, wash fill + 10px dot), with a
/// `ring-2 ring-foreground/80 ring-offset-2` when chosen.
fn swatch(color: StatusLabelColor, selected: bool) -> El {
    let c = ds::c();
    let pal = status_label_palette(color);
    let disc = row()
        .w(24.0)
        .h(24.0)
        .radius(12.0)
        .center()
        .fill(pal.bg)
        .border(1.0, pal.border)
        .child(el().w(10.0).h(10.0).radius(5.0).fill(pal.dot));
    row()
        .key(format!("label-swatch-{}", color.as_str()))
        .role("radio")
        .label(color.as_str())
        .help(color.as_str())
        .focusable(true)
        .checked(selected)
        .focus_selected(selected)
        .w(32.0)
        .h(32.0)
        .radius(16.0)
        .center()
        .border(
            2.0,
            if selected {
                c.primary.alpha(0.80)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_fill(c.row_hover)
        .press_scale(0.92)
        .on_press(move |st: &mut AppState| st.settings_pick_label_color(color))
        .child(disc)
}

fn label_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(ed) = s.settings.label_editor.as_ref() else {
        return;
    };
    let swatches = forms::radio_group(row(), "Colour")
        .key("label-swatches")
        .w_full()
        .flex_wrap()
        .children(faces::STATUS_COLORS.into_iter().map(|col| swatch(col, ed.color == col)));
    let preview_name = ed.name.text.trim();
    let preview = components::status_label_pill(
        if preview_name.is_empty() {
            "Label"
        } else {
            preview_name
        },
        ed.color,
        false,
    )
    .key("label-preview");
    let body = col()
        .key("status-label-editor")
        .w_full()
        .gap(14.0)
        .child(form_row(
            "Name",
            TextInput::new(&ed.name)
                .placeholder("Waiting for review")
                .label("Label name")
                .width(None)
                .height(32.0)
                .autofocus()
                .on_edit(|st: &mut AppState| {
                    &mut st.settings.label_editor.as_mut().expect("label editor").name
                })
                .on_submit(|st: &mut AppState, _| st.settings_apply_label_editor())
                .build(k),
            mobile,
        ))
        .child(form_row("Colour", swatches, mobile))
        .child(form_row(
            "When to use",
            TextArea::new(&ed.description)
                .placeholder(
                    "A review of your work is running and you are waiting for its findings.",
                )
                .label("When to use")
                .on_edit(|st: &mut AppState| {
                    &mut st.settings.label_editor.as_mut().expect("label editor").description
                })
                .build(k)
                .w_full()
                .min_h(64.0),
            mobile,
        ))
        .child(form_row("Preview", row().pt(6.0).child(preview), mobile))
        .children(ed.error.clone().map(components::error_line));
    components::modal_dialog(
        "status-label-dialog",
        if ed.id.is_some() {
            "Edit status label"
        } else {
            "Add status label"
        },
        Some("Shown beside an agent's name while it is pinned.".into()),
        dialog_width(mobile),
        body,
        Some(dialog_footer(
            |st| st.settings_close_label_editor(),
            if ed.id.is_some() { "Save" } else { "Add label" },
            |st| st.settings_apply_label_editor(),
            k,
        )),
        |st: &mut AppState| st.settings_close_label_editor(),
        k,
        layer,
    );
}

fn harness_picker(
    current: HarnessId,
    on_pick: impl Fn(&mut AppState, HarnessId) + Clone + 'static,
) -> El {
    let labels: Vec<&str> = HarnessId::ALL.iter().map(|h| h.label()).collect();
    let idx = HarnessId::ALL.iter().position(|h| *h == current);
    // Four names don't fit across a phone's dialog.
    forms::segmented_scrolling(&labels, idx, "Harness", move |st: &mut AppState, i, _| {
        if let Some(h) = HarnessId::ALL.get(i) {
            on_pick(st, *h);
        }
    })
}

fn confirm(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(confirm) = s.settings.confirm.as_ref() else {
        return;
    };
    let (heading, body, label) = match confirm {
        SettingsConfirm::DeletePreset { name, .. } => (
            format!("Delete {name}?"),
            "This removes the preset from all projects and may change the default for new agents.".to_owned(),
            "Delete",
        ),
        SettingsConfirm::Unpair { name, .. } => (
            format!("Unpair {name}?"),
            format!("Both hosts forget each other. If {name} is offline, it can no longer connect, and you can remove it there later. To pair again, you need a new code."),
            "Unpair",
        ),
        SettingsConfirm::RemoveMcp { name, pin, .. } => (
            match pin.host.as_deref() {
                Some(host) => format!("Delete {name} from {host}?"),
                None => format!("Delete {name}?"),
            },
            "Agents that are already running keep it until they restart. Its saved sign-in and tool permissions are deleted.".to_owned(),
            "Delete",
        ),
        SettingsConfirm::ResetHistoryImports { .. } => (
            "Reset imported history?".to_owned(),
            "Clear imported conversation history and import it again? Agent CLIs’ own history files will not be touched. Conversations whose files no longer exist will be lost for good.".to_owned(),
            "Reset and re-import",
        ),
    };
    components::confirm_dialog(
        "settings-confirm",
        heading,
        body,
        None,
        label,
        mobile,
        |st: &mut AppState| st.settings_cancel_confirm(),
        |st: &mut AppState| st.settings_run_confirm(),
        k,
        layer,
    );
}

#[cfg(test)]
mod verification {
    use patterm_protocol::settings::DiffViewer;
    use rune::{Color, Env, Key, KeyEvent, Mods, Runtime};

    use crate::state::settings::SettingsSection;
    use crate::state::{AppState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn within(rt: &Runtime<AppState>, key: &str, vw: f32, vh: f32) {
        let el = find(rt, key).unwrap_or_else(|| panic!("{key} missing at {vw}x{vh}"));
        let [x, y, w, h] = el.target;
        assert!(w > 1.0 && h > 1.0, "{key}: degenerate {:?}", el.target);
        assert!(
            x >= -0.5 && x + w <= vw + 0.5 && y >= -0.5,
            "{key}: {:?} escapes {vw}x{vh}",
            el.target
        );
    }

    fn settings_state(section: SettingsSection) -> AppState {
        let mut s = AppState::demo();
        s.tab = Tab::Settings;
        s.mobile_screen = MobileScreen::Detail;
        s.settings.section = section;
        s.settings.mobile_list_open = false;
        s
    }

    #[test]
    fn every_section_renders_at_desktop_and_phone_sizes() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            for section in SettingsSection::ALL {
                let mut rt = Runtime::new(
                    settings_state(section),
                    crate::views::view,
                    (vw, vh),
                    Env::new(true, 1.0),
                );
                settle(&mut rt);
                within(&rt, "settings-root", vw, vh);
                within(&rt, &format!("settings-panel-{}", section.slug()), vw, vh);
                if vw >= 640.0 {
                    within(&rt, "settings-nav", vw, vh);
                    let nav = find(&rt, "settings-nav").unwrap();
                    assert!((nav.target[2] - super::NAV_W).abs() < 0.5, "nav is 224px wide");
                }
            }
        }
    }

    /// Full width leaves breakout nothing to widen: its control is off, and keeps its choice.
    #[test]
    fn full_width_disables_breakout_without_changing_it() {
        use patterm_protocol::settings::{ConversationBreakout, ConversationWidth};
        let mut s = settings_state(SettingsSection::Conversations);
        s.settings.appearance.conversation_breakout = ConversationBreakout::Wider;
        s.settings_set_conversation_width(ConversationWidth::Full);
        let mut rt = Runtime::new(s, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        // Presses Off, the first segment.
        let press_off = |rt: &mut Runtime<AppState>| {
            settle(rt);
            let [x, y, w, h] =
                find(rt, "settings-conversation-breakout").expect("breakout control").rect;
            rt.pointer_down(x + w / 6.0, y + h / 2.0);
            rt.pointer_up(x + w / 6.0, y + h / 2.0);
            settle(rt);
            rt.state.settings.appearance.conversation_breakout
        };
        assert_eq!(press_off(&mut rt), ConversationBreakout::Wider);
        rt.update(|s, _| s.settings_set_conversation_width(ConversationWidth::Default));
        assert_eq!(press_off(&mut rt), ConversationBreakout::Off);
    }

    #[test]
    fn usage_settings_render_plans_alerts_and_loading_state_at_both_sizes() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = Runtime::new(
                settings_state(SettingsSection::Usage),
                crate::views::view,
                (vw, vh),
                Env::new(true, 1.0),
            );
            settle(&mut rt);
            within(&rt, "settings-panel-usage", vw, vh);
            within(&rt, "settings-host-trigger", vw, vh);
            for key in [
                "settings-section-usage-plans",
                "settings-section-usage-alerts",
                "settings-usage-plan-claude",
                "settings-usage-plan-claude-suffix",
                "settings-usage-plan-codex",
                "settings-usage-plan-agy",
                "settings-usage-currency",
                "settings-usage-rate",
                "settings-usage-runaway",
            ] {
                within(&rt, key, vw, vh);
            }
            let texts: Vec<String> = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting)
                .filter_map(|e| e.text)
                .collect();
            assert!(texts.iter().any(|t| {
                t == "What each subscription costs, so the Usage page can compare it with what its quota buys at API prices. Leave a price empty to skip that comparison."
            }), "{texts:?}");
            for copy in [
                "Your Claude subscription, which Claude Code uses.",
                "Your ChatGPT plan, which Codex and OpenCode's GPT models use.",
                "Your Google AI plan, which Antigravity uses.",
                "The three-letter code your plans are billed in, such as GBP.",
                "How much of your currency a dollar buys, to convert API prices. Patterm doesn't look up exchange rates; update it yourself.",
                "GBP a month",
            ] {
                assert!(texts.iter().any(|t| t == copy), "missing {copy:?}");
            }
            assert!(
                texts.iter().any(|t| t
                    == "Notify you when one thread uses about 5% of a weekly quota in an hour, or keeps going for over 6 hours and uses 5% of the week. Once per thread and window."),
                "runaway alert description missing"
            );
            assert_eq!(rt.state.settings.usage.claude.text, "90");
            assert_eq!(texts.iter().filter(|t| *t == "GBP a month").count(), 3);
            if vw >= 640.0 {
                assert!(find(&rt, "settings-nav-usage").is_some());
            }
        }

        // Live values wait for the server: every field and the switch are disabled.
        let mut s = AppState::live();
        s.tab = Tab::Settings;
        s.mobile_screen = MobileScreen::Detail;
        s.settings.section = SettingsSection::Usage;
        s.settings.mobile_list_open = false;
        let mut rt = Runtime::new(s, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        within(&rt, "settings-panel-usage", 1280.0, 800.0);
        for key in [
            "settings-usage-plan-claude",
            "settings-usage-currency",
            "settings-usage-rate",
            "settings-usage-runaway",
        ] {
            let el = find(&rt, key).unwrap_or_else(|| panic!("{key} missing"));
            let inner_disabled = rt.elements().iter().any(|e| {
                e.disabled && (e.path == el.path || e.path.starts_with(&format!("{}/", el.path)))
            });
            assert!(inner_disabled, "{key} is disabled until loaded: {el:?}");
        }
        assert!(find(&rt, "settings-usage-plan-claude").unwrap().text.is_none());
    }

    #[test]
    fn phone_settings_list_opens_a_page_and_goes_back() {
        let mut s = settings_state(SettingsSection::LookAndFeel);
        s.settings.mobile_list_open = true;
        let mut rt = Runtime::new(s, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        within(&rt, "settings-mobile-list", 390.0, 844.0);
        rt.update(|st, _| st.settings_select(SettingsSection::StatusLabels));
        settle(&mut rt);
        within(&rt, "settings-panel-status-labels", 390.0, 844.0);
        assert!(find(&rt, "settings-back").is_some(), "page shows a back button");
    }

    #[test]
    fn edit_status_label_dialog_shows_all_fifteen_swatches_and_closes_on_escape() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::StatusLabels);
            s.settings_edit_label("label_review");
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            within(&rt, "status-label-editor", vw, vh);
            for color in crate::ds::faces::STATUS_COLORS {
                within(&rt, &format!("label-swatch-{}", color.as_str()), vw, vh);
            }
            within(&rt, "label-preview", vw, vh);

            rt.key(KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
            settle(&mut rt);
            assert!(
                rt.state.settings.label_editor.is_none(),
                "Escape closes the label editor ({vw}x{vh})"
            );
        }
    }

    #[test]
    fn live_settings_render_empty_without_demo_records() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            for section in SettingsSection::ALL {
                let mut s = AppState::live();
                assert!(s.settings.labels.is_empty() && s.settings.bots.is_empty());
                assert!(s.settings.mcp.servers.is_empty() && s.settings.hosts.is_none());
                s.tab = Tab::Settings;
                s.mobile_screen = MobileScreen::Detail;
                s.settings.section = section;
                s.settings.mobile_list_open = false;
                let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
                settle(&mut rt);
                within(&rt, &format!("settings-panel-{}", section.slug()), vw, vh);
                assert!(find(&rt, "settings-label-label_review").is_none());
                assert!(find(&rt, "settings-bot-assistant").is_none());
                assert!(find(&rt, "settings-remote-url").is_none());
                assert!(find(&rt, "settings-peer-host_mac").is_none());
            }
        }
    }

    fn nav_keys(rt: &Runtime<AppState>) -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.key)
            .filter(|k| k.starts_with("settings-nav-"))
            .collect()
    }

    #[test]
    fn desktop_layout_centres_the_page_and_marks_the_current_item() {
        let s = settings_state(SettingsSection::LookAndFeel);
        let mut rt = Runtime::new(s, crate::views::view, (1440.0, 900.0), Env::new(true, 1.0));
        settle(&mut rt);
        // `max-w-5xl px-6`, centred in the 1424px card.
        let page = find(&rt, "settings-page").expect("page container");
        assert!((page.target[2] - super::PAGE_MAX_W).abs() < 0.5, "{:?}", page.target);
        let card = find(&rt, "workspace-card").unwrap();
        let left = page.target[0] - card.target[0];
        let right = card.target[0] + card.target[2] - (page.target[0] + page.target[2]);
        assert!((left - right).abs() < 1.5, "centred: {left} vs {right}");
        let nav = find(&rt, "settings-nav").unwrap();
        assert!((nav.target[0] - (page.target[0] + super::PAGE_PX)).abs() < 0.5);
        let content = find(&rt, "settings-content").unwrap();
        assert!((content.target[0] - (nav.target[0] + super::NAV_W + super::PAGE_GAP)).abs() < 0.5);

        // Items are 32px and flush; the current one is 7% white with a 2×16 bar.
        let item = find(&rt, "settings-nav-look").unwrap();
        let next = find(&rt, "settings-nav-conversations").unwrap();
        assert!((item.target[3] - 32.0).abs() < 0.5);
        assert!(
            (next.target[1] - (item.target[1] + 32.0)).abs() < 0.5,
            "items sit flush"
        );
        assert_eq!(item.fill, Color::WHITE.alpha(0.07));
        let bar = find(&rt, "settings-active-bar").expect("active bar");
        assert!((bar.target[2] - 2.0).abs() < 0.1 && (bar.target[3] - 16.0).abs() < 0.1);
        assert!((bar.target[0] - item.target[0]).abs() < 0.5);
        assert!(
            (bar.target[1] + 8.0 - (item.target[1] + 16.0)).abs() < 0.5,
            "bar is centred on the item"
        );

        // The diff layout control fits its labels and fills the checked option.
        let seg = find(&rt, "settings-diff-layout").expect("diff layout control");
        assert!(seg.target[2] < 190.0, "fit width: {:?}", seg.target);
        assert!((seg.target[3] - 32.0).abs() < 0.5);
        let option = |rt: &Runtime<AppState>, name: &str| {
            let [found] = &rt.find_all_by_role_in("settings-diff-layout", "radio", name)[..] else {
                panic!("one {name} option");
            };
            found.clone()
        };
        let (tree, deck) = (option(&rt, "File tree"), option(&rt, "Review deck"));
        assert!(tree.target[2] < deck.target[2], "each option is as wide as its label");
        let pill = |rt: &Runtime<AppState>| {
            let pill = rt
                .elements()
                .into_iter()
                .find(|e| {
                    e.path.contains("settings-diff-layout") && e.key.as_deref() == Some("indicator")
                })
                .expect("pill");
            assert_eq!(pill.fill, Color::WHITE.alpha(0.10));
            pill.target
        };
        assert_eq!(pill(&rt), tree.target, "the pill covers the chosen option");

        // Arrow keys pick the next option, and the pill follows.
        rt.click_by_role_in("settings-diff-layout", "radio", "File tree");
        let press = |rt: &mut Runtime<AppState>, key| {
            rt.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            settle(rt);
        };
        press(&mut rt, Key::Right);
        assert!(option(&rt, "Review deck").focused);
        assert_eq!(rt.state.settings.appearance.diff_viewer, DiffViewer::Deck);
        // Tab comes back to the chosen option, not the first.
        press(&mut rt, Key::Tab);
        assert!(!option(&rt, "Review deck").focused);
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        settle(&mut rt);
        assert!(option(&rt, "Review deck").focused);
        assert_eq!(pill(&rt), option(&rt, "Review deck").target);
    }

    #[test]
    fn search_filters_the_rail_and_stacks_matching_pages() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::About);
            s.settings.mobile_list_open = vw < 640.0;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            within(&rt, "settings-search", vw, vh);
            if vw >= 640.0 {
                within(&rt, "settings-search-keycap", vw, vh);
            }
            assert_eq!(nav_keys(&rt).len(), SettingsSection::ALL.len());

            let search = |rt: &mut Runtime<AppState>, q: &'static str| {
                rt.update(move |st, _| st.settings.search = rune::TextEdit::new(q));
                settle(rt);
            };

            search(&mut rt, "font");
            let keys = nav_keys(&rt);
            assert!(keys.contains(&"settings-nav-look".into()), "{keys:?}");
            assert!(keys.contains(&"settings-nav-terminal".into()), "{keys:?}");
            assert!(!keys.contains(&"settings-nav-compaction".into()));
            if vw >= 640.0 {
                within(&rt, "settings-search-results", vw, vh);
                within(&rt, "settings-panel-look", vw, vh);
                within(&rt, "settings-panel-terminal", vw, vh);
                within(&rt, "settings-search-clear", vw, vh);
            }

            search(&mut rt, "compaction");
            assert_eq!(nav_keys(&rt), vec!["settings-nav-compaction".to_owned()]);

            search(&mut rt, "remote");
            assert_eq!(nav_keys(&rt), vec!["settings-nav-access".to_owned()]);

            search(&mut rt, "posthog");
            assert_eq!(nav_keys(&rt), vec!["settings-nav-telemetry".to_owned()]);

            search(&mut rt, "qqqq");
            assert!(nav_keys(&rt).is_empty());
            assert!(find(&rt, "settings-search-empty").is_some());

            search(&mut rt, "");
            assert_eq!(nav_keys(&rt).len(), SettingsSection::ALL.len());
        }
    }

    #[test]
    fn slash_focuses_the_search_field() {
        let mut rt = Runtime::new(
            settings_state(SettingsSection::Hosts),
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        rt.update(|st, tx| {
            let ev = KeyEvent {
                key: Key::Text("/".into()),
                mods: Mods::default(),
            };
            assert!(super::slash_focuses_search(st, &ev, tx));
        });
        settle(&mut rt);
        assert!(rt.state.settings.search.focused);
        assert!(rt.state.settings.search.text.is_empty(), "the slash isn't typed");
    }

    #[test]
    fn look_and_feel_holds_projects_interface_and_diff_only() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = Runtime::new(
                settings_state(SettingsSection::LookAndFeel),
                crate::views::view,
                (vw, vh),
                Env::new(true, 1.0),
            );
            settle(&mut rt);
            for key in ["projects", "interface", "diff"] {
                within(&rt, &format!("settings-section-{key}"), vw, vh);
            }
            within(&rt, "settings-ui-preview", vw, vh);
            assert!(find(&rt, "settings-section-terminal").is_none());
            assert!(find(&rt, "settings-section-conversation-text").is_none());
            assert!(find(&rt, "settings-terminal-preview").is_none());
        }
    }

    #[test]
    fn workspace_agent_and_connection_pages_show_their_controls() {
        let pages: [(SettingsSection, &[&str]); 5] = [
            (
                SettingsSection::Conversations,
                &[
                    "settings-conversation-size",
                    "settings-conversation-width",
                    "settings-conversation-breakout",
                ],
            ),
            (
                SettingsSection::Terminal,
                &["settings-terminal-size", "settings-terminal-preview"],
            ),
            (
                SettingsSection::AutoSummaries,
                &[
                    "settings-summary-enabled",
                    "settings-summary-provider",
                    "settings-summary-model",
                ],
            ),
            (
                SettingsSection::IdleCompaction,
                &[
                    "settings-idle-claude",
                    "settings-idle-codex",
                    "settings-idle-opencode",
                ],
            ),
            (
                SettingsSection::RemoteAccess,
                // Headless runs measure only monospace text, so the plain status labels
                // are checked by their sections.
                &[
                    "settings-section-access-reach",
                    "settings-remote-url",
                    "settings-section-access-password",
                ],
            ),
        ];
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            for (section, keys) in pages {
                let mut rt = Runtime::new(
                    settings_state(section),
                    crate::views::view,
                    (vw, vh),
                    Env::new(true, 1.0),
                );
                settle(&mut rt);
                for key in keys {
                    within(&rt, key, vw, vh);
                }
            }
        }
    }

    #[test]
    fn notifications_page_shows_sources_delivery_test_workday_and_device_sections() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::Notifications);
            s.settings.mobile_list_open = false;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            within(&rt, "settings-panel-notifications", vw, vh);
            for key in [
                "settings-notifications-test",
                "settings-notifications-source-agent_requests",
                "settings-notifications-source-integrated_permission",
                "settings-notifications-source-integrated_turn_finished",
                "settings-notifications-source-agent_failures",
                "settings-notifications-source-process_terminal",
                "settings-notifications-source-process_failures",
                "settings-notifications-source-process_bells",
                "settings-notifications-urgency",
                "settings-notifications-toasts",
                "settings-notifications-subagents",
                "settings-notifications-quiet",
                "settings-notifications-workday",
                "settings-notifications-desktop-note",
            ] {
                within(&rt, key, vw, vh);
            }

            // Live the test button fills in the success note without a real notice.
            let [x, y, w, h] = find(&rt, "settings-notifications-test").unwrap().target;
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            assert!(rt.state.settings.notifications_ui.test_sent);
            within(&rt, "settings-notifications-test-sent", vw, vh);
        }
    }

    #[test]
    fn notifications_device_section_covers_browser_push_paired_and_android() {
        use crate::state::settings::notifications::{DevicePlatform, PushPermission};
        use patterm_protocol::push::PushSubscriptionSummary;

        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::Notifications);
            s.settings.mobile_list_open = false;
            {
                let push = &mut s.settings.notifications_ui.push;
                push.platform = DevicePlatform::Browser;
                push.supported = true;
                push.permission = PushPermission::Default;
                push.standalone = false;
                push.apple_mobile = false;
                push.devices_loaded = true;
                push.current_endpoint = Some("https://push.example/current".into());
                push.devices = vec![
                    PushSubscriptionSummary {
                        id: "push_current".into(),
                        endpoint: "https://push.example/current".into(),
                        label: "Linux · Chrome".into(),
                        created_at: "2026-12-16T10:00:00Z".into(),
                        last_success_at: Some("2026-12-16T10:05:00Z".into()),
                        failure_count: 0,
                    },
                    PushSubscriptionSummary {
                        id: "push_other".into(),
                        endpoint: "https://push.example/other".into(),
                        label: "".into(),
                        created_at: "2026-12-16T10:00:00Z".into(),
                        last_success_at: None,
                        failure_count: 0,
                    },
                ];
            }
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in [
                "settings-notifications-device-current",
                "settings-notifications-disable-push",
                "settings-notifications-device-row-push_current",
                "settings-notifications-device-row-push_other",
                "settings-notifications-remove-push_current",
                "settings-notifications-remove-push_other",
            ] {
                within(&rt, key, vw, vh);
            }
            assert!(find(&rt, "settings-notifications-enable-push").is_none());

            // Not subscribed yet: the enable action replaces the disable action.
            rt.update(|st, _| {
                let push = &mut st.settings.notifications_ui.push;
                push.current_endpoint = None;
                push.devices.clear();
            });
            settle(&mut rt);
            within(&rt, "settings-notifications-enable-push", vw, vh);
            assert!(find(&rt, "settings-notifications-disable-push").is_none());

            // A paired host switches to the paired-delivery copy and hides this device.
            rt.update(|st, _| {
                assert!(st.settings.host.select(Some("mac-studio".into())));
            });
            settle(&mut rt);
            within(&rt, "settings-notifications-paired-note", vw, vh);
            assert!(find(&rt, "settings-notifications-enable-push").is_none());
            assert!(find(&rt, "settings-notifications-device-current").is_none());

            // Android's native app has no device push yet; desktop uses native notifications.
            rt.update(|st, _| {
                assert!(st.settings.host.select(None));
                st.settings.notifications_ui.push.platform = DevicePlatform::AndroidApp;
            });
            settle(&mut rt);
            within(&rt, "settings-notifications-android-note", vw, vh);
            rt.update(|st, _| {
                st.settings.notifications_ui.push.platform = DevicePlatform::Desktop;
            });
            settle(&mut rt);
            within(&rt, "settings-notifications-desktop-note", vw, vh);
        }
    }

    #[test]
    fn mobile_font_and_preset_selects_open_bottom_sheets_and_desktop_keeps_popovers() {
        fn tap(rt: &mut Runtime<AppState>, key: &str) {
            let [x, y, w, h] = find(rt, key).unwrap_or_else(|| panic!("{key} not mounted")).target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            settle(rt);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(rt);
        }
        let escape = |rt: &mut Runtime<AppState>| {
            rt.key(KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
            settle(rt);
        };
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mobile = vw < 640.0;
            let mut s = settings_state(SettingsSection::LookAndFeel);
            s.settings.mobile_list_open = false;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            tap(&mut rt, "settings-ui-font-trigger");
            let layer_key = if mobile {
                assert!(find(&rt, "settings-ui-font-content").is_none());
                "settings-ui-font-sheet"
            } else {
                assert!(find(&rt, "settings-ui-font-sheet").is_none());
                "settings-ui-font-content"
            };
            within(&rt, layer_key, vw, vh);
            let old = rt.state.settings.appearance.ui_font.preset;
            let current = format!("settings-ui-font-option-{}", super::wire_name(&old));
            let option_key = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting)
                .filter_map(|e| e.key)
                .find(|key| key.starts_with("settings-ui-font-option-") && key != &current)
                .expect("another font option");
            tap(&mut rt, &option_key);
            assert_ne!(rt.state.settings.appearance.ui_font.preset, old);
            assert!(find(&rt, "settings-ui-font-sheet").is_none());
            assert!(find(&rt, "settings-ui-font-content").is_none());

            let mut s = settings_state(SettingsSection::Terminal);
            s.settings.mobile_list_open = false;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            tap(&mut rt, "settings-terminal-font-trigger");
            if mobile {
                within(&rt, "settings-terminal-font-sheet", vw, vh);
                assert!(find(&rt, "settings-terminal-font-content").is_none());
            } else {
                within(&rt, "settings-terminal-font-content", vw, vh);
                assert!(find(&rt, "settings-terminal-font-sheet").is_none());
            }
            escape(&mut rt);
            assert!(find(&rt, "settings-terminal-font-sheet").is_none());
            assert!(find(&rt, "settings-terminal-font-content").is_none());

            let mut s = settings_state(SettingsSection::Harnesses);
            s.settings.mobile_list_open = false;
            s.settings_edit_preset("preset_codex_fast");
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            tap(&mut rt, "preset-model-select-trigger");
            if mobile {
                within(&rt, "preset-model-select-sheet", vw, vh);
                assert!(find(&rt, "preset-model-select-content").is_none());
            } else {
                within(&rt, "preset-model-select-content", vw, vh);
                assert!(find(&rt, "preset-model-select-sheet").is_none());
            }
            escape(&mut rt);
            assert!(
                rt.state.settings.preset_editor.is_some(),
                "closing the picker leaves the preset dialog open at {vw}"
            );
            assert!(find(&rt, "preset-model-select-sheet").is_none());
            assert!(find(&rt, "preset-model-select-content").is_none());

            let mut s = settings_state(SettingsSection::McpServers);
            s.settings.mobile_list_open = false;
            s.settings_add_mcp();
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            tap(&mut rt, "mcp-server-auth-trigger");
            if mobile {
                within(&rt, "mcp-server-auth-sheet", vw, vh);
                assert!(find(&rt, "mcp-server-auth-content").is_none());
            } else {
                within(&rt, "mcp-server-auth-content", vw, vh);
                assert!(find(&rt, "mcp-server-auth-sheet").is_none());
            }
            escape(&mut rt);
            assert!(find(&rt, "mcp-server-auth-sheet").is_none());
            assert!(find(&rt, "mcp-server-auth-content").is_none());
            for (trigger, prefix) in [
                (
                    "settings-summary-model-select-trigger",
                    "settings-summary-model-select",
                ),
                (
                    "settings-summary-reasoning-select-trigger",
                    "settings-summary-reasoning-select",
                ),
            ] {
                let mut s = settings_state(SettingsSection::AutoSummaries);
                s.settings.mobile_list_open = false;
                s.settings.auto_summaries.models.claude = "claude-opus-4-6".into();
                s.settings.auto_summaries.reasoning.claude = Some("high".into());
                s.settings.summary_ui.saved = Some(s.settings.auto_summaries.clone());
                let summary_vh = if mobile { 1100.0 } else { vh };
                let mut rt =
                    Runtime::new(s, crate::views::view, (vw, summary_vh), Env::new(true, 1.0));
                for &font in rune_theme_opencode::FONTS {
                    rt.add_font(font);
                }
                let (sans, mono) = rune_theme_opencode::FAMILIES;
                rt.set_font_families(sans, mono);
                rt.on_key = Some(crate::app_on_key);
                settle(&mut rt);
                within(&rt, trigger, vw, summary_vh);
                tap(&mut rt, trigger);
                let (sheet, content) = (format!("{prefix}-sheet"), format!("{prefix}-content"));
                if mobile {
                    within(&rt, &sheet, vw, summary_vh);
                    assert!(find(&rt, &content).is_none());
                } else {
                    within(&rt, &content, vw, summary_vh);
                    assert!(find(&rt, &sheet).is_none());
                }
                escape(&mut rt);
                assert!(find(&rt, &sheet).is_none() && find(&rt, &content).is_none());
            }
        }
    }

    #[test]
    fn summaries_show_availability_catalogue_reasoning_and_test_state() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::AutoSummaries);
            s.settings.auto_summaries.models.claude = "claude-opus-4-6".into();
            s.settings.auto_summaries.reasoning.claude = Some("high".into());
            s.settings.summary_ui.test_passed = true;
            s.settings.summary_ui.test_error = Some("Provider refused".into());
            s.settings.catalog.providers.claude.as_mut().unwrap().error =
                Some("stale cache".into());
            s.settings.summary_last_error = Some("Earlier failure".into());
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in [
                "settings-summary-enabled",
                "settings-summary-provider",
                "settings-summary-model",
                "settings-summary-reasoning",
                "settings-summary-interval",
                "settings-summary-test",
                "settings-summary-test-passed",
                "settings-summary-test-error",
                "settings-summary-catalog-error",
                "settings-summary-last-error",
            ] {
                within(&rt, key, vw, vh);
            }

            // An unavailable provider explains itself and hides reasoning on OpenCode.
            rt.update(|st, _| {
                st.settings.auto_summaries.provider =
                    patterm_protocol::auto_summaries::SummaryProvider::Opencode
            });
            settle(&mut rt);
            within(&rt, "settings-summary-provider-reason", vw, vh);
            assert!(find(&rt, "settings-summary-reasoning").is_none());
        }
    }

    #[test]
    fn harnesses_show_installed_info_and_allow_add_when_all_presets_are_cleared() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::Harnesses);
            s.settings.presets.presets.clear();
            s.settings.presets.default_preset_id_by_harness = Default::default();
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for harness in ["claude", "codex", "opencode", "agy"] {
                within(&rt, &format!("settings-section-{harness}"), vw, vh);
                within(&rt, &format!("settings-preset-add-{harness}"), vw, vh);
                within(&rt, &format!("settings-harness-info-{harness}"), vw, vh);
            }
            within(&rt, "settings-section-installed", vw, vh);
            rt.update(|st, _| {
                st.settings_add_preset(patterm_protocol::harnesses::HarnessId::Claude)
            });
            settle(&mut rt);
            assert!(
                rt.state.settings.preset_editor.is_some(),
                "Add profile opens the preset editor at {vw}x{vh}"
            );
            within(&rt, "preset-editor", vw, vh);
            within(&rt, "preset-make-default", vw, vh);
            assert!(rt.state.settings.preset_editor.as_ref().unwrap().make_default);
        }
    }

    #[test]
    fn live_hydration_clears_demo_settings() {
        let mut rt = Runtime::new(
            settings_state(SettingsSection::Bots),
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        assert!(!rt.state.settings.bots.is_empty());
        rt.update(|s, tx| s.on_net_event(crate::net::NetEvent::Connected, tx));
        settle(&mut rt);
        let st = &rt.state.settings;
        assert!(st.labels.is_empty(), "demo labels leaked");
        assert!(st.bots.is_empty(), "demo bots leaked");
        assert!(st.harnesses.is_empty() && st.presets.presets.is_empty());
        assert!(st.mcp.servers.is_empty(), "demo MCP servers leaked");
        assert!(st.hosts.is_none(), "demo hosts leaked");
        assert!(st.ui_font_custom.text.is_empty(), "demo custom font leaked");
        assert!(st.remote.is_none(), "demo remote access leaked");
        assert!(st.updates.state.is_none(), "demo update state leaked");
        assert!(!st.telemetry.loaded && st.telemetry.api_key.text.is_empty());
        assert!(st.idle_minutes.is_none() && st.summary_providers.is_empty());
        assert!(st.catalog.providers.claude.is_none(), "demo model catalogue leaked");
    }

    #[test]
    fn preset_dialog_uses_the_model_catalogue_and_hides_non_codex_speed() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::Harnesses);
            s.settings_edit_preset("preset_codex_fast");
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            within(&rt, "settings-models-refresh", vw, vh);
            within(&rt, "preset-editor", vw, vh);
            within(&rt, "preset-model-select-trigger", vw, vh);
            within(&rt, "preset-reasoning-select-trigger", vw, vh);
            within(&rt, "preset-speed-select-trigger", vw, vh);
            assert!(
                find(&rt, "preset-custom-model").is_none(),
                "the custom ID field only shows for a custom model"
            );

            // Codex is the only harness with a speed; Claude keeps model and reasoning.
            rt.update(|st, _| st.settings_edit_preset("preset_opus_high"));
            settle(&mut rt);
            within(&rt, "preset-model-select-trigger", vw, vh);
            within(&rt, "preset-reasoning-select-trigger", vw, vh);
            assert!(find(&rt, "preset-speed-select-trigger").is_none());

            // Choosing a custom model reveals its ID field.
            rt.update(|st, _| {
                st.settings_preset_model_chosen(crate::state::settings::CUSTOM_MODEL)
            });
            settle(&mut rt);
            within(&rt, "preset-custom-model", vw, vh);
            assert!(
                find(&rt, "preset-reasoning-select").is_none(),
                "reasoning waits for a model"
            );
        }
    }

    #[test]
    fn harness_section_summarises_the_model_catalogue() {
        let mut rt = Runtime::new(
            settings_state(SettingsSection::Harnesses),
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        within(&rt, "settings-preset-preset_codex_fast", 1280.0, 800.0);
        within(&rt, "settings-preset-preset_opus_high", 1280.0, 800.0);
    }

    #[test]
    fn settings_host_picker_opens_remote_mcp_from_another_page() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::LookAndFeel);
            s.settings.mobile_list_open = vw < 640.0;
            s.conn = crate::state::ConnState::Live;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in ["settings-host-trigger", "settings-host-option-mac-studio"] {
                within(&rt, key, vw, vh);
                let [x, y, w, h] = find(&rt, key).unwrap().target;
                rt.pointer_move(x + w * 0.5, y + h * 0.5);
                settle(&mut rt);
                rt.pointer_down(x + w * 0.5, y + h * 0.5);
                rt.pointer_up(x + w * 0.5, y + h * 0.5);
                settle(&mut rt);
            }
            assert_eq!(rt.state.settings.host.selected(), Some("mac-studio"));
            within(&rt, "settings-panel-mcp", vw, vh);
        }
    }

    #[test]
    fn paired_host_opens_its_mcp_editor_on_desktop_and_phone() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let s = settings_state(SettingsSection::Hosts);
            let server = s.settings.mcp.servers[0].clone();
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in ["settings-peer-host_mac-mcp", "settings-mcp-edit-mcp_linear"] {
                within(&rt, key, vw, vh);
                let [x, y, w, h] = find(&rt, key).unwrap().target;
                rt.pointer_move(x + w * 0.5, y + h * 0.5);
                settle(&mut rt);
                rt.pointer_down(x + w * 0.5, y + h * 0.5);
                rt.pointer_up(x + w * 0.5, y + h * 0.5);
                settle(&mut rt);
                assert_eq!(rt.state.settings.host.selected(), Some("mac-studio"));
                assert_eq!(rt.state.settings.section, SettingsSection::McpServers);
                if key == "settings-peer-host_mac-mcp" {
                    assert!(rt.state.settings.mcp.servers.is_empty());
                    rt.update(|st, _| st.settings.mcp.servers = vec![server.clone()]);
                    settle(&mut rt);
                }
            }
            within(&rt, "mcp-editor", vw, vh);
            let ed = rt.state.settings.mcp.editor.as_ref().unwrap();
            assert_eq!(ed.name.text, "linear");
            assert_eq!(ed.pin.host.as_deref(), Some("mac-studio"));
        }
    }

    #[test]
    fn mcp_editor_shows_credentials_arguments_and_destination_review() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::McpServers);
            s.settings_add_mcp();
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in [
                "settings-panel-mcp",
                "settings-mcp-import",
                "settings-mcp-add",
                "settings-mcp-edit-mcp_linear",
                "settings-mcp-test-mcp_linear",
                "settings-mcp-delete-mcp_linear",
                "settings-mcp-patterm-tools",
                "settings-mcp-patterm-permissions",
                "mcp-editor",
                "mcp-server-name",
                "mcp-server-transport",
                "mcp-server-url",
                "mcp-server-auth-trigger",
                "mcp-add-header",
                "mcp-advanced-toggle",
                "mcp-server-delivery",
                "mcp-enabled",
                "mcp-editor-cancel",
                "mcp-editor-submit",
            ] {
                within(&rt, key, vw, vh);
            }
            rt.update(|st, _| {
                st.settings_mcp_editor_add_header();
                let ed = st.settings.mcp.editor.as_mut().unwrap();
                ed.headers[0].key = rune::TextEdit::new("Authorization");
                ed.headers[0].value = rune::TextEdit::new("Bearer synthetic");
                st.settings_mcp_editor_toggle_advanced();
            });
            settle(&mut rt);
            for key in [
                "mcp-header-key-1",
                "mcp-header-value-1",
                "mcp-header-remove-1",
                "mcp-server-client-id",
                "mcp-server-client-secret",
                "mcp-server-scopes",
            ] {
                within(&rt, key, vw, vh);
            }
            rt.update(|st, _| {
                st.settings_mcp_editor_set_kind(crate::state::settings::McpKind::Stdio);
                st.settings_mcp_editor_add_env();
                let ed = st.settings.mcp.editor.as_mut().unwrap();
                ed.env[0].key = rune::TextEdit::new("TOKEN");
                ed.env[0].value = rune::TextEdit::new("synthetic");
            });
            settle(&mut rt);
            for key in [
                "mcp-server-command",
                "mcp-server-args",
                "mcp-env-key-1",
                "mcp-env-value-1",
                "mcp-add-env",
            ] {
                within(&rt, key, vw, vh);
            }
            assert!(find(&rt, "mcp-advanced-toggle").is_none());
            assert!(find(&rt, "mcp-server-url").is_none());

            rt.update(|st, _| {
                st.settings_mcp_editor_set_kind(crate::state::settings::McpKind::Http);
                let ed = st.settings.mcp.editor.as_mut().unwrap();
                ed.destination_review = Some(crate::state::settings::mcp::DestinationReview {
                    old: "headers (Authorization); OAuth client ID, client secret; saved sign-in"
                        .into(),
                    current: "headers (Authorization)".into(),
                });
            });
            settle(&mut rt);
            for key in [
                "mcp-destination-review",
                "mcp-destination-back",
                "mcp-destination-remove",
                "mcp-destination-keep",
            ] {
                within(&rt, key, vw, vh);
            }
            assert!(rt.state.settings.mcp.editor.as_ref().unwrap().destination_review.is_some());
        }
    }

    #[test]
    fn mcp_permissions_dialog_filters_and_uses_a_phone_bottom_drawer() {
        use patterm_protocol::mcp_servers::{McpToolAnnotations, McpToolPermission, McpToolPolicy};
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mobile = vw < 640.0;
            let mut s = settings_state(SettingsSection::McpServers);
            s.mcp_open_permissions("mcp_linear", "linear");
            {
                let perms = s.settings.mcp.permissions.as_mut().unwrap();
                perms.tools = vec![
                    McpToolPermission {
                        name: "search".into(),
                        description: "Search issues".into(),
                        annotations: Some(McpToolAnnotations {
                            read_only_hint: Some(true),
                            destructive_hint: Some(false),
                            idempotent_hint: None,
                            open_world_hint: None,
                        }),
                        default_policy: McpToolPolicy::Allow,
                        override_policy: None,
                        effective_policy: McpToolPolicy::Allow,
                    },
                    McpToolPermission {
                        name: "write_tool".into(),
                        description: "Change an issue".into(),
                        annotations: None,
                        default_policy: McpToolPolicy::Ask,
                        override_policy: None,
                        effective_policy: McpToolPolicy::Ask,
                    },
                ];
                perms.selects.entry("search".into()).or_default();
                perms.selects.entry("write_tool".into()).or_default();
            }
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            for key in [
                "mcp-permissions-editor",
                "mcp-permissions-filter",
                "mcp-permissions-refresh",
                "mcp-permission-search",
                "mcp-permission-write_tool",
                "mcp-permission-policy-search-trigger",
                "mcp-permission-policy-write_tool-trigger",
            ] {
                within(&rt, key, vw, vh);
            }

            rt.update(|st, _| {
                st.settings.mcp.permissions.as_mut().unwrap().filter = rune::TextEdit::new("write");
            });
            settle(&mut rt);
            assert!(find(&rt, "mcp-permission-search").is_none());
            within(&rt, "mcp-permission-write_tool", vw, vh);
            rt.update(|st, _| {
                st.settings.mcp.permissions.as_mut().unwrap().filter = rune::TextEdit::new("");
            });
            settle(&mut rt);

            let [x, y, w, h] = find(&rt, "mcp-permission-policy-search-trigger")
                .expect("policy trigger")
                .target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            if mobile {
                within(&rt, "mcp-permission-policy-search-sheet", vw, vh);
                assert!(find(&rt, "mcp-permission-policy-search-content").is_none());
            } else {
                within(&rt, "mcp-permission-policy-search-content", vw, vh);
                assert!(find(&rt, "mcp-permission-policy-search-sheet").is_none());
            }
            let option_key = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting)
                .filter_map(|e| e.key)
                .find(|key| key.ends_with("-option-deny"))
                .expect("deny option");
            assert!(
                option_key.starts_with("mcp-permission-policy-search-option-"),
                "{option_key}"
            );
            let [ox, oy, ow, oh] = find(&rt, &option_key).unwrap().target;
            rt.pointer_move(ox + ow * 0.5, oy + oh * 0.5);
            settle(&mut rt);
            rt.pointer_down(ox + ow * 0.5, oy + oh * 0.5);
            rt.pointer_up(ox + ow * 0.5, oy + oh * 0.5);
            settle(&mut rt);
            assert!(
                rt.state
                    .settings
                    .mcp
                    .permissions
                    .as_ref()
                    .unwrap()
                    .tools
                    .iter()
                    .find(|t| t.name == "search")
                    .unwrap()
                    .override_policy
                    == Some(McpToolPolicy::Deny)
            );
            assert!(find(&rt, "mcp-permission-policy-search-sheet").is_none());
            assert!(find(&rt, "mcp-permission-policy-search-content").is_none());
        }
    }

    #[test]
    fn hosts_page_edits_pairs_at_desktop_and_phone_sizes() {
        use patterm_protocol::hosts::{HostProjects, LinkSuggestion, LinkableProject};
        let seed = || {
            let mut s = settings_state(SettingsSection::Hosts);
            s.conn = crate::state::ConnState::Live;
            s.host_edit_toggle_peer("host_mac");
            let projects = HostProjects {
                host_id: "host_mac".into(),
                local: vec![
                    LinkableProject {
                        id: "proj_0".into(),
                        name: "project-0".into(),
                        path: "/src/project-0".into(),
                        git_remote: Some("git@github.com:example/project-0.git".into()),
                    },
                    LinkableProject {
                        id: "proj_alpha".into(),
                        name: "alpha".into(),
                        path: "/src/alpha".into(),
                        git_remote: Some("git@github.com:example/alpha.git".into()),
                    },
                ],
                remote: vec![
                    LinkableProject {
                        id: "remote_0".into(),
                        name: "project-0".into(),
                        path: "/remote/project-0".into(),
                        git_remote: Some("git@github.com:example/project-0.git".into()),
                    },
                    LinkableProject {
                        id: "remote_alpha".into(),
                        name: "alpha".into(),
                        path: "/remote/alpha".into(),
                        git_remote: Some("git@github.com:example/alpha.git".into()),
                    },
                ],
                links: Vec::new(),
                suggestions: vec![
                    LinkSuggestion {
                        project_id: "proj_0".into(),
                        remote_project_id: "remote_0".into(),
                    },
                    LinkSuggestion {
                        project_id: "proj_alpha".into(),
                        remote_project_id: "remote_alpha".into(),
                    },
                ],
            };
            if let Some(ui) = s.settings.peer_edit.peers.get_mut("host_mac") {
                ui.projects = Some(projects);
                ui.projects_want_form = false;
            }
            s
        };
        for (vw, vh) in [(1280.0, 800.0), (760.0, 800.0), (390.0, 844.0)] {
            let mut rt = Runtime::new(seed(), crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            within(&rt, "settings-peer-host_mac", vw, vh);
            within(&rt, "settings-peer-host_mac-show", vw, vh);
            within(&rt, "settings-peer-host_mac-unpair", vw, vh);
            within(&rt, "settings-peer-host_mac-links-toggle", vw, vh);
            within(&rt, "settings-peer-host_mac-links", vw, vh);
            within(&rt, "settings-peer-host_mac-link-proj_0", vw, vh);
            within(&rt, "settings-peer-host_mac-unlink-proj_0", vw, vh);
            within(&rt, "settings-peer-host_mac-suggestion-proj_alpha", vw, vh);
            within(&rt, "settings-peer-host_mac-suggest-link-proj_alpha", vw, vh);
            within(&rt, "settings-peer-host_mac-link-start", vw, vh);

            rt.update(|st, _| st.host_edit_start_linking("host_mac"));
            settle(&mut rt);
            within(&rt, "settings-peer-host_mac-link-form", vw, vh);
            within(&rt, "settings-peer-host_mac-link-local-trigger", vw, vh);
            within(&rt, "settings-peer-host_mac-link-remote-trigger", vw, vh);
            within(&rt, "settings-peer-host_mac-link-submit", vw, vh);
            within(&rt, "settings-peer-host_mac-link-cancel", vw, vh);

            for peer_key in [
                "settings-peer-host_mac-link-local",
                "settings-peer-host_mac-link-remote",
            ] {
                let mut picker =
                    Runtime::new(seed(), crate::views::view, (vw, vh), Env::new(true, 1.0));
                picker.on_key = Some(crate::app_on_key);
                settle(&mut picker);
                picker.update(|st, _| st.host_edit_start_linking("host_mac"));
                settle(&mut picker);
                let trigger_key = format!("{peer_key}-trigger");
                picker.update(|_, tx| tx.scroll_into_view(trigger_key.clone()));
                settle(&mut picker);
                let [x, y, w, h] = find(&picker, &trigger_key).unwrap().rect;
                picker.pointer_move(x + w * 0.5, y + h * 0.5);
                settle(&mut picker);
                picker.pointer_down(x + w * 0.5, y + h * 0.5);
                picker.pointer_up(x + w * 0.5, y + h * 0.5);
                settle(&mut picker);
                let (sheet_key, pop_key) =
                    (format!("{peer_key}-sheet"), format!("{peer_key}-content"));
                if vw < 640.0 {
                    within(&picker, &sheet_key, vw, vh);
                    assert!(find(&picker, &pop_key).is_none(), "no anchored picker on a phone");
                } else {
                    within(&picker, &pop_key, vw, vh);
                    assert!(find(&picker, &sheet_key).is_none(), "no bottom sheet on desktop");
                }
                picker.key(rune::KeyEvent {
                    key: rune::Key::Escape,
                    mods: rune::Mods::default(),
                });
                settle(&mut picker);
                assert!(find(&picker, &sheet_key).is_none() && find(&picker, &pop_key).is_none());
                assert!(find(&picker, "settings-peer-host_mac-link-form").is_some());
            }

            rt.update(|st, _| st.host_edit_ask_unlink("host_mac", "proj_0"));
            settle(&mut rt);
            within(&rt, "settings-confirm-unlink-dialog", vw, vh);
            rt.update(|st, _| st.host_edit_cancel_unlink());
            settle(&mut rt);
            assert!(find(&rt, "settings-confirm-unlink-dialog").is_none());

            rt.update(|st, _| st.host_edit_toggle_peer("host_laptop"));
            settle(&mut rt);
            within(&rt, "settings-peer-host_laptop", vw, vh);
            assert!(find(&rt, "settings-peer-host_laptop-link-start").is_none());
        }
    }

    #[test]
    fn history_page_shows_import_controls_and_remote_explanation() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::History);
            s.settings.history.recent_open = true;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            for key in [
                "settings-section-history-import",
                "settings-history-import-now",
                "settings-history-import-toasts",
                "settings-history-reset",
                "settings-history-recent",
                "settings-history-recent-list",
            ] {
                within(&rt, key, vw, vh);
            }
            let mut remote = settings_state(SettingsSection::History);
            remote.settings_choose_host(Some("mac-studio".into()));
            let mut rt = Runtime::new(remote, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            within(&rt, "settings-panel-history", vw, vh);
            within(&rt, "settings-history-remote-import-note", vw, vh);
            assert!(find(&rt, "settings-history-import-now").is_none());
        }
    }

    #[test]
    fn about_updates_render_and_confirm_the_installed_release_on_desktop_and_phone() {
        use patterm_protocol::updates::UpdateStatus;
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = Runtime::new(
                settings_state(SettingsSection::About),
                crate::views::view,
                (vw, vh),
                Env::new(true, 1.0),
            );
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            within(&rt, "settings-panel-about", vw, vh);
            for key in [
                "settings-update-notes",
                "settings-update-restart",
                "settings-update-auto-check",
                "settings-update-prerelease",
                "settings-version",
            ] {
                within(&rt, key, vw, vh);
            }
            assert!(find(&rt, "settings-update-dialog").is_none());

            rt.click("settings-update-auto-check");
            settle(&mut rt);
            assert!(!rt.state.settings.updates.state.as_ref().unwrap().settings.auto_check);

            rt.click("settings-update-restart");
            settle(&mut rt);
            within(&rt, "settings-update-confirm-dialog", vw, vh);
            within(&rt, "settings-update-cancel", vw, vh);
            within(&rt, "settings-update-apply", vw, vh);
            let dialog = find(&rt, "settings-update-confirm-dialog").unwrap().target;
            assert!(
                dialog[0] >= 0.0 && dialog[0] + dialog[2] <= vw + 0.5,
                "dialog fits width: {dialog:?} at {vw}"
            );

            rt.click("settings-update-cancel");
            settle(&mut rt);
            assert!(find(&rt, "settings-update-dialog").is_none());
            assert!(rt.state.settings.updates.confirm.is_none());

            rt.click("settings-update-restart");
            settle(&mut rt);
            rt.update(|st, _| {
                st.settings.updates.state.as_mut().unwrap().latest.as_mut().unwrap().version =
                    "0.9.1".into();
            });
            settle(&mut rt);
            within(&rt, "settings-update-refresh", vw, vh);
            rt.click("settings-update-refresh");
            settle(&mut rt);
            assert_eq!(rt.state.settings.updates.confirm.as_ref().unwrap().version, "0.9.1");
            assert!(find(&rt, "settings-update-refresh").is_none());

            rt.click("settings-update-apply");
            settle(&mut rt);
            assert!(find(&rt, "settings-update-dialog").is_none());
            assert_eq!(
                rt.state.settings.updates.state.as_ref().unwrap().status,
                UpdateStatus::Installing
            );
            assert!(rt.state.settings.updates.confirm.is_none());
            assert!(find(&rt, "settings-update-restart").is_none());
        }
    }

    #[test]
    fn telemetry_section_edits_and_sends_feedback_on_desktop_and_phone() {
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = Runtime::new(
                settings_state(SettingsSection::Telemetry),
                crate::views::view,
                (vw, vh),
                Env::new(true, 1.0),
            );
            settle(&mut rt);
            within(&rt, "settings-panel-telemetry", vw, vh);
            for key in [
                "settings-section-posthog",
                "settings-telemetry-key",
                "settings-telemetry-region",
                "settings-telemetry-enabled",
                "settings-section-feedback",
                "settings-telemetry-note",
                "settings-telemetry-like",
                "settings-telemetry-dislike",
            ] {
                within(&rt, key, vw, vh);
            }
            assert!(find(&rt, "settings-telemetry-feedback-status").is_none());

            // Turning telemetry off hides feedback, and opting back in creates a fresh epoch.
            rt.click("settings-telemetry-enabled");
            settle(&mut rt);
            assert!(!rt.state.settings.telemetry.enabled);
            assert!(!rt.state.settings.telemetry.saved.enabled);
            assert!(rt.state.settings.telemetry.saved.epoch.is_none());
            assert!(find(&rt, "settings-section-feedback").is_none());

            rt.click("settings-telemetry-enabled");
            settle(&mut rt);
            assert!(rt.state.settings.telemetry.enabled);
            assert!(rt.state.settings.telemetry.saved.enabled);
            assert!(rt.state.settings.telemetry.saved.epoch.is_some());
            within(&rt, "settings-section-feedback", vw, vh);

            rt.update(|st, _| {
                st.settings.telemetry.note = rune::TextEdit::new("Works well");
            });
            settle(&mut rt);
            rt.click("settings-telemetry-like");
            settle(&mut rt);
            assert_eq!(rt.state.settings.telemetry.feedback_status.as_deref(), Some("Sent."));
            assert!(rt.state.settings.telemetry.note.text.is_empty());
            within(&rt, "settings-telemetry-feedback-status", vw, vh);
        }
    }

    #[test]
    fn about_and_telemetry_stay_put_when_the_settings_host_changes() {
        for section in [SettingsSection::About, SettingsSection::Telemetry] {
            for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
                let mut s = settings_state(section);
                s.conn = crate::state::ConnState::Live;
                let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
                settle(&mut rt);
                rt.update(|st, _| st.settings_choose_host(Some("mac-studio".into())));
                settle(&mut rt);
                assert_eq!(rt.state.settings.host.selected(), Some("mac-studio"));
                assert_eq!(rt.state.settings.section, section);
                within(&rt, &format!("settings-panel-{}", section.slug()), vw, vh);
                if section == SettingsSection::Telemetry {
                    assert!(!rt.state.settings.telemetry.loaded);
                } else {
                    assert!(rt.state.settings.updates.state.is_none());
                }
            }
        }
    }

    #[test]
    fn figures_settings_show_switch_templates_and_toggle_offline() {
        use crate::state::settings::figures::FigureTemplateRow;
        use patterm_protocol::figures::{TemplatePublisher, TemplateVersion};
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::Figures);
            s.settings.figures.enabled = Some(true);
            s.settings.figures.templates = Some(vec![
                FigureTemplateRow {
                    version: TemplateVersion {
                        name: "cards/verdict".into(),
                        version: 2,
                        description: "Latest card".into(),
                        sha256: "b".repeat(64),
                        published_by: TemplatePublisher {
                            role: "agent".into(),
                            name: Some("Builder".into()),
                        },
                        published_at: "2026-12-10T10:00:00Z".into(),
                    },
                    latest: true,
                    count: 2,
                },
                FigureTemplateRow {
                    version: TemplateVersion {
                        name: "cards/verdict".into(),
                        version: 1,
                        description: "First card".into(),
                        sha256: "a".repeat(64),
                        published_by: TemplatePublisher {
                            role: "assistant".into(),
                            name: Some("Assistant".into()),
                        },
                        published_at: "2026-12-09T10:00:00Z".into(),
                    },
                    latest: false,
                    count: 2,
                },
            ]);
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            within(&rt, "settings-figures-enabled", vw, vh);
            within(&rt, "settings-section-figures-templates", vw, vh);
            within(&rt, "settings-section-figures-agents", vw, vh);
            let latest = find(&rt, "settings-figure-template-cards-verdict-2")
                .expect("latest template listed");
            let older = find(&rt, "settings-figure-template-cards-verdict-1")
                .expect("older template listed");
            assert!(latest.target[1] < older.target[1], "newest version first");
            let text =
                rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n");
            assert!(text.contains("cards/verdict"));
            assert!(text.contains("v2") && text.contains("Latest"));
            assert!(text.contains("Published by agent \"Builder\""));

            let [x, y, w, h] = find(&rt, "settings-figures-enabled").unwrap().target;
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            assert_eq!(rt.state.settings.figures.enabled, Some(false));
        }
    }

    #[test]
    fn bots_settings_list_editor_and_dialogs_render_every_field() {
        use crate::state::settings::bots::FacePart;
        use patterm_protocol::bots::{
            BotAvatarKind, DiscordBotStatus, DiscordState, DiscordUserStatus,
        };
        use patterm_protocol::harnesses::HarnessId;
        use rune::TextEdit;
        use rune::{Key, KeyEvent, Mods};

        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::Bots);
            s.settings.bot_user_name = Some("Harry".into());
            s.settings.bots_ui.user_name = TextEdit::new("Harry");
            s.settings.bots.iter_mut().find(|b| b.id == "bot_scout").unwrap().pinned = true;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            let check = |rt: &mut Runtime<AppState>, key: &str| {
                rt.update(|_, tx| {
                    tx.instant();
                    tx.scroll_center_in_instant("settings-scroll", key.to_owned());
                });
                settle(rt);
                within(rt, key, vw, vh);
            };
            for key in [
                "settings-bot-bot_scout",
                "settings-bot-pin-bot_scout",
                "settings-bot-toggle-bot_scout",
                "settings-bot-settings-bot_scout",
                "bots-user-name",
            ] {
                check(&mut rt, key);
            }

            rt.update(|st, _| {
                let bot = st.settings.bots.iter_mut().find(|b| b.id == "bot_scout").unwrap();
                bot.voice.enabled = true;
                bot.discord.enabled = true;
                st.settings_edit_bot("bot_scout");
                st.settings.bot_editor.as_mut().unwrap().discord_status = Some(DiscordBotStatus {
                    bot_id: "bot_scout".into(),
                    enabled: true,
                    token_saved: true,
                    state: DiscordState::Connected,
                    reason: None,
                    user: Some(DiscordUserStatus {
                        id: "123456789012345678".into(),
                        username: "Scout".into(),
                    }),
                    invite_url: Some("https://discord.com/oauth2/authorize?client_id=1".into()),
                    error: None,
                });
            });
            settle(&mut rt);
            for key in [
                "settings-bot-back",
                "settings-bot-enabled",
                "settings-bot-delete",
                "bot-name",
                "bot-about",
                "bot-pinned",
                "bot-avatar-kind",
                "bot-face-part",
                "bot-face-color-red",
                "bot-face-shape-circle",
                "bot-face-finish-soft",
                "bot-face-marking-none",
                "bot-model-harness",
                "bot-copy-profile-trigger",
                "bot-model-trigger",
                "bot-reasoning-trigger",
                "bot-projects-kind",
                "bot-project-proj_patterm",
                "bot-digests",
                "bot-focus",
                "bot-requests",
                "bot-voice",
                "bot-voice-name-trigger",
                "bot-voice-profile",
                "bot-voice-acknowledgements",
                "bot-discord",
                "bot-discord-token",
                "bot-discord-users",
                "bot-discord-status",
                "bot-discord-status-text",
                "bot-discord-invite",
                "bot-discord-token-remove",
            ] {
                check(&mut rt, key);
            }
            assert!(
                find(&rt, "bot-speed-trigger").is_none(),
                "Claude has no speed selector without a service tier"
            );

            // FaceMaker tabs reveal their own option rows.
            rt.update(|st, _| st.settings_bot_set_avatar_part(FacePart::Face));
            settle(&mut rt);
            for key in [
                "bot-face-eyes-dots",
                "bot-face-mouth-smile",
                "bot-face-cheeks-off",
            ] {
                check(&mut rt, key);
            }
            rt.update(|st, _| st.settings_bot_set_avatar_part(FacePart::Hat));
            settle(&mut rt);
            for key in ["bot-face-hat-none", "bot-face-accent-red"] {
                check(&mut rt, key);
            }
            rt.update(|st, _| st.settings_bot_set_avatar_part(FacePart::Motion));
            settle(&mut rt);
            check(&mut rt, "bot-face-idle-blink");

            // Avatar emoji and picture controls.
            rt.update(|st, _| st.settings_bot_choose_avatar_kind(BotAvatarKind::Emoji));
            settle(&mut rt);
            for key in ["bot-emoji-palette-0", "bot-emoji-custom"] {
                check(&mut rt, key);
            }
            rt.update(|st, _| st.settings_bot_choose_avatar_kind(BotAvatarKind::Picture));
            settle(&mut rt);
            check(&mut rt, "bot-avatar-picture");
            // A saved picture decodes and paints in the avatar preview.
            let saved_picture = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAYAAACqaXHeAAAAZklEQVR42u3QQREAAAQAMFG89Y+jCzmcPVZg0VnzWQgQIECAAAECBAgQIECAAAECBAgQIECAAAECBAgQIECAAAECBAgQIECAAAECBAgQIECAAAECBAgQIECAAAECBAgQIECAAAH3LUIpUf8vOmtbAAAAAElFTkSuQmCC";
            rt.update(|st, _| st.settings_bot_set_picture(Some(saved_picture.into())));
            settle(&mut rt);
            check(&mut rt, "settings-bot-avatar-preview");
            let pixels = rt
                .capture_subtree_pixels("settings-bot-avatar-preview")
                .expect("the preview draws the saved picture");
            let (w, h, rgba) = pixels.to_rgba().expect("rgba");
            let i = (((h / 2) * w + w / 2) * 4) as usize;
            assert!(
                rgba[i] > 180 && rgba[i + 1] < 80 && rgba[i + 2] < 90 && rgba[i + 3] > 240,
                "picture pixels render red in the avatar preview, not the fallback face: {:?}",
                &rgba[i..i + 4]
            );

            // Custom model ID and error, then Codex speed selector.
            rt.update(|st, _| {
                st.settings_bot_choose_model(crate::state::settings::bots::CUSTOM_MODEL)
            });
            settle(&mut rt);
            for key in ["bot-custom-model", "bot-model-error"] {
                check(&mut rt, key);
            }
            rt.update(|st, _| st.settings_bot_choose_harness(HarnessId::Codex));
            settle(&mut rt);
            for key in [
                "bot-model-trigger",
                "bot-reasoning-trigger",
                "bot-speed-trigger",
            ] {
                check(&mut rt, key);
            }

            // Each harness pick starts a new conversation, so arrow keys only move.
            let harness = |st: &AppState| st.settings.bot_editor.as_ref().unwrap().model.harness;
            rt.focus_by_role_in("bot-model-harness", "radio", "Codex");
            for (key, then) in [
                (Key::Right, HarnessId::Codex),
                (Key::Text(" ".into()), HarnessId::OpenCode),
                (Key::Left, HarnessId::OpenCode),
                (Key::Text(" ".into()), HarnessId::Codex),
            ] {
                rt.key(KeyEvent {
                    key,
                    mods: Mods::default(),
                });
                settle(&mut rt);
                assert_eq!(harness(&rt.state), then);
            }

            // The model dropdown is a bottom drawer on a phone and an anchored menu on desktop.
            rt.on_key = Some(crate::app_on_key);
            // The profile rows reflow after a harness change. Use the actual
            // scroll offset and row position once the new controls have settled.
            let (_, offset) = rt.scroll_offset_f64("settings-scroll").unwrap();
            let top = find(&rt, "bot-model-trigger").unwrap().rect[1];
            let y = (offset as f32 + top - vh / 2.0).max(0.0);
            rt.update(|_, tx| tx.scroll_to_instant("settings-scroll", 0.0, y));
            settle(&mut rt);
            let [x, y, w, h] = find(&rt, "bot-model-trigger").unwrap().visible;
            assert!(w > 1.0 && h > 1.0, "picker visible at {vw}x{vh}: {x} {y} {w} {h}");
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            if vw < 640.0 {
                within(&rt, "bot-model-sheet", vw, vh);
                assert!(find(&rt, "bot-model-content").is_none());
            } else {
                within(&rt, "bot-model-content", vw, vh);
                assert!(find(&rt, "bot-model-sheet").is_none());
            }
            rt.key(KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
            settle(&mut rt);
            assert!(
                find(&rt, "bot-model-sheet").is_none() && find(&rt, "bot-model-content").is_none()
            );
            assert!(
                rt.state.settings.bot_editor.is_some(),
                "closing the select keeps the editor"
            );

            // A harness change shows the restart banner without the new-conversation action.
            for key in [
                "settings-bot-restart",
                "settings-bot-restart-later",
                "settings-bot-restart-now",
            ] {
                check(&mut rt, key);
            }
            assert!(find(&rt, "settings-bot-restart-new").is_none());

            // Saving a settings-needing field offers both resume and a new conversation.
            rt.update(|st, _| st.settings_bot_dismiss_restart("bot_scout"));
            settle(&mut rt);
            assert!(find(&rt, "settings-bot-restart").is_none());
            rt.update(|st, _| {
                st.settings.bot_editor.as_mut().unwrap().about = TextEdit::new("Watches CI.");
                st.settings_bot_save_about();
            });
            settle(&mut rt);
            for key in [
                "settings-bot-restart",
                "settings-bot-restart-later",
                "settings-bot-restart-new",
                "settings-bot-restart-now",
            ] {
                check(&mut rt, key);
            }

            // The assistant is fixed to All projects and has no Delete action.
            rt.update(|st, _| {
                let assistant = st.settings.bots.iter_mut().find(|b| b.id == "assistant").unwrap();
                assistant.voice.enabled = true;
                st.settings_edit_bot("assistant");
            });
            settle(&mut rt);
            check(&mut rt, "bot-speed-trigger");
            assert!(find(&rt, "settings-bot-delete").is_none());
            assert!(find(&rt, "bot-projects-kind-0").is_none());

            // Add bot dialog fields and Escape dismissal.
            rt.update(|st, _| st.settings_add_bot());
            settle(&mut rt);
            for key in [
                "bot-add-dialog",
                "bot-add-name",
                "bot-add-harness",
                "bot-add-cancel",
                "bot-add-submit",
            ] {
                within(&rt, key, vw, vh);
            }
            rt.key(KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
            settle(&mut rt);
            assert!(rt.state.settings.bots_ui.add.is_none());
            assert!(find(&rt, "bot-add-dialog").is_none());

            // Delete confirmation modal appears and Escape cancels it.
            rt.update(|st, _| st.settings_bot_request_delete("bot_scout"));
            settle(&mut rt);
            within(&rt, "settings-bot-confirm-dialog", vw, vh);
            rt.key(KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
            settle(&mut rt);
            assert!(rt.state.settings.bots_ui.confirm.is_none());
            assert!(find(&rt, "settings-bot-confirm-dialog").is_none());
        }
    }

    #[test]
    fn hosts_pairing_and_remote_access_controls_work_at_desktop_and_phone_sizes() {
        use patterm_protocol::bots::ASSISTANT_BOT_ID;
        use patterm_protocol::remote::RemoteAccessMode;
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let tap = |rt: &mut Runtime<AppState>, key: &str| {
                rt.update(|_, tx| tx.scroll_into_view(key.to_owned()));
                settle(rt);
                let [x, y, w, h] = find(rt, key)
                    .unwrap_or_else(|| panic!("{key} not mounted at {vw}x{vh}"))
                    .target;
                rt.pointer_move(x + w * 0.5, y + h * 0.5);
                settle(rt);
                rt.pointer_down(x + w * 0.5, y + h * 0.5);
                rt.pointer_up(x + w * 0.5, y + h * 0.5);
                settle(rt);
            };
            let escape = |rt: &mut Runtime<AppState>| {
                rt.key(KeyEvent {
                    key: Key::Escape,
                    mods: Mods::default(),
                });
                settle(rt);
            };

            // Hosts: actions, pairing code, pair form and local assistant.
            let mut rt = Runtime::new(
                settings_state(SettingsSection::Hosts),
                crate::views::view,
                (vw, vh),
                Env::new(true, 1.0),
            );
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            for key in [
                "settings-hosts-name",
                "settings-hosts-show-code",
                "settings-hosts-pair-toggle",
                "settings-hosts-local-assistant",
                "settings-peer-host_mac",
                "settings-hosts-empty",
            ] {
                if key == "settings-hosts-empty" {
                    assert!(find(&rt, key).is_none());
                    continue;
                }
                within(&rt, key, vw, vh);
            }
            tap(&mut rt, "settings-hosts-show-code");
            within(&rt, "settings-hosts-pairing-code", vw, vh);
            within(&rt, "settings-hosts-code-done", vw, vh);
            assert!(rt.state.settings.access.code.is_some());
            tap(&mut rt, "settings-hosts-code-done");
            assert!(rt.state.settings.access.code.is_none());
            assert!(find(&rt, "settings-hosts-pairing-code").is_none());

            tap(&mut rt, "settings-hosts-pair-toggle");
            for key in [
                "settings-hosts-pair-form",
                "settings-hosts-pair-url",
                "settings-hosts-pair-code",
                "settings-hosts-pair-submit",
                "settings-hosts-pair-cancel",
            ] {
                within(&rt, key, vw, vh);
            }
            rt.update(|st, _| {
                st.settings.access.pair_url = rune::TextEdit::new("https://other.ts.net");
                st.settings.access.pair_code = rune::TextEdit::new("ABCD-EFGH");
            });
            settle(&mut rt);
            tap(&mut rt, "settings-hosts-pair-submit");
            within(&rt, "settings-hosts-pair-error", vw, vh);
            assert!(rt.state.settings.access.pairing_open);
            tap(&mut rt, "settings-hosts-pair-cancel");
            assert!(find(&rt, "settings-hosts-pair-form").is_none());

            let before_assistant = rt
                .state
                .settings
                .bots
                .iter()
                .find(|bot| bot.id == ASSISTANT_BOT_ID)
                .unwrap()
                .enabled;
            tap(&mut rt, "settings-hosts-local-assistant");
            let after_assistant = rt
                .state
                .settings
                .bots
                .iter()
                .find(|bot| bot.id == ASSISTANT_BOT_ID)
                .unwrap()
                .enabled;
            assert_eq!(after_assistant, !before_assistant);

            // Remote access: mode, Tailscale owner, network bind, password form and sign out.
            let mut rt = Runtime::new(
                settings_state(SettingsSection::RemoteAccess),
                crate::views::view,
                (vw, vh),
                Env::new(true, 1.0),
            );
            rt.on_key = Some(crate::app_on_key);
            settle(&mut rt);
            for key in [
                "settings-remote-mode",
                "settings-remote-url",
                "settings-remote-owner",
                "settings-remote-password",
                "settings-remote-password-edit",
                "settings-remote-password-remove",
                "settings-remote-signout",
                "settings-section-access-reach",
                "settings-section-access-password",
            ] {
                within(&rt, key, vw, vh);
            }

            tap(&mut rt, "settings-remote-password-edit");
            for key in [
                "settings-remote-password-form",
                "settings-remote-current-password",
                "settings-remote-new-password",
                "settings-remote-repeat-password",
                "settings-remote-password-submit",
                "settings-remote-password-cancel",
            ] {
                within(&rt, key, vw, vh);
            }
            assert!(rt.state.settings.access.editing_password);
            tap(&mut rt, "settings-remote-password-cancel");
            assert!(!rt.state.settings.access.editing_password);
            assert!(find(&rt, "settings-remote-password-form").is_none());

            rt.update(|st, _| st.access_toggle_remote_owner());
            assert!(rt.state.settings.access.draft.owner_login.is_none());
            rt.update(|st, _| st.access_toggle_remote_owner());
            assert_eq!(
                rt.state.settings.access.draft.owner_login.as_deref(),
                Some("me@example.com")
            );

            // Press Network, the right-hand third of the segmented control.
            rt.update(|_, tx| tx.scroll_into_view("settings-remote-mode"));
            settle(&mut rt);
            let [x, y, w, h] = find(&rt, "settings-remote-mode").unwrap().target;
            rt.pointer_move(x + w * 5.0 / 6.0, y + h * 0.5);
            settle(&mut rt);
            rt.pointer_down(x + w * 5.0 / 6.0, y + h * 0.5);
            rt.pointer_up(x + w * 5.0 / 6.0, y + h * 0.5);
            settle(&mut rt);
            assert_eq!(rt.state.settings.access.draft.mode, RemoteAccessMode::Network);
            within(&rt, "settings-remote-network-warning", vw, vh);
            within(&rt, "settings-remote-bind-trigger", vw, vh);

            tap(&mut rt, "settings-remote-bind-trigger");
            let layer_key = if vw < 640.0 {
                assert!(find(&rt, "settings-remote-bind-content").is_none());
                "settings-remote-bind-sheet"
            } else {
                assert!(find(&rt, "settings-remote-bind-sheet").is_none());
                "settings-remote-bind-content"
            };
            within(&rt, layer_key, vw, vh);
            let option_key = "settings-remote-bind-option-100.64.0.7";
            within(&rt, option_key, vw, vh);
            tap(&mut rt, option_key);
            assert_eq!(rt.state.settings.access.draft.bind.as_deref(), Some("100.64.0.7"));
            assert!(find(&rt, layer_key).is_none());

            rt.update(|_, tx| tx.scroll_into_view("settings-remote-apply"));
            settle(&mut rt);
            within(&rt, "settings-remote-apply", vw, vh);
            within(&rt, "settings-remote-cancel", vw, vh);
            tap(&mut rt, "settings-remote-apply");
            assert_eq!(
                rt.state.settings.remote.as_ref().unwrap().saved.as_ref().unwrap().mode,
                RemoteAccessMode::Network
            );
            within(&rt, "settings-remote-notice", vw, vh);
            assert!(find(&rt, "settings-remote-apply").is_none());

            // Escape still closes the picker remnants after the page flow.
            escape(&mut rt);
        }
    }

    #[test]
    fn bots_remote_editor_hides_discord_and_uses_host_projects() {
        use patterm_protocol::bots::BotPurview;
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let demo = AppState::demo();
            let mut s = settings_state(SettingsSection::Bots);
            s.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            s.conn = crate::state::ConnState::Live;
            s.settings.hosts = demo.settings.hosts.clone();
            s.settings.presets = demo.settings.presets.clone();
            s.settings.catalog = demo.settings.catalog.clone();
            s.settings.harnesses = demo.settings.harnesses.clone();
            s.settings_choose_host(Some("mac-studio".into()));
            s.settings.section = SettingsSection::Bots;
            s.settings.bots = demo.settings.bots.clone();
            s.settings.bots.iter_mut().find(|b| b.id == "bot_scout").unwrap().purview =
                BotPurview::None;
            s.settings_edit_bot("bot_scout");
            s.settings_bot_choose_purview(crate::state::settings::bots::BotPurviewDraft::Named);
            assert_eq!(
                s.settings.bot_editor.as_ref().unwrap().pin.host.as_deref(),
                Some("mac-studio")
            );
            s.settings_on_net_reply(
                "settings:bots_projects:1#h1",
                true,
                Some(serde_json::json!([
                    { "id": "remote_docs", "name": "Docs", "kind": "workspace" }
                ])),
                None,
            );
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            let check = |rt: &mut Runtime<AppState>, key: &str| {
                rt.update(|_, tx| {
                    tx.instant();
                    tx.scroll_center_in_instant("settings-scroll", key.to_owned());
                });
                settle(rt);
                within(rt, key, vw, vh);
            };
            check(&mut rt, "bot-project-remote_docs");
            assert!(
                find(&rt, "bot-project-proj_patterm").is_none(),
                "local workbench projects are not listed for a paired host"
            );
            assert!(
                find(&rt, "bot-discord").is_none(),
                "Discord is hidden for a paired host"
            );
            assert!(find(&rt, "settings-bot-back").is_some());
        }
    }

    #[test]
    fn figures_settings_show_example_preview_is_pinned_and_read_only() {
        use crate::figure::NativeFigureHost;
        use crate::state::settings::figures::{
            FigureExamplePreview, FigureExampleStatus, FigureTemplateRow,
        };
        use patterm_protocol::figures::{TemplatePublisher, TemplateVersion};
        use std::collections::HashMap;
        use std::rc::Rc;
        let script = r#"
const ui = require("@rune/ui");
const patterm = require("patterm");
module.exports = {
  render() {
    return ui.col({ key: "example-root", pad: 8, gap: 6 }, [
      ui.text(`can=${patterm.canAnswer}`, { key: "example-can", color: "text" }),
      ui.row(
        {
          key: "example-answer",
          role: "button",
          px: 8,
          py: 4,
          onPress() {
            try { patterm.answer("demo", { label: "Yes", value: "yes" }); } catch (e) {}
          },
        },
        ["Answer example"]
      ),
    ]);
  },
};
"#;
        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let host = Rc::new(NativeFigureHost::new(
                "cards/verdict v2",
                script,
                &serde_json::json!({ "title": "Example 2" }),
                "cards/verdict version 2".into(),
                HashMap::new(),
                false,
            ));
            let mut s = settings_state(SettingsSection::Figures);
            s.messages.clear();
            s.conversation.observing = true;
            s.settings.figures.enabled = Some(true);
            s.settings.figures.templates = Some(vec![FigureTemplateRow {
                version: TemplateVersion {
                    name: "cards/verdict".into(),
                    version: 2,
                    description: "Latest card".into(),
                    sha256: "b".repeat(64),
                    published_by: TemplatePublisher {
                        role: "agent".into(),
                        name: Some("Builder".into()),
                    },
                    published_at: "2026-12-10T10:00:00Z".into(),
                },
                latest: true,
                count: 1,
            }]);
            s.settings.figures.example = Some(FigureExamplePreview {
                name: "cards/verdict".into(),
                version: 2,
                host: Some("mac-studio".into()),
                status: FigureExampleStatus::Ready {
                    host,
                    data: serde_json::json!({ "title": "Example 2" }),
                    sha256: "b".repeat(64),
                },
            });
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);
            let preview = find(&rt, "settings-figure-example-preview-cards-verdict-2")
                .expect("example preview mounted");
            assert!(preview.target[0] >= -0.5 && preview.target[0] + preview.target[2] <= vw + 0.5);
            assert!(find(&rt, "settings-figure-example-preview-cards-verdict-2:canvas").is_some());
            let text =
                rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n");
            assert!(text.contains("Hide example"));
            assert!(text.contains("from mac-studio"));
            assert!(text.contains("Read-only preview"));
            assert_eq!(
                find(&rt, "example-can").and_then(|el| el.text).as_deref(),
                Some("can=false"),
                "the example script never has an answer bridge"
            );

            rt.update(|_, tx| tx.scroll_into_view("example-answer".to_owned()));
            settle(&mut rt);
            let [x, y, w, h] = find(&rt, "example-answer").expect("script button").target;
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(&mut rt);
            rt.update(|st, tx| {
                st.poll(0.1, tx);
            });
            settle(&mut rt);
            assert!(
                rt.state.messages.iter().all(|row| !row.text.starts_with("Answer to demo")),
                "a Settings example cannot send an answer prompt"
            );
            assert!(find(&rt, "figure-fig_demo-0:answer-confirm").is_none());
            assert!(rt.state.settings.figures.example.is_some());

            rt.update(|_, tx| {
                tx.scroll_into_view("settings-figure-example-cards-verdict-2".to_owned())
            });
            settle(&mut rt);
            let [bx, by, bw, bh] = find(&rt, "settings-figure-example-cards-verdict-2")
                .expect("example action")
                .target;
            rt.pointer_down(bx + bw * 0.5, by + bh * 0.5);
            rt.pointer_up(bx + bw * 0.5, by + bh * 0.5);
            settle(&mut rt);
            assert!(rt.state.settings.figures.example.is_none());
            assert!(find(&rt, "settings-figure-example-preview-cards-verdict-2").is_none());

            // Opening it offline shows the connection error inline instead of
            // fetching from any other host.
            let [bx, by, bw, bh] = find(&rt, "settings-figure-example-cards-verdict-2")
                .expect("example action")
                .target;
            rt.pointer_down(bx + bw * 0.5, by + bh * 0.5);
            rt.pointer_up(bx + bw * 0.5, by + bh * 0.5);
            settle(&mut rt);
            assert!(find(&rt, "settings-figure-example-preview-cards-verdict-2:error").is_some());
            let text =
                rt.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n");
            assert!(text.contains("Connect to load this template's example."));
            assert_eq!(rt.state.settings.figures.example.as_ref().unwrap().host, None);
        }
    }

    #[test]
    fn harness_pickers_stay_inside_their_dialogs_on_a_phone() {
        let dialogs: [fn(&mut AppState); 2] = [
            |s| s.settings_add_bot(),
            |s| s.settings_add_preset(patterm_protocol::harnesses::HarnessId::Claude),
        ];
        for open in dialogs {
            let mut s = settings_state(SettingsSection::Harnesses);
            s.settings.mobile_list_open = false;
            open(&mut s);
            let mut rt = Runtime::new(s, crate::views::view, (360.0, 844.0), Env::new(true, 1.0));
            for &font in rune_theme_opencode::FONTS {
                rt.add_font(font);
            }
            let (sans, mono) = rune_theme_opencode::FAMILIES;
            rt.set_font_families(sans, mono);
            settle(&mut rt);
            let hidden = rt.scroll_max_f64("segments").expect("the names scroll").0;
            assert!(hidden > 0.0);
            let names = patterm_protocol::harnesses::HarnessId::ALL.map(|h| h.label());
            rt.focus_by_role_in("segments", "radio", names[0]);
            for _ in 1..names.len() {
                rt.key(KeyEvent {
                    key: Key::Right,
                    mods: Mods::default(),
                });
                settle(&mut rt);
            }
            let name = names[names.len() - 1];
            let last = rt.find_all_by_role_in("segments", "radio", name).remove(0);
            let view = find(&rt, "segments").unwrap().rect;
            assert!(
                last.rect[0] + last.rect[2] <= view[0] + view[2] + 0.5,
                "{name} at {:?} is cut off by {view:?}",
                last.rect
            );
        }
    }

    #[test]
    fn choosing_a_harness_shows_its_selected_preset() {
        let mut s = AppState::demo();
        s.mobile_screen = crate::state::MobileScreen::Detail;
        s.open_new_agent();
        let from = s.shell.launch_harness;
        let to = s.launch_harnesses().into_iter().find(|h| *h != from).unwrap();
        s.settings.presets.presets.clear();
        for harness in [from, to] {
            s.settings.presets.default_preset_id_by_harness.set(harness, None);
            for i in 0..8 {
                s.settings.presets.presets.push(patterm_protocol::harnesses::HarnessPreset {
                    id: format!("{}-{i}", harness.as_str()),
                    harness,
                    name: format!("Preset number {i}"),
                    model: None,
                    reasoning: None,
                    service_tier: None,
                    look: None,
                });
            }
        }
        let mut rt = Runtime::new(s, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        for &font in rune_theme_opencode::FONTS {
            rt.add_font(font);
        }
        let (sans, mono) = rune_theme_opencode::FAMILIES;
        rt.set_font_families(sans, mono);
        settle(&mut rt);
        rt.focus_by_role_in("launch-preset-row", "radio", "Preset number 0");
        for _ in 0..7 {
            rt.key(KeyEvent {
                key: Key::Right,
                mods: Mods::default(),
            });
            settle(&mut rt);
        }
        assert_eq!(rt.state.shell.launch_preset, 7);
        rt.click_by_role_in("launch-harness-row", "radio", to.label());
        settle(&mut rt);
        assert_eq!(rt.state.shell.launch_preset, 0);
        let first = rt
            .find_all_by_role_in("launch-preset-row", "radio", "Preset number 0")
            .remove(0);
        let row = find(&rt, "launch-preset-row").expect("presets").rect;
        assert!(first.rect[0] >= row[0], "{:?} starts before {row:?}", first.rect);
    }

    #[test]
    fn auto_mode_thresholds_panel_and_presets_render_within_both_viewports() {
        use patterm_protocol::auto_permissions::AutoPermissionPreset;

        for (vw, vh) in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut s = settings_state(SettingsSection::AutoMode);
            s.settings.auto_mode.thresholds_expanded = true;
            let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
            settle(&mut rt);

            for key in [
                "settings-auto-mode-preset",
                "settings-auto-mode-toggle-thresholds",
                "settings-auto-mode-thresholds-panel",
                "settings-auto-mode-threshold-min-in-scope",
                "settings-auto-mode-threshold-min-user-authorized",
                "settings-auto-mode-threshold-max-external",
                "settings-auto-mode-threshold-max-destructive",
                "settings-auto-mode-threshold-min-risk-low",
                "settings-auto-mode-threshold-max-risk-high-critical",
                "auto-dec-auto_demo_1",
            ] {
                let rect =
                    find(&rt, key).unwrap_or_else(|| panic!("missing key {key} at {vw}x{vh}")).rect;
                assert!(
                    rect[0] >= -0.5 && rect[0] + rect[2] <= vw + 0.5,
                    "{key} overflows width {vw}: {rect:?}"
                );
            }

            // Switch to Permissive, then step a threshold and reset back to preset.
            rt.update(|st, _| st.settings_auto_mode_set_preset(AutoPermissionPreset::Permissive));
            settle(&mut rt);
            assert_eq!(
                rt.state.settings.auto_mode.view.settings.preset,
                AutoPermissionPreset::Permissive
            );
            assert_eq!(rt.state.settings.auto_mode.view.settings.custom_thresholds, None);
            assert_eq!(
                rt.state.settings.auto_mode.view.settings.effective_thresholds().min_risk_low,
                0
            );

            rt.update(|st, _| {
                st.settings_auto_mode_step_threshold(
                    crate::state::settings::auto_mode::ThresholdField::MinRiskLow,
                    25,
                );
            });
            settle(&mut rt);
            assert!(rt.state.settings.auto_mode.view.settings.custom_thresholds.is_some());
            assert!(find(&rt, "settings-auto-mode-reset-thresholds").is_some());

            rt.update(|st, _| st.settings_auto_mode_reset_thresholds());
            settle(&mut rt);
            assert_eq!(rt.state.settings.auto_mode.view.settings.custom_thresholds, None);
            assert!(find(&rt, "settings-auto-mode-reset-thresholds").is_none());
        }
    }

    #[test]
    fn auto_mode_reloads_on_reentry_and_blocks_edits_until_loaded() {
        use crate::net::NetEvent;
        use crate::state::settings::auto_mode::ThresholdField;
        use patterm_protocol::auto_permissions::{
            AutoPermissionPreset, AutoPermissionSettingsView,
        };

        let mut s = AppState::live();
        s.net = Some(crate::net::NetClient::connect(
            String::new(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = crate::state::ConnState::Live;
        s.open_settings(SettingsSection::AutoMode);
        assert!(s.settings.auto_mode.loading);
        assert!(!s.settings.auto_mode.loaded);

        // Before settings arrive, edits must be ignored so defaults are never persisted.
        s.settings_auto_mode_step_threshold(ThresholdField::MinRiskLow, 5);
        assert_eq!(s.settings.auto_mode.view.settings.custom_thresholds, None);

        // Deliver saved Conservative settings.
        let mut view = AutoPermissionSettingsView::default();
        view.settings.preset = AutoPermissionPreset::Conservative;
        s.on_net_event(
            NetEvent::RpcReply {
                id: "settings:auto_mode:get".into(),
                ok: true,
                result: serde_json::to_value(view).ok(),
                error: None,
            },
            &mut Default::default(),
        );
        assert!(s.settings.auto_mode.loaded);
        assert!(!s.settings.auto_mode.loading);
        assert_eq!(
            s.settings.auto_mode.view.settings.preset,
            AutoPermissionPreset::Conservative
        );

        // Leave Settings and return: Auto mode must reload and block edits until loaded again.
        s.open_tab(crate::state::Tab::Conversation);
        assert!(!s.settings.auto_mode.loaded);
        s.open_settings(SettingsSection::AutoMode);
        assert!(s.settings.auto_mode.loading);
        assert!(s.settings.auto_mode.decisions_loading);
        assert!(!s.settings.auto_mode.loaded);

        s.settings_auto_mode_step_threshold(ThresholdField::MinRiskLow, 5);
        assert_eq!(s.settings.auto_mode.view.settings.custom_thresholds, None);

        // Reopen another section first, then select Auto mode via the rail: must trigger load.
        s.open_tab(crate::state::Tab::Conversation);
        s.open_settings(SettingsSection::LookAndFeel);
        assert!(!s.settings.auto_mode.loaded);
        assert!(!s.settings.auto_mode.loading);
        s.settings_select(SettingsSection::AutoMode);
        assert!(s.settings.auto_mode.loading);
        assert!(!s.settings.auto_mode.loaded);

        // After settings load, a settings data-changed push must still refresh Auto mode.
        let mut perm_view = AutoPermissionSettingsView::default();
        perm_view.settings.preset = AutoPermissionPreset::Permissive;
        s.on_net_event(
            NetEvent::RpcReply {
                id: "settings:auto_mode:get".into(),
                ok: true,
                result: serde_json::to_value(perm_view).ok(),
                error: None,
            },
            &mut Default::default(),
        );
        assert!(s.settings.auto_mode.loaded);
        assert!(!s.settings.auto_mode.loading);
        s.on_net_event(
            NetEvent::ServerPush {
                kind: "data-changed".into(),
                payload: serde_json::json!({"topics": ["settings"]}),
            },
            &mut Default::default(),
        );
        assert!(s.settings.auto_mode.loading);
    }
}
