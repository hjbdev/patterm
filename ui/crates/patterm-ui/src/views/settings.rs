//! Settings surface (`SettingsPage.vue` + `SettingsPanel` / `SettingsSection` / `SettingsRow` /
//! `SettingsItem`), matching Penpot Page 05 Section 3:
//! - a 208px section rail with group headings (desktop) or a back-nav section list (phone),
//! - a scrolling `max-w 760` panel: 15/600 title, caption description, `border-b white/6`,
//! - sections divided by `divide-y white/6`, each with a 168px heading column when wide,
//! - list sections framed `rounded-lg border white/6` with `divide-y` item rows.

use patterm_protocol::bots::ASSISTANT_BOT_ID;
use patterm_protocol::harnesses::{HarnessId, HarnessStatus};
use patterm_protocol::hosts::PeerLinkState;
use patterm_protocol::mcp_servers::{McpDelivery, McpTransport};
use patterm_protocol::notifications::{DeliveryLevel, NotificationUrgency};
use patterm_protocol::settings::{DiffViewer, TerminalFontPreset, UiFontPreset};
use patterm_protocol::status_labels::StatusLabelColor;
use rune::{Color, Cx, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{Badge, BadgeVariant, ComboboxOption, Kit, Placement, TextArea, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, faces, icons, r, status_label_palette, sz, ty};
use crate::state::settings::{
    BotScope, LICENCE_TEXT, McpKind, NOTIFICATION_SOURCES, STATUS_LABEL_LIMIT, SettingsConfirm,
    SettingsSection, TERMINAL_FONTS, UI_FONTS, harness_label, patterm_version, purview_label,
    source_level, wire_name,
};
use crate::state::{AppState, ConnState, StatusLabelEntry};

/// Desktop section rail width.
const NAV_W: f32 = 208.0;
/// The panel's widest measure (`max-w-3xl`-ish, Penpot 760).
const PANEL_MAX_W: f32 = 760.0;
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
        let card = w
            - sz::RAIL_W
            - sz::SIDEBAR_W
            - 8.0
            - if s.context.sidebar_open {
                sz::CONTEXT_POPOVER_W
            } else {
                0.0
            };
        (card - NAV_W - 1.0 - 56.0).min(PANEL_MAX_W)
    };
    let fit = Fit {
        mobile,
        wide: panel_w >= 600.0,
        roomy: panel_w >= 440.0,
    };

    let body = if mobile {
        if s.settings.mobile_list_open {
            mobile_list(s)
        } else {
            col()
                .key("settings-scroll")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .px(16.0)
                        .pt(4.0)
                        .pb(40.0)
                        .child(panel(s, k, fit, layer)),
                )
        }
    } else {
        row()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(nav_rail(s))
            .child(
                col()
                    .key("settings-scroll")
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(0.0)
                    .h_full()
                    .scroll(ScrollSpec::default())
                    .child(
                        col().w_full().px(28.0).pt(24.0).pb(40.0).child(
                            col()
                                .w_full()
                                .max_w(PANEL_MAX_W)
                                .child(panel(s, k, fit, layer)),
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
        .child(header(s, mobile))
        .child(body)
}

fn header(s: &AppState, mobile: bool) -> El {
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
            row()
                .key("settings-back")
                .role("button")
                .label("All settings")
                .focusable(true)
                .w(sz::TOUCH_MIN_H)
                .h(sz::TOUCH_MIN_H)
                .radius(r::LG)
                .continuous_corners()
                .center()
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .press_scale(0.95)
                .on_press(|st: &mut AppState| st.settings.mobile_list_open = true)
                .child(icon(&icons::ARROW_LEFT, 18.0).color(c.primary)),
        );
    } else if mobile {
        bar = bar.child(components::mobile_back_button());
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
    .children(conn_hint(s).map(|hint| {
        text(hint)
            .font(ty::caption())
            .color(c.text_muted)
            .single_line()
    }))
}

fn conn_hint(s: &AppState) -> Option<&'static str> {
    match s.conn {
        ConnState::Demo => Some("Offline demo"),
        ConnState::Live => None,
        _ => Some("Not connected"),
    }
}

// ── Navigation ────────────────────────────────────────────────────────────

fn nav_rail(s: &AppState) -> El {
    let c = ds::c();
    let mut list = col().w_full().gap(2.0);
    let mut last_group = "";
    for section in SettingsSection::ALL {
        if section.group() != last_group {
            last_group = section.group();
            list = list.child(
                text(last_group)
                    .px(12.0)
                    .pt(if list_is_first(section) { 0.0 } else { 12.0 })
                    .pb(4.0)
                    .font(ty::phone_tab(true))
                    .color(c.text_muted_80)
                    .single_line(),
            );
        }
        list = list.child(nav_item(s, section, false));
    }
    row()
        .key("settings-nav")
        .w(NAV_W)
        .h_full()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .px(10.0)
                .pt(16.0)
                .scroll(ScrollSpec::default())
                .child(list),
        )
        .child(el().w(1.0).h_full().fill(c.border_shell))
}

fn list_is_first(section: SettingsSection) -> bool {
    SettingsSection::ALL.first() == Some(&section)
}

fn section_icon(section: SettingsSection) -> &'static rune::Icon {
    match section {
        SettingsSection::LookAndFeel => &icons::PALETTE,
        SettingsSection::StatusLabels => &icons::TAG,
        SettingsSection::Bots => &icons::BOT,
        SettingsSection::Harnesses => &icons::CPU,
        SettingsSection::McpServers => &icons::PLUG,
        SettingsSection::HostsAndAccess => &icons::SERVER,
        SettingsSection::Notifications => &icons::BELL,
        SettingsSection::About => &icons::INFO,
    }
}

fn nav_item(s: &AppState, section: SettingsSection, mobile: bool) -> El {
    let c = ds::c();
    let active = !mobile && s.settings.section == section;
    let hint = nav_hint(s, section);
    row()
        .key(format!("settings-nav-{}", section.slug()))
        .role(if mobile { "button" } else { "tab" })
        .label(section.label())
        .focusable(true)
        .w_full()
        .h(if mobile { sz::PHONE_ROW_H } else { sz::BTN_SM })
        .px(12.0)
        .gap(10.0)
        .radius(r::MD)
        .continuous_corners()
        .center_y()
        .fill(if active {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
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
        .children(hint.map(|h| {
            text(h)
                .font(ty::phone_tab(false))
                .color(c.text_muted_80)
                .single_line()
        }))
        .children(mobile.then(|| icon(&icons::CHEVRON_RIGHT, 14.0).color(c.text_muted)))
}

/// Muted count beside a rail item (`useSettingsNavHints`).
fn nav_hint(s: &AppState, section: SettingsSection) -> Option<String> {
    let st = &s.settings;
    match section {
        SettingsSection::StatusLabels if !st.labels.is_empty() => Some(st.labels.len().to_string()),
        SettingsSection::Bots if !st.bots.is_empty() => Some(st.bots.len().to_string()),
        SettingsSection::McpServers if !st.mcp_servers.is_empty() => {
            Some(st.mcp_servers.len().to_string())
        }
        SettingsSection::HostsAndAccess => st
            .hosts
            .as_ref()
            .filter(|h| !h.peers.is_empty())
            .map(|h| h.peers.len().to_string()),
        _ => None,
    }
}

fn mobile_list(s: &AppState) -> El {
    let c = ds::c();
    let mut list = col().w_full().gap(2.0).px(8.0).pb(32.0);
    let mut last_group = "";
    for section in SettingsSection::ALL {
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

// ── Panel primitives ──────────────────────────────────────────────────────

fn panel(s: &AppState, k: &Kit, fit: Fit, layer: &mut Vec<El>) -> El {
    let section = s.settings.section;
    let (title, description, actions, sections): (&str, &str, Option<El>, Vec<El>) = match section {
        SettingsSection::LookAndFeel => (
            "Look & feel",
            "Workspace projects, the interface font and diff review. Changes apply as soon as you make them.",
            None,
            look_sections(s, k, fit, layer),
        ),
        SettingsSection::StatusLabels => (
            "Status labels",
            "A status label says why an agent is waiting, such as for a review or for CI. Agents pin one on themselves while they wait, and you can pin one from an agent's menu.",
            None,
            label_sections(s, k, fit),
        ),
        SettingsSection::Bots => (
            "Bots",
            "Persistent agents with a face. Each runs a harness with its own model, keeps one conversation, and works in the projects you let it reach.",
            Some(forms::compact_outline_button(
                "Add bot",
                false,
                |st: &mut AppState| st.settings_add_bot(),
                k,
            )),
            bot_sections(s, k, fit),
        ),
        SettingsSection::Harnesses => (
            "Harnesses",
            "The agent CLIs Patterm found on this host, and the model presets the launch menu offers for each.",
            None,
            harness_sections(s, k, fit),
        ),
        SettingsSection::McpServers => (
            "MCP servers",
            "External tools agents can reach. Harnesses without their own code mode call them through Patterm's execute namespaces.",
            Some(forms::compact_outline_button(
                "Add server",
                false,
                |st: &mut AppState| st.settings_add_mcp(),
                k,
            )),
            mcp_sections(s, k, fit),
        ),
        SettingsSection::HostsAndAccess => (
            "Hosts & access",
            "Paired hosts share agents across machines in linked projects. Remote access controls how browsers reach this server.",
            None,
            host_sections(s, fit),
        ),
        SettingsSection::Notifications => (
            "Notifications",
            "Which events reach you, and how far each goes: only in the app, or also on the desktop and subscribed phones.",
            None,
            notification_sections(s, k, fit),
        ),
        SettingsSection::About => (
            "About",
            "Version and licences. This page works offline.",
            None,
            about_sections(s, k, fit),
        ),
    };
    settings_panel(
        section,
        title,
        description,
        actions,
        s.settings.error.clone(),
        sections,
        fit,
    )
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
            text(title.to_owned())
                .font(ty::sidebar_title())
                .color(c.primary)
                .single_line()
        }))
        .child(
            text(description.to_owned())
                .font(ty::caption())
                .color(c.text_muted)
                .max_w(576.0)
                .wrap(),
        );
    let head = if fit.roomy {
        row()
            .w_full()
            .gap(16.0)
            .items_start()
            .child(heading)
            .children(actions)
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
                .children(error.map(|e| text(e).font(ty::caption()).color(c.danger).wrap())),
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
        .child(
            text(title.to_owned())
                .font(ty::tool_row_medium())
                .color(c.primary)
                .wrap(),
        )
        .children(description.map(|d| {
            text(d.to_owned())
                .font(ty::caption())
                .color(c.text_muted)
                .wrap()
        }))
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
    let c = ds::c();
    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(ty::tool_row())
                .color(c.primary)
                .wrap(),
        )
        .children(description.map(|d| text(d).font(ty::caption()).color(c.text_muted).wrap()));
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
        .continuous_corners()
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
    let actions_row = (!actions.is_empty()).then(|| row().gap(2.0).center_y().children(actions));
    if fit.roomy {
        row()
            .key(key)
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
            .key(key)
            .w_full()
            .px(14.0)
            .py(12.0)
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(main)
                    .children(control),
            )
            .children(actions_row.map(|a| a.ml(-8.0)))
    }
}

fn item_title(name: String) -> El {
    text(name)
        .font(ty::tool_row_medium())
        .color(ds::c().primary)
        .min_w(0.0)
        .truncate()
}

fn subtle_badge(label: &str, k: &Kit) -> El {
    Badge::new(label.to_owned())
        .variant(BadgeVariant::Subtle)
        .build(k)
}

fn field(label: &str, control: El) -> El {
    col()
        .w_full()
        .gap(6.0)
        .child(forms::field_label(label))
        .child(control)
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
        .continuous_corners()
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
fn preview_box(title: &str, sub: &str, mono: bool) -> El {
    let c = ds::c();
    col()
        .w_full()
        .padding(12.0)
        .gap(4.0)
        .radius(r::LG)
        .continuous_corners()
        .fill(c.row_hover)
        .child(
            text(title.to_owned())
                .font(if mono { ty::mono() } else { ty::body() })
                .color(c.primary)
                .wrap(),
        )
        .child(
            text(sub.to_owned())
                .font(if mono { ty::mono_xs() } else { ty::caption() })
                .color(c.text_muted)
                .wrap(),
        )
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
        Some(field_trigger(ui_label, trigger_w)),
        None,
        |st: &mut AppState, val, _| st.settings_set_ui_font(val),
        k,
        layer,
    );
    let mut ui_col = col()
        .w_full()
        .gap(12.0)
        .child(settings_row("Font", None, ui_select, false, fit));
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
                .build(k)
                .key("settings-ui-font-custom")
                .max_w(384.0),
            ),
        );
    }
    let ui_family = if a.ui_font.preset == UiFontPreset::Custom {
        a.ui_font.custom_family.as_str().to_owned()
    } else {
        ui_label.to_owned()
    };
    ui_col = ui_col.child(
        preview_box(
            "A space for your next idea.",
            "Projects, agents, and everything in between.",
            false,
        )
        .key("settings-ui-preview")
        .help(format!("Previewing {ui_family}")),
    );
    let interface = settings_section(
        "interface",
        "Interface",
        Some("Font for tabs, menus, and project views."),
        None,
        ui_col,
        fit,
    );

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
        Some(field_trigger(term_label, trigger_w)),
        None,
        |st: &mut AppState, val, _| st.settings_set_terminal_font(val),
        k,
        layer,
    );
    let mut term_col =
        col()
            .w_full()
            .gap(12.0)
            .child(settings_row("Font", None, term_select, false, fit));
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
                .build(k)
                .key("settings-terminal-font-custom")
                .max_w(384.0),
            ),
        );
    }
    term_col = term_col
        .child(preview_box(
            "$ cargo check --workspace",
            "Finished dev profile in 2.23s  ✓ 0 warnings",
            true,
        ))
        .child(settings_row(
            "Frame terminals",
            Some("Draw terminals inside a rounded container.".into()),
            forms::switch_only(
                a.terminal_container,
                "Frame terminals",
                |st: &mut AppState| {
                    let on = !st.settings.appearance.terminal_container;
                    st.settings_set_terminal_container(on);
                },
                k,
            ),
            true,
            fit,
        ));
    let terminal = settings_section(
        "terminal",
        "Terminal",
        Some("Font for process terminals and shells."),
        None,
        term_col,
        fit,
    );

    let conversations = settings_section(
        "conversations",
        "Conversations",
        Some("How transcripts summarise tool work."),
        None,
        col()
            .w_full()
            .gap(20.0)
            .child(settings_row(
                "Name tools in groups",
                Some("A collapsed tool group names its skills and MCP tools, as in MCP (notify_user).".into()),
                forms::switch_only(
                    a.conversation_tool_names,
                    "Name tools in groups",
                    |st: &mut AppState| {
                        let on = !st.settings.appearance.conversation_tool_names;
                        st.settings_set_tool_names(on);
                    },
                    k,
                ),
                true,
                fit,
            ))
            .child(settings_row(
                "History import notices",
                Some("Show a notice when Patterm imports conversation history.".into()),
                forms::switch_only(
                    a.history_import_toasts,
                    "History import notices",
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
                None,
                Some(diff_idx),
                "Diff review layout",
                |st: &mut AppState, i, _| {
                    st.settings_set_diff_viewer(if i == 0 {
                        DiffViewer::Drawer
                    } else {
                        DiffViewer::Deck
                    })
                },
                k,
            )
            .key("settings-diff-layout"),
            false,
            fit,
        ),
        fit,
    );
    vec![projects, interface, terminal, conversations, diff]
}

// ── Status labels ─────────────────────────────────────────────────────────

fn label_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let st = &s.settings;
    let items: Vec<El> = st
        .labels
        .iter()
        .map(|label| {
            let pill = components::status_label_pill(
                &StatusLabelEntry {
                    name: label.name.clone(),
                    color: label.color,
                },
                false,
            );
            let title = row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(pill)
                .children(
                    (label.created_by
                        == patterm_protocol::status_labels::StatusLabelCreator::Agent)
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

// ── Bots ──────────────────────────────────────────────────────────────────

fn bot_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let st = &s.settings;
    let items: Vec<El> = st
        .bots
        .iter()
        .map(|bot| {
            let assistant = bot.id == ASSISTANT_BOT_ID;
            let title = row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(components::avatar_tile(&bot.name, 22.0))
                .child(item_title(bot.name.clone()))
                .children(assistant.then(|| subtle_badge("Built in", k)))
                .children((!bot.enabled).then(|| {
                    text("Off")
                        .font(ty::caption())
                        .color(c.text_muted_80)
                        .single_line()
                }));
            let mut meta = harness_label(bot.harness).to_owned();
            if let Some(m) = &bot.model {
                meta.push_str(" · ");
                meta.push_str(m);
            }
            meta.push_str(" · ");
            meta.push_str(&purview_label(&bot.purview));
            let edit_id = bot.id.clone();
            let toggle_id = bot.id.clone();
            settings_item(
                format!("settings-bot-{}", bot.id),
                title,
                Some(meta),
                vec![forms::xs_ghost_button(
                    "Edit",
                    move |st: &mut AppState| st.settings_edit_bot(&edit_id),
                    k,
                )],
                Some(forms::switch_only(
                    bot.enabled,
                    format!("Run {}", bot.name),
                    move |st: &mut AppState| st.settings_toggle_bot(&toggle_id),
                    k,
                )),
                fit,
            )
        })
        .collect();
    let mut out = vec![settings_section(
        "bots",
        "Bots",
        Some(
            "Turned off, a bot stops and hides until you turn it back on. The assistant reaches every project.",
        ),
        None,
        settings_list("bots", items, "No bots yet."),
        fit,
    )];
    if !st.remote_bots.is_empty() {
        let remote: Vec<El> = st
            .remote_bots
            .iter()
            .map(|bot| {
                let title = row()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(components::avatar_tile(&bot.name, 22.0))
                    .child(item_title(bot.name.clone()))
                    .children(bot.host.as_deref().map(components::host_badge));
                settings_item(
                    format!("settings-remote-bot-{}", bot.id),
                    title,
                    Some(format!(
                        "{} · set up on its host",
                        harness_label(bot.harness)
                    )),
                    Vec::new(),
                    None,
                    fit,
                )
            })
            .collect();
        out.push(settings_section(
            "remote-bots",
            "Paired hosts",
            Some("Bots on paired hosts, listed here but set up there."),
            None,
            settings_list("remote-bots", remote, ""),
            fit,
        ));
    }
    out
}

// ── Harnesses & presets ───────────────────────────────────────────────────

fn harness_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let st = &s.settings;
    let installed: Vec<El> = st
        .harnesses
        .iter()
        .map(|h| {
            let (status, tone) = match h.status {
                HarnessStatus::Available => ("Available", c.success),
                HarnessStatus::Missing => ("Not found", c.text_muted),
                HarnessStatus::Broken => ("Won't run", c.danger),
            };
            let title = row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(icon(icons::harness_icon(h.harness.as_str()), 14.0).color(c.text_soft))
                .child(item_title(harness_label(h.harness).to_owned()))
                .children(h.version.clone().map(|v| {
                    text(v)
                        .font(ty::mono_xs())
                        .color(c.text_muted)
                        .single_line()
                }));
            let status_el = row()
                .gap(6.0)
                .center_y()
                .child(el().w(6.0).h(6.0).radius(3.0).fill(tone))
                .child(
                    text(status)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                );
            settings_item(
                format!("settings-harness-{}", h.harness.as_str()),
                title,
                Some(if h.executable_path.is_empty() {
                    "Not on PATH".into()
                } else {
                    h.executable_path.clone()
                }),
                Vec::new(),
                Some(status_el),
                fit,
            )
        })
        .collect();

    let mut out = vec![settings_section(
        "installed",
        "Installed",
        Some("Found by scanning PATH when Patterm starts."),
        None,
        settings_list("harnesses", installed, "No harnesses found yet."),
        fit,
    )];

    for harness in HarnessId::ALL {
        let default_id = st.presets.default_preset_id_by_harness.get(harness);
        let items: Vec<El> = st
            .presets
            .presets
            .iter()
            .filter(|p| p.harness == harness)
            .map(|p| {
                let is_default = default_id == Some(p.id.as_str());
                let title = row()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(item_title(p.name.clone()))
                    .children(is_default.then(|| subtle_badge("Default", k)));
                let mut meta = p
                    .model
                    .clone()
                    .unwrap_or_else(|| "Harness default model".into());
                if let Some(r) = &p.reasoning {
                    meta.push_str(" · ");
                    meta.push_str(r);
                }
                if let Some(t) = &p.service_tier {
                    meta.push_str(" · ");
                    meta.push_str(t);
                }
                let (edit_id, def_id, del_id) = (p.id.clone(), p.id.clone(), p.id.clone());
                let mut actions = vec![forms::xs_ghost_button(
                    "Edit",
                    move |st: &mut AppState| st.settings_edit_preset(&edit_id),
                    k,
                )];
                if !is_default {
                    actions.push(forms::xs_ghost_button(
                        "Make default",
                        move |st: &mut AppState| st.settings_make_default_preset(&def_id),
                        k,
                    ));
                }
                actions.push(forms::xs_ghost_danger_button(
                    "Delete",
                    move |st: &mut AppState| st.settings_delete_preset(&del_id),
                ));
                settings_item(
                    format!("settings-preset-{}", p.id),
                    title,
                    Some(meta),
                    actions,
                    None,
                    fit,
                )
            })
            .collect();
        if items.is_empty() && st.presets.presets.is_empty() {
            continue;
        }
        let add = forms::xs_secondary_button(
            "Add preset",
            false,
            move |st: &mut AppState| st.settings_add_preset(harness),
            k,
        );
        out.push(settings_section(
            harness.as_str(),
            harness_label(harness),
            Some("Model presets the launch menu offers."),
            Some(add),
            settings_list(
                &format!("presets-{}", harness.as_str()),
                items,
                "No presets. Agents launch with the CLI's own settings.",
            ),
            fit,
        ));
    }
    out
}

// ── MCP servers ───────────────────────────────────────────────────────────

fn mcp_sections(s: &AppState, k: &Kit, fit: Fit) -> Vec<El> {
    let items: Vec<El> = s
        .settings
        .mcp_servers
        .iter()
        .map(|srv| {
            let (kind, target) = match &srv.transport {
                McpTransport::Stdio { command, args, .. } => (
                    "stdio",
                    std::iter::once(command.as_str())
                        .chain(args.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                McpTransport::Http { url, .. } => ("http", url.clone()),
            };
            let delivery = match srv.delivery {
                McpDelivery::Codemode => "code mode",
                McpDelivery::Direct => "direct",
            };
            let title = row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .child(item_title(srv.name.clone()))
                .child(subtle_badge(kind, k))
                .child(subtle_badge(delivery, k))
                .children(srv.sign_in.as_ref().map(|si| {
                    subtle_badge(
                        if si.signed_in {
                            "Signed in"
                        } else {
                            "Signed out"
                        },
                        k,
                    )
                }));
            let (toggle_id, rm_id, rm_name) = (srv.id.clone(), srv.id.clone(), srv.name.clone());
            settings_item(
                format!("settings-mcp-{}", srv.id),
                title,
                Some(target),
                vec![forms::xs_ghost_danger_button(
                    "Remove",
                    move |st: &mut AppState| {
                        st.settings_ask(SettingsConfirm::RemoveMcp {
                            id: rm_id.clone(),
                            name: rm_name.clone(),
                        })
                    },
                )],
                Some(forms::switch_only(
                    srv.enabled,
                    format!("Enable {}", srv.name),
                    move |st: &mut AppState| st.settings_toggle_mcp(&toggle_id),
                    k,
                )),
                fit,
            )
        })
        .collect();
    vec![settings_section(
        "servers",
        "Servers",
        Some("Turned off, a server stays saved but no agent can reach it."),
        None,
        settings_list(
            "mcp",
            items,
            "No MCP servers. Add one, or import them from your harnesses.",
        ),
        fit,
    )]
}

// ── Hosts & access ────────────────────────────────────────────────────────

fn host_sections(s: &AppState, fit: Fit) -> Vec<El> {
    let c = ds::c();
    let Some(h) = s.settings.hosts.as_ref() else {
        return vec![settings_section(
            "hosts",
            "Paired hosts",
            None,
            None,
            settings_list(
                "hosts",
                Vec::new(),
                "Host details load when Patterm is connected.",
            ),
            fit,
        )];
    };
    let peers: Vec<El> = h
        .peers
        .iter()
        .map(|p| {
            let (state, tone) = match p.link.state {
                PeerLinkState::Connected => ("Connected", c.success),
                PeerLinkState::Connecting => ("Connecting", c.warning),
                PeerLinkState::Offline => ("Offline", c.text_faint),
            };
            let title = row()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(el().w(7.0).h(7.0).radius(3.5).fill(tone).help(state))
                .child(item_title(p.name.clone()))
                .child(
                    text(state)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                );
            let mut meta = p
                .url
                .clone()
                .unwrap_or_else(|| "Paired from the other host".into());
            meta.push_str(&match p.projects.len() {
                0 => " · no linked projects".to_owned(),
                1 => " · 1 linked project".to_owned(),
                n => format!(" · {n} linked projects"),
            });
            let (id, name) = (p.host_id.clone(), p.name.clone());
            settings_item(
                format!("settings-peer-{}", p.host_id),
                title,
                Some(meta),
                vec![forms::xs_ghost_danger_button(
                    "Unpair",
                    move |st: &mut AppState| {
                        st.settings_ask(SettingsConfirm::Unpair {
                            host_id: id.clone(),
                            name: name.clone(),
                        })
                    },
                )],
                None,
                fit,
            )
        })
        .collect();

    let this_host = col()
        .w_full()
        .gap(20.0)
        .child(settings_row(
            "Name",
            Some("How paired hosts and host badges show this machine.".into()),
            text(h.identity.name.clone())
                .font(ty::mono())
                .color(c.primary)
                .single_line(),
            false,
            fit,
        ))
        .child(settings_row(
            "Pairing",
            Some(h.pairing_blocked.clone().unwrap_or_else(|| {
                if h.accepts_pairing {
                    "This host can show a pairing code for another host to enter.".into()
                } else {
                    "Pairing is unavailable on this host.".into()
                }
            })),
            status_text(if h.accepts_pairing && h.pairing_blocked.is_none() {
                "Ready"
            } else {
                "Unavailable"
            }),
            false,
            fit,
        ));

    let access = settings_row(
        "Server password",
        Some(if h.password_set {
            "Browsers sign in with the password before they reach Patterm.".into()
        } else {
            "No password is set. Only this machine's loopback address can reach the server.".into()
        }),
        status_text(if h.password_set { "Set" } else { "Not set" }),
        false,
        fit,
    );

    vec![
        settings_section("this-host", "This host", None, None, this_host, fit),
        settings_section(
            "peers",
            "Paired hosts",
            Some(
                "Agents on a paired host show in linked projects. Unpairing removes the link on both hosts.",
            ),
            None,
            settings_list("peers", peers, "No paired hosts."),
            fit,
        ),
        settings_section(
            "access",
            "Remote access",
            Some("Tailscale access is limited to the owner and never uses Funnel."),
            None,
            access,
            fit,
        ),
    ]
}

fn status_text(label: &str) -> El {
    text(label.to_owned())
        .font(ty::compact())
        .color(ds::c().text_soft)
        .single_line()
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
            forms::segmented(
                &levels,
                None,
                Some(idx),
                label,
                move |st: &mut AppState, i, _| {
                    let level = match i {
                        0 => DeliveryLevel::Off,
                        1 => DeliveryLevel::InApp,
                        _ => DeliveryLevel::All,
                    };
                    st.settings_set_source(key, level);
                },
                k,
            )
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
                None,
                Some(urgency_idx),
                "Minimum urgency",
                |st: &mut AppState, i, _| {
                    st.settings_set_urgency(match i {
                        0 => NotificationUrgency::Low,
                        1 => NotificationUrgency::Normal,
                        _ => NotificationUrgency::High,
                    })
                },
                k,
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
            move |st: &mut AppState| st.settings_toggle_notification(key),
            k,
        ),
        true,
        fit,
    )
}

// ── About ─────────────────────────────────────────────────────────────────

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
    let notices = settings_row(
        "Third-party licences",
        Some("Open-source components included in Patterm, and the licences they are used under. THIRD_PARTY_NOTICES.md ships with every build, generated by scripts/third-party-notices.mjs.".into()),
        status_text("Bundled"),
        false,
        fit,
    );
    vec![
        settings_section(
            "version",
            "Version",
            None,
            None,
            settings_row(
                "Patterm",
                Some("The release this interface was built from.".into()),
                text(patterm_version().to_owned())
                    .key("settings-version")
                    .font(ty::mono())
                    .color(c.primary)
                    .single_line(),
                false,
                fit,
            ),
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
    bot_dialog(s, k, mobile, layer);
    preset_dialog(s, k, mobile, layer);
    mcp_dialog(s, k, mobile, layer);
    confirm(s, k, mobile, layer);
}

fn dialog_width(mobile: bool) -> f32 {
    if mobile { 356.0 } else { 448.0 }
}

/// `grid sm:grid-cols-[90px_minmax(0,1fr)]` editor row.
fn form_row(label: &str, control: El, mobile: bool) -> El {
    let c = ds::c();
    let lbl = text(label.to_owned())
        .font(ty::caption())
        .color(c.text_muted)
        .single_line();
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

fn error_line(err: &Option<String>) -> Option<El> {
    err.clone()
        .map(|e| text(e).font(ty::caption()).color(ds::c().danger).wrap())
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
    let swatches = row()
        .key("label-swatches")
        .role("radiogroup")
        .label("Colour")
        .w_full()
        .flex_wrap()
        .children(
            faces::STATUS_COLORS
                .into_iter()
                .map(|col| swatch(col, ed.color == col)),
        );
    let preview_name = ed.name.text.trim();
    let preview = components::status_label_pill(
        &StatusLabelEntry {
            name: if preview_name.is_empty() {
                "Label".into()
            } else {
                preview_name.to_owned()
            },
            color: ed.color,
        },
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
                    &mut st
                        .settings
                        .label_editor
                        .as_mut()
                        .expect("label editor")
                        .name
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
                    &mut st
                        .settings
                        .label_editor
                        .as_mut()
                        .expect("label editor")
                        .description
                })
                .build(k)
                .w_full()
                .min_h(64.0),
            mobile,
        ))
        .child(form_row("Preview", row().pt(6.0).child(preview), mobile))
        .children(error_line(&ed.error));
    components::modal_dialog(
        "status-label-dialog",
        if ed.id.is_some() {
            "Edit status label"
        } else {
            "Add status label"
        },
        Some("Shown beside an agent's name while it is pinned.".into()),
        true,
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
    k: &Kit,
) -> El {
    let labels: Vec<&str> = HarnessId::ALL.iter().map(|h| harness_label(*h)).collect();
    let idx = HarnessId::ALL.iter().position(|h| *h == current);
    forms::segmented(
        &labels,
        None,
        idx,
        "Harness",
        move |st: &mut AppState, i, _| {
            if let Some(h) = HarnessId::ALL.get(i) {
                on_pick(st, *h);
            }
        },
        k,
    )
}

fn bot_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(ed) = s.settings.bot_editor.as_ref() else {
        return;
    };
    let scope_idx = match ed.scope {
        BotScope::None => 0,
        BotScope::Named => 1,
        BotScope::All => 2,
    };
    let mut body = col()
        .key("bot-editor")
        .w_full()
        .gap(14.0)
        .child(field(
            "Name",
            TextInput::new(&ed.name)
                .placeholder("Scout")
                .label("Bot name")
                .width(None)
                .height(32.0)
                .autofocus()
                .on_edit(|st: &mut AppState| {
                    &mut st.settings.bot_editor.as_mut().expect("bot editor").name
                })
                .on_submit(|st: &mut AppState, _| st.settings_apply_bot_editor())
                .build(k),
        ))
        .child(field(
            "Harness",
            harness_picker(
                ed.harness,
                |st, h| {
                    if let Some(ed) = st.settings.bot_editor.as_mut() {
                        ed.harness = h;
                    }
                },
                k,
            ),
        ))
        .child(field(
            "Model",
            TextInput::new(&ed.model)
                .placeholder("Leave empty to keep the CLI's model")
                .label("Model")
                .width(None)
                .height(32.0)
                .on_edit(|st: &mut AppState| {
                    &mut st.settings.bot_editor.as_mut().expect("bot editor").model
                })
                .on_submit(|st: &mut AppState, _| st.settings_apply_bot_editor())
                .build(k),
        ));
    if !ed.assistant {
        body = body.child(field(
            "Projects",
            forms::segmented(
                &["None", "Named", "All"],
                None,
                Some(scope_idx),
                "Project scope",
                |st: &mut AppState, i, _| {
                    if let Some(ed) = st.settings.bot_editor.as_mut() {
                        ed.scope = match i {
                            0 => BotScope::None,
                            1 => BotScope::Named,
                            _ => BotScope::All,
                        };
                    }
                },
                k,
            ),
        ));
    }
    body = body
        .child(forms::switch(
            ed.enabled,
            "Running",
            Some("Turned off, the bot stops and hides.".into()),
            |st: &mut AppState| {
                if let Some(ed) = st.settings.bot_editor.as_mut() {
                    ed.enabled = !ed.enabled;
                }
            },
            k,
        ))
        .children(error_line(&ed.error));
    let delete = ed.id.clone().filter(|id| id != ASSISTANT_BOT_ID).map(|id| {
        forms::xs_ghost_danger_button("Delete bot", move |st: &mut AppState| {
            st.settings_delete_bot(&id)
        })
    });
    let footer = row()
        .gap(8.0)
        .center_y()
        .children(delete)
        .child(dialog_footer(
            |st| st.settings_close_bot_editor(),
            if ed.id.is_some() { "Save" } else { "Add bot" },
            |st| st.settings_apply_bot_editor(),
            k,
        ));
    components::modal_dialog(
        "bot-dialog",
        if ed.id.is_some() {
            "Edit bot"
        } else {
            "Add bot"
        },
        Some("Its harness, model and the projects it may work in.".into()),
        true,
        dialog_width(mobile),
        body,
        Some(footer),
        |st: &mut AppState| st.settings_close_bot_editor(),
        k,
        layer,
    );
}

fn preset_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(ed) = s.settings.preset_editor.as_ref() else {
        return;
    };
    let mut body = col().key("preset-editor").w_full().gap(14.0);
    if ed.id.is_none() {
        body = body.child(field(
            "Harness",
            harness_picker(
                ed.harness,
                |st, h| {
                    if let Some(ed) = st.settings.preset_editor.as_mut() {
                        ed.harness = h;
                    }
                },
                k,
            ),
        ));
    }
    body = body
        .child(field(
            "Name",
            TextInput::new(&ed.name)
                .placeholder("Fast")
                .label("Preset name")
                .width(None)
                .height(32.0)
                .autofocus()
                .on_edit(|st: &mut AppState| {
                    &mut st
                        .settings
                        .preset_editor
                        .as_mut()
                        .expect("preset editor")
                        .name
                })
                .on_submit(|st: &mut AppState, _| st.settings_apply_preset_editor())
                .build(k),
        ))
        .child(field(
            "Model",
            TextInput::new(&ed.model)
                .placeholder("Leave empty for the CLI's own model")
                .label("Model")
                .width(None)
                .height(32.0)
                .on_edit(|st: &mut AppState| {
                    &mut st
                        .settings
                        .preset_editor
                        .as_mut()
                        .expect("preset editor")
                        .model
                })
                .build(k),
        ))
        .child(field(
            "Reasoning",
            TextInput::new(&ed.reasoning)
                .placeholder("low, medium or high")
                .label("Reasoning")
                .width(None)
                .height(32.0)
                .on_edit(|st: &mut AppState| {
                    &mut st
                        .settings
                        .preset_editor
                        .as_mut()
                        .expect("preset editor")
                        .reasoning
                })
                .build(k),
        ))
        .child(forms::checkbox(
            ed.make_default,
            format!("Default for {}", harness_label(ed.harness)),
            None,
            |st: &mut AppState| {
                if let Some(ed) = st.settings.preset_editor.as_mut() {
                    ed.make_default = !ed.make_default;
                }
            },
            k,
        ))
        .children(error_line(&ed.error));
    components::modal_dialog(
        "preset-dialog",
        if ed.id.is_some() {
            "Edit preset"
        } else {
            "Add preset"
        },
        Some("A model and reasoning level the launch menu offers.".into()),
        true,
        dialog_width(mobile),
        body,
        Some(dialog_footer(
            |st| st.settings_close_preset_editor(),
            if ed.id.is_some() {
                "Save"
            } else {
                "Add preset"
            },
            |st| st.settings_apply_preset_editor(),
            k,
        )),
        |st: &mut AppState| st.settings_close_preset_editor(),
        k,
        layer,
    );
}

fn mcp_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(ed) = s.settings.mcp_editor.as_ref() else {
        return;
    };
    let (target_label, target_placeholder) = match ed.kind {
        McpKind::Http => ("URL", "https://mcp.example.com/mcp"),
        McpKind::Stdio => (
            "Command",
            "npx -y @modelcontextprotocol/server-filesystem ~/Dev",
        ),
    };
    let body = col()
        .key("mcp-editor")
        .w_full()
        .gap(14.0)
        .child(field(
            "Name",
            TextInput::new(&ed.name)
                .placeholder("linear")
                .label("Server name")
                .width(None)
                .height(32.0)
                .autofocus()
                .on_edit(|st: &mut AppState| {
                    &mut st.settings.mcp_editor.as_mut().expect("mcp editor").name
                })
                .build(k),
        ))
        .child(field(
            "Transport",
            forms::segmented(
                &["HTTP", "stdio"],
                None,
                Some(if ed.kind == McpKind::Http { 0 } else { 1 }),
                "Transport",
                |st: &mut AppState, i, _| {
                    if let Some(ed) = st.settings.mcp_editor.as_mut() {
                        ed.kind = if i == 0 {
                            McpKind::Http
                        } else {
                            McpKind::Stdio
                        };
                    }
                },
                k,
            ),
        ))
        .child(field(
            target_label,
            TextInput::new(&ed.target)
                .placeholder(target_placeholder)
                .label(target_label)
                .width(None)
                .height(32.0)
                .on_edit(|st: &mut AppState| {
                    &mut st.settings.mcp_editor.as_mut().expect("mcp editor").target
                })
                .on_submit(|st: &mut AppState, _| st.settings_apply_mcp_editor())
                .build(k),
        ))
        .child(field(
            "Delivery",
            forms::segmented(
                &["Code mode", "Direct"],
                None,
                Some(if ed.delivery == McpDelivery::Codemode {
                    0
                } else {
                    1
                }),
                "Delivery",
                |st: &mut AppState, i, _| {
                    if let Some(ed) = st.settings.mcp_editor.as_mut() {
                        ed.delivery = if i == 0 {
                            McpDelivery::Codemode
                        } else {
                            McpDelivery::Direct
                        };
                    }
                },
                k,
            ),
        ))
        .children(error_line(&ed.error));
    components::modal_dialog(
        "mcp-dialog",
        "Add MCP server",
        Some("Headers, environment and sign-in can be set once it is saved.".into()),
        true,
        dialog_width(mobile),
        body,
        Some(dialog_footer(
            |st| st.settings_close_mcp_editor(),
            "Add server",
            |st| st.settings_apply_mcp_editor(),
            k,
        )),
        |st: &mut AppState| st.settings_close_mcp_editor(),
        k,
        layer,
    );
}

fn confirm(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(confirm) = s.settings.confirm.as_ref() else {
        return;
    };
    let (heading, body, label) = match confirm {
        SettingsConfirm::Unpair { name, .. } => (
            format!("Unpair {name}?"),
            "Its agents stop showing here, and project links between the hosts are removed on both.".to_owned(),
            "Unpair",
        ),
        SettingsConfirm::RemoveMcp { name, .. } => (
            format!("Remove {name}?"),
            "Agents launched from now on can't reach it. Its saved sign-in and tool permissions are deleted.".to_owned(),
            "Remove",
        ),
    };
    components::confirm_dialog(
        "settings-confirm",
        heading,
        body,
        None,
        label,
        true,
        true,
        mobile,
        |st: &mut AppState| st.settings_cancel_confirm(),
        |st: &mut AppState| st.settings_run_confirm(),
        k,
        layer,
    );
}

#[cfg(test)]
mod verification {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use crate::state::settings::SettingsSection;
    use crate::state::{AppState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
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
                    assert!(
                        (nav.target[2] - super::NAV_W).abs() < 0.5,
                        "nav is 208px wide"
                    );
                }
            }
        }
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
        assert!(
            find(&rt, "settings-back").is_some(),
            "page shows a back button"
        );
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
                assert!(s.settings.mcp_servers.is_empty() && s.settings.hosts.is_none());
                s.tab = Tab::Settings;
                s.mobile_screen = MobileScreen::Detail;
                s.settings.section = section;
                s.settings.mobile_list_open = false;
                let mut rt = Runtime::new(s, crate::views::view, (vw, vh), Env::new(true, 1.0));
                settle(&mut rt);
                within(&rt, &format!("settings-panel-{}", section.slug()), vw, vh);
                assert!(find(&rt, "settings-label-label_review").is_none());
                assert!(find(&rt, "settings-bot-assistant").is_none());
            }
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
        assert!(st.mcp_servers.is_empty(), "demo MCP servers leaked");
        assert!(st.hosts.is_none(), "demo hosts leaked");
        assert!(st.ui_font_custom.text.is_empty(), "demo custom font leaked");
    }
}
