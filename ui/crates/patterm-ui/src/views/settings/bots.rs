//! Bots settings pages (`BotSettings.vue` + `BotEditorSettings.vue` + `FaceMaker.vue`).

use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotAvatar, BotAvatarKind, BotVoiceAcknowledgements, BotVoiceName,
    BotVoiceProfile, DiscordBotStatus, DiscordState,
};
use patterm_protocol::harnesses::{
    FaceColor, FaceEyes, FaceFinish, FaceHat, FaceIdle, FaceMarking, FaceMouth, FaceShape,
    HarnessId, ProfileLook,
};
use rune::{Color, El, Icon, ScrollSpec, SurfaceFit, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Placement, SelectOption, TextArea, TextInput,
};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::AppState;
use crate::state::settings::bots::{
    self, BotEditor, BotPurviewDraft, CUSTOM_MODEL, DEFAULT_MODEL, EMOJI, FacePart, MEMORY_BUDGETS,
    RestartNeed,
};
use crate::state::settings::{SettingsSection, harness_label, purview_label};

use super::{
    Fit, choice_segmented, dialog_width, divider, error_line, field, settings_panel, settings_row,
    settings_section,
};

static SPARKLE: Icon = Icon {
    name: "sparkle",
    view: 24.0,
    body: r#"<path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9z" fill="currentColor"/>"#,
};

static DICES: Icon = Icon {
    name: "dices",
    view: 24.0,
    body: r#"<rect width="12" height="12" x="2" y="10" rx="2" ry="2" fill="none" stroke="currentColor" stroke-width="2"/><path d="m17.92 14 3.5-3.5a2.24 2.24 0 0 0 0-3l-5-4.92a2.24 2.24 0 0 0-3 0L10 6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><path d="M6 18h.01M10 14h.01M15 6h.01M18 9h.01" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

static LINK_ICON: Icon = Icon {
    name: "external-link",
    view: 24.0,
    body: r#"<path d="M15 3h6v6M10 14 21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Whether a bot has a running process and a live session, as Vue's list status says.
pub fn status_label(s: &AppState, bot: &Bot) -> &'static str {
    if !bot.enabled {
        return "Off";
    }
    if bot.id == ASSISTANT_BOT_ID {
        return "Built in";
    }
    let item = s.bots.bots.iter().find(|item| {
        item.id == bot.id
            || bot
                .host
                .as_deref()
                .is_some_and(|host| item.id == format!("{host}:{}", bot.id))
            || s.settings
                .host
                .selected()
                .is_some_and(|host| item.id == format!("{host}:{}", bot.id))
    });
    match item {
        None => "Starting",
        Some(item) if item.process_id.is_some() && item.activity != "dead" => "Running",
        Some(item) if item.session_id.is_some() => "Stopped",
        Some(_) => "Starting",
    }
}

pub(super) fn panel(s: &AppState, k: &Kit, fit: Fit, layer: &mut Vec<El>) -> El {
    if s.settings.bot_editor.is_some() && !s.settings.searching() {
        editor_panel(s, k, fit, layer)
    } else {
        list_panel(s, k, fit)
    }
}

/// Mount the Add bot dialog, bot confirmations and the bot editor's file/select overlays.
pub(super) fn mount_modals(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    add_bot_dialog(s, k, mobile, layer);
    bot_confirm_dialog(s, k, mobile, layer);
}

fn list_panel(s: &AppState, k: &Kit, fit: Fit) -> El {
    let c = ds::c();
    let mut items: Vec<El> = Vec::new();
    for bot in &s.settings.bots {
        let toggle_id = bot.id.clone();
        let edit_id = bot.id.clone();
        let title = row()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(avatar_el(s, &bot.avatar, 22.0).key(format!("settings-bot-avatar-{}", bot.id)))
            .child(super::item_title(bot.name.clone()))
            .children((!bot.enabled).then(|| {
                text("Off")
                    .font(ty::caption())
                    .color(c.text_muted_80)
                    .single_line()
            }))
            .children(bot.pinned.then(|| {
                icon(&icons::PIN, 12.0)
                    .key(format!("settings-bot-pin-{}", bot.id))
                    .color(c.text_muted)
                    .help("Pinned to rail")
            }));
        let meta = format!(
            "{} · {} · {} · {}",
            harness_label(bot.harness),
            bots::bot_model_summary(s, bot),
            purview_label(&bot.purview),
            status_label(s, bot),
        );
        let toggle = forms::switch_only(
            bot.enabled,
            format!("Run {}", bot.name),
            move |st: &mut AppState| st.settings_toggle_bot(&toggle_id),
            k,
        )
        .key(format!("settings-bot-toggle-{}", bot.id))
        .help("Off stops it and hides it until turned back on");
        let settings_btn = forms::xs_ghost_button(
            "Settings",
            move |st: &mut AppState| st.settings_edit_bot(&edit_id),
            k,
        )
        .key(format!("settings-bot-settings-{}", bot.id));
        items.push(super::settings_item(
            format!("settings-bot-{}", bot.id),
            title,
            Some(meta),
            vec![toggle, settings_btn],
            None,
            fit,
        ));
    }
    let list = settings_section(
        "bots",
        "Bots",
        Some(
            "Turned off, a bot stops and hides until you turn it back on. The assistant reaches every project.",
        ),
        None,
        super::settings_list("bots", items, "No bots yet."),
        fit,
    );
    let voice = settings_section(
        "bots-voice",
        "Voice",
        None,
        None,
        settings_row(
            "Your name",
            Some("What voices call you with the Patterm voice profile. Leave blank to leave it out. Codex default uses your system account name.".into()),
            TextInput::new(&s.settings.bots_ui.user_name)
                .placeholder("Not set")
                .label("Your name")
                .max_len(60)
                .width(Some(if fit.roomy { 224.0 } else { 260.0 }))
                .height(32.0)
                .on_edit(|st: &mut AppState| &mut st.settings.bots_ui.user_name)
                .on_submit(|st: &mut AppState, _| st.settings_bot_save_user_name())
                .on_blur(|st: &mut AppState, _| st.settings_bot_save_user_name())
                .build(k)
                .key("bots-user-name"),
            false,
            fit,
        ),
        fit,
    );
    let add = forms::compact_outline_button(
        "Add bot",
        false,
        |st: &mut AppState| st.settings_add_bot(),
        k,
    )
    .key("settings-add-bot");
    settings_panel(
        SettingsSection::Bots,
        "Bots",
        "Bots are persistent companions you text with. Each one runs an agent CLI with its own model settings, which you can copy from a profile. It keeps one conversation that carries on after a restart, and works in the projects you give it. The helpers it starts stay out of view. The assistant is the built-in bot: it oversees every project and lists first.",
        Some(add),
        s.settings.error.clone(),
        vec![list, voice],
        fit,
    )
}

fn editor_panel(s: &AppState, k: &Kit, fit: Fit, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let Some(ed) = s.settings.bot_editor.as_ref() else {
        return list_panel(s, k, fit);
    };
    let Some(bot) = s.settings.bots.iter().find(|b| b.id == ed.bot_id) else {
        return list_panel(s, k, fit);
    };
    let is_assistant = bot.id == ASSISTANT_BOT_ID;
    let summary = format!(
        "{} · {} · {}",
        harness_label(bot.harness),
        purview_label(&bot.purview),
        status_label(s, bot),
    );
    let heading = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(bot.name.clone())
                .font(ty::sidebar_title())
                .color(c.primary)
                .single_line(),
        )
        .child(text(summary).font(ty::caption()).color(c.text_muted).wrap());
    let toggle_id = bot.id.clone();
    let delete_id = bot.id.clone();
    let actions = row()
        .gap(8.0)
        .center_y()
        .child(
            forms::switch_only(
                bot.enabled,
                format!(
                    "Turn {} {}",
                    bot.name,
                    if bot.enabled { "off" } else { "on" }
                ),
                move |st: &mut AppState| st.settings_toggle_bot(&toggle_id),
                k,
            )
            .key("settings-bot-enabled")
            .help("Off stops it and hides it until turned back on"),
        )
        .children((!is_assistant).then(|| {
            forms::xs_ghost_danger_button("Delete", move |st: &mut AppState| {
                st.settings_bot_request_delete(&delete_id)
            })
            .key("settings-bot-delete")
        }));
    let head = if fit.roomy {
        row()
            .w_full()
            .gap(16.0)
            .items_start()
            .child(heading)
            .child(actions)
    } else {
        col().w_full().gap(12.0).child(heading).child(actions)
    };
    let back = row()
        .key("settings-bot-back")
        .role("button")
        .label("Bots")
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.97)
        .on_press(|st: &mut AppState| st.settings_back_from_bot_page())
        .child(icon(&icons::CHEVRON_LEFT, 14.0).color(c.text_muted))
        .child(
            text("Bots")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );

    let mut sections: Vec<El> = Vec::new();
    sections.push(profile_section(s, k, fit, ed, bot));
    sections.push(avatar_section(s, k, fit, ed, bot));
    sections.push(model_section(s, k, fit, ed, bot, layer));
    sections.push(projects_section(s, k, fit, ed, bot));
    sections.push(behaviour_section(s, k, fit, ed, bot, layer));
    sections.push(voice_section(s, k, fit, ed, bot, layer));
    if s.settings.host.selected().is_none() {
        sections.push(discord_section(s, k, fit, ed, bot));
    }

    let mut stack = col()
        .key("settings-panel-bot-page")
        .w_full()
        .min_w(0.0)
        .child(
            col()
                .key("settings-bot-header-block")
                .w_full()
                .pb(20.0)
                .gap(8.0)
                .child(back)
                .child(head.key("settings-bot-heading"))
                .children(s.settings.error.clone().map(|e| {
                    text(e)
                        .key("settings-bot-error")
                        .font(ty::caption())
                        .color(c.danger)
                        .wrap()
                }))
                .children(
                    s.settings
                        .bots_ui
                        .restart(&bot.id)
                        .map(|offer| restart_banner(s, k, fit, bot, offer)),
                ),
        )
        .child(divider().key("settings-bot-top-divider"));
    let count = sections.len();
    for (i, section) in sections.into_iter().enumerate() {
        stack = stack.child(section);
        if i + 1 < count {
            stack = stack.child(divider().key(format!("settings-bot-divider-{i}")));
        }
    }
    stack
}

fn restart_banner(s: &AppState, k: &Kit, fit: Fit, bot: &Bot, offer: &bots::RestartOffer) -> El {
    let c = ds::c();
    let text_line = if offer.need == RestartNeed::Harness {
        format!(
            "{} moves to {} when it restarts, on a new conversation or the last one it had there.",
            bot.name,
            harness_label(bot.harness)
        )
    } else {
        format!("Its new settings apply when {} restarts.", bot.name)
    };
    let bot_id_later = bot.id.clone();
    let bot_id_new = bot.id.clone();
    let bot_id_now = bot.id.clone();
    let later = Button::new("Later")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(offer.busy)
        .on_press(move |st: &mut AppState| st.settings_bot_dismiss_restart(&bot_id_later))
        .build(k)
        .key("settings-bot-restart-later");
    let new_conv = forms::compact_outline_button(
        "New conversation",
        offer.busy,
        move |st: &mut AppState| st.settings_bot_restart_now(&bot_id_new, true),
        k,
    )
    .key("settings-bot-restart-new");
    let now = forms::xs_primary_button(
        if offer.need == RestartNeed::Harness {
            "Restart"
        } else {
            "Resume conversation"
        },
        offer.busy,
        move |st: &mut AppState| st.settings_bot_restart_now(&bot_id_now, false),
        k,
    )
    .key("settings-bot-restart-now");
    let buttons = row()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(later)
        .children((offer.need != RestartNeed::Harness).then_some(new_conv))
        .child(now);
    let msg = col()
        .gap(2.0)
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(text_line)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        )
        .children(offer.error.clone().map(|error| {
            text(error)
                .key("settings-bot-restart-error")
                .font(ty::caption())
                .color(c.danger)
                .wrap()
        }));
    let body = if fit.roomy {
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(msg)
            .child(buttons)
    } else {
        col().w_full().gap(10.0).child(msg).child(buttons)
    };
    let _ = s;
    col()
        .key("settings-bot-restart")
        .w_full()
        .py(16.0)
        .child(body)
}

fn row_with_error(
    fit: Fit,
    label: &str,
    description: Option<String>,
    control: El,
    error: Option<&String>,
    toggle: bool,
    inset: bool,
) -> El {
    let mut row_el = settings_row(label, description, control, toggle, fit);
    if inset {
        row_el = row_el.pl(24.0);
    }
    if let Some(error) = error {
        col().w_full().gap(4.0).child(row_el).child(
            text(error.clone())
                .role("alert")
                .font(ty::caption())
                .color(ds::c().danger)
                .wrap(),
        )
    } else {
        col().w_full().child(row_el)
    }
}

fn profile_section(s: &AppState, k: &Kit, fit: Fit, ed: &BotEditor, bot: &Bot) -> El {
    let name_input = TextInput::new(&ed.name)
        .placeholder("Fable")
        .label("Bot name")
        .autofocus()
        .max_len(40)
        .width(None)
        .height(32.0)
        .on_edit(|st: &mut AppState| &mut st.settings.bot_editor.as_mut().expect("bot editor").name)
        .on_submit(|st: &mut AppState, _| st.settings_bot_save_name())
        .on_blur(|st: &mut AppState, _| st.settings_bot_save_name())
        .build(k)
        .key("bot-name");
    let about_input = TextArea::new(&ed.about)
        .placeholder("Looks after the website and keeps me posted on deploys.")
        .label("About")
        .rows(3)
        .max_len(2000)
        .return_inserts_newline(true)
        .width(None)
        .on_edit(|st: &mut AppState| {
            &mut st.settings.bot_editor.as_mut().expect("bot editor").about
        })
        .on_submit(|st: &mut AppState, _| st.settings_bot_save_about())
        .on_blur(|st: &mut AppState, _| st.settings_bot_save_about())
        .build(k)
        .key("bot-about");
    let pin_id = bot.id.clone();
    let pinned = forms::switch_only(
        bot.pinned,
        format!("Pin {} to rail", bot.name),
        move |st: &mut AppState| st.settings_bot_toggle_pinned(&pin_id),
        k,
    )
    .key("bot-pinned");
    let _ = s;
    settings_section(
        "profile",
        "Profile",
        None,
        None,
        col()
            .w_full()
            .gap(20.0)
            .child(row_with_error(
                fit,
                "Name",
                None,
                name_input,
                ed.name_error.as_ref(),
                false,
                false,
            ))
            .child(row_with_error(
                fit,
                "About",
                Some(
                    "What it looks after, or how you'd like it to talk. Added to its instructions."
                        .into(),
                ),
                about_input,
                None,
                false,
                false,
            ))
            .child(settings_row(
                "Pin to rail",
                Some("Keep a direct shortcut to this bot on the left rail.".into()),
                pinned,
                true,
                fit,
            )),
        fit,
    )
}

// ── Avatar + FaceMaker ───────────────────────────────────────────────────

/// `BotAvatar.vue`: face SVG, emoji, square picture (drawn circularly), or Patterm mark.
pub(crate) fn avatar_el(s: &AppState, avatar: &BotAvatar, size: f32) -> El {
    let c = ds::c();
    match avatar.kind {
        BotAvatarKind::Mark => col()
            .w(size)
            .h(size)
            .radius(r::FULL)
            .center()
            .fill(c.muted)
            .child(icon(&SPARKLE, size * 0.55).color(c.primary.alpha(0.80)))
            .a11y_hidden(),
        BotAvatarKind::Emoji => {
            let px = (size * 0.84).round();
            col().w(size).h(size).center().child(
                text(avatar.emoji.clone().unwrap_or_default())
                    .font(rune::TextStyle::new(px, 400.0).lh(px))
                    .single_line()
                    .a11y_hidden(),
            )
        }
        BotAvatarKind::Picture => {
            if let Some(img) = avatar
                .picture
                .as_deref()
                .and_then(|url| s.decode_data_url(url, size.max(32.0)))
            {
                el().w(size)
                    .h(size)
                    .radius(r::FULL)
                    .clip_rounded(size / 2.0)
                    .pixels_fit(img.pixels(), SurfaceFit::Fill)
                    .a11y_hidden()
            } else {
                face_el(s, &avatar.look, size)
            }
        }
        BotAvatarKind::Face => face_el(s, &avatar.look, size),
    }
}

fn face_el(s: &AppState, look: &ProfileLook, size: f32) -> El {
    let img = s.svg_image(&ds::face_svg(look, size), size.max(32.0));
    el().w(size)
        .h(size)
        .pixels_fit(img.pixels(), SurfaceFit::Fit)
        .a11y_hidden()
}

fn face_hue(color: FaceColor) -> f32 {
    match color {
        FaceColor::Red => 25.0,
        FaceColor::Orange => 50.0,
        FaceColor::Amber => 78.0,
        FaceColor::Yellow => 102.0,
        FaceColor::Lime => 128.0,
        FaceColor::Green => 150.0,
        FaceColor::Teal => 180.0,
        FaceColor::Cyan => 205.0,
        FaceColor::Sky => 232.0,
        FaceColor::Blue => 258.0,
        FaceColor::Indigo => 280.0,
        FaceColor::Violet => 300.0,
        FaceColor::Purple => 318.0,
        FaceColor::Pink => 345.0,
        FaceColor::White | FaceColor::Graphite => 0.0,
    }
}

fn face_dot(color: FaceColor) -> El {
    let fill = match color {
        FaceColor::White => rune::oklcha(0.95, 0.0, 0.0, 1.0),
        FaceColor::Graphite => rune::oklcha(0.45, 0.0, 0.0, 1.0),
        _ => rune::oklcha(0.72, 0.16, face_hue(color), 1.0),
    };
    el().w(18.0).h(18.0).radius(9.0).fill(fill)
}

fn face_halo(color: FaceColor) -> Color {
    match color {
        FaceColor::White => rune::oklcha(0.8, 0.0, 0.0, 0.14),
        FaceColor::Graphite => rune::oklcha(0.5, 0.0, 0.0, 0.16),
        _ => rune::oklcha(0.6, 0.16, face_hue(color), 0.20),
    }
}

fn avatar_section(s: &AppState, k: &Kit, fit: Fit, ed: &BotEditor, bot: &Bot) -> El {
    let c = ds::c();
    let preview = col()
        .key("settings-bot-avatar-preview")
        .w(80.0)
        .h(80.0)
        .shrink_by(0.0)
        .center()
        .radius(r::FULL)
        .fill(face_halo(bot.avatar.look.color))
        .child(avatar_el(s, &bot.avatar, 64.0));
    let kinds = ["Face", "Emoji", "Picture", "Mark"];
    let kind_idx = match ed.avatar_kind {
        BotAvatarKind::Face => 0,
        BotAvatarKind::Emoji => 1,
        BotAvatarKind::Picture => 2,
        BotAvatarKind::Mark => 3,
    };
    let kind_control = choice_segmented(
        "bot-avatar-kind",
        &kinds,
        kind_idx,
        "Avatar",
        |st: &mut AppState, i| {
            let kind = match i {
                0 => BotAvatarKind::Face,
                1 => BotAvatarKind::Emoji,
                2 => BotAvatarKind::Picture,
                _ => BotAvatarKind::Mark,
            };
            st.settings_bot_choose_avatar_kind(kind);
        },
    );
    let mut controls = col().min_w(0.0).items_start().gap(8.0).child(kind_control);
    if ed.avatar_kind == BotAvatarKind::Face {
        let shuffle = Button::new("Shuffle")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .icon(&DICES)
            .on_press(|st: &mut AppState| st.settings_bot_shuffle_face())
            .build(k)
            .key("bot-avatar-shuffle");
        controls = controls.child(shuffle);
    } else if ed.avatar_kind == BotAvatarKind::Picture {
        let label = if bot.avatar.picture.is_some() {
            "Change picture"
        } else {
            "Choose picture"
        };
        let button = Button::new(label)
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .disabled(ed.picture_busy)
            .on_press(|st: &mut AppState, tx: &mut Tx| st.settings_bot_pick_picture(tx))
            .build(k)
            .key("bot-avatar-picture");
        controls = controls.child(button);
    }
    let top = row()
        .key("bot-avatar-top")
        .w_full()
        .gap(16.0)
        .items_start()
        .child(preview)
        .child(controls);
    let mut body = col().w_full().gap(12.0).child(top);
    if let Some(error) = &ed.avatar_error {
        body = body.child(
            text(error.clone())
                .key("bot-avatar-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    match ed.avatar_kind {
        BotAvatarKind::Face => {
            let part_labels = ["Body", "Face", "Hat", "Motion"];
            let part_control = choice_segmented(
                "bot-face-part",
                &part_labels,
                ed.avatar_part.index(),
                "Face part",
                |st: &mut AppState, i| {
                    st.settings_bot_set_avatar_part(match i {
                        0 => FacePart::Body,
                        1 => FacePart::Face,
                        2 => FacePart::Hat,
                        _ => FacePart::Motion,
                    });
                },
            );
            body = body
                .child(row().key("bot-face-part-row").w_full().child(part_control))
                .children(face_maker_rows(s, ed));
        }
        BotAvatarKind::Emoji => {
            let palette: Vec<El> = EMOJI
                .iter()
                .enumerate()
                .map(|(i, emoji)| {
                    let selected = bot.avatar.emoji.as_deref() == Some(*emoji);
                    let emoji = emoji.to_string();
                    col()
                        .key(format!("bot-emoji-palette-{i}"))
                        .role("button")
                        .label(format!("Use {emoji}"))
                        .help(emoji.clone())
                        .focusable(true)
                        .w(32.0)
                        .h(32.0)
                        .center()
                        .radius(r::MD)
                        .fill(if selected {
                            Color::WHITE.alpha(0.10)
                        } else {
                            Color::TRANSPARENT
                        })
                        .border(
                            1.0,
                            if selected {
                                Color::WHITE.alpha(0.16)
                            } else {
                                Color::TRANSPARENT
                            },
                        )
                        .hover_fill(c.row_hover)
                        .press_scale(0.95)
                        .on_press(move |st: &mut AppState| {
                            st.settings_bot_pick_avatar_emoji(&emoji)
                        })
                        .child(
                            text(EMOJI[i].to_owned())
                                .font(rune::TextStyle::new(18.0, 400.0).lh(22.0))
                                .single_line(),
                        )
                })
                .collect();
            let custom = TextInput::new(&ed.custom_emoji)
                .placeholder("🙂")
                .label("Any emoji")
                .width(Some(64.0))
                .height(32.0)
                .on_edit(|st: &mut AppState| {
                    &mut st
                        .settings
                        .bot_editor
                        .as_mut()
                        .expect("bot editor")
                        .custom_emoji
                })
                .on_change(|st: &mut AppState, _| st.settings_bot_custom_emoji_changed())
                .on_submit(|st: &mut AppState, _| st.settings_bot_custom_emoji_changed())
                .on_blur(|st: &mut AppState, _| st.settings_bot_custom_emoji_changed())
                .build(k)
                .key("bot-emoji-custom");
            body = body.child(
                row()
                    .key("bot-emoji-row")
                    .w_full()
                    .gap(4.0)
                    .flex_wrap()
                    .center_y()
                    .children(palette)
                    .child(custom),
            );
        }
        BotAvatarKind::Picture | BotAvatarKind::Mark => {}
    }
    let _ = fit;
    settings_section("avatar", "Avatar", None, None, body, fit)
}

fn face_preview_option(
    s: &AppState,
    row_key: &str,
    row_label: &str,
    option_key: &str,
    option_label: &str,
    selected: bool,
    preview: Option<&ProfileLook>,
    swatch: Option<FaceColor>,
    on_pick: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let inner = match (swatch, preview) {
        (Some(color), _) => face_dot(color),
        (_, Some(look)) => face_el(s, look, 24.0),
        _ => el(),
    };
    let size = if swatch.is_some() { 32.0 } else { 40.0 };
    col()
        .key(format!("bot-face-{row_key}-{option_key}"))
        .role("radio")
        .label(format!("{row_label} {option_label}"))
        .help(option_label.to_owned())
        .checked(selected)
        .focusable(true)
        .w(size)
        .h(size)
        .center()
        .radius(r::MD)
        .fill(if selected {
            Color::WHITE.alpha(0.10)
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                Color::WHITE.alpha(0.16)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_fill(c.row_hover)
        .press_scale(0.95)
        .on_press(move |st: &mut AppState, tx: &mut Tx| {
            tx.instant();
            on_pick(st);
        })
        .child(inner)
}

fn face_row(label: &str, row_key: &str, options: Vec<El>) -> El {
    row()
        .key(format!("bot-face-row-{row_key}"))
        .w_full()
        .gap(12.0)
        .items_start()
        .py(8.0)
        .child(
            text(label.to_owned())
                .w(64.0)
                .shrink_by(0.0)
                .pt(8.0)
                .font(ty::caption())
                .color(ds::c().text_muted)
                .single_line(),
        )
        .child(
            row()
                .min_w(0.0)
                .grow(1.0)
                .gap(2.0)
                .flex_wrap()
                .children(options),
        )
}

fn face_maker_rows(s: &AppState, ed: &BotEditor) -> Vec<El> {
    let Some(bot) = s.settings.bots.iter().find(|b| b.id == ed.bot_id) else {
        return Vec::new();
    };
    let look = &bot.avatar.look;
    let mut out = Vec::new();
    match ed.avatar_part {
        FacePart::Body => {
            let colors = [
                FaceColor::Red,
                FaceColor::Orange,
                FaceColor::Amber,
                FaceColor::Yellow,
                FaceColor::Lime,
                FaceColor::Green,
                FaceColor::Teal,
                FaceColor::Cyan,
                FaceColor::Sky,
                FaceColor::Blue,
                FaceColor::Indigo,
                FaceColor::Violet,
                FaceColor::Purple,
                FaceColor::Pink,
                FaceColor::White,
                FaceColor::Graphite,
            ];
            let opts = colors
                .into_iter()
                .map(|color| {
                    let label = face_color_label(color);
                    face_preview_option(
                        s,
                        "color",
                        "Colour",
                        label,
                        label,
                        look.color == color,
                        None,
                        Some(color),
                        move |st| st.settings_bot_update_look(move |l| l.color = color),
                    )
                })
                .collect();
            out.push(face_row("Colour", "color", opts));
            let shapes = [
                FaceShape::Circle,
                FaceShape::Squircle,
                FaceShape::Egg,
                FaceShape::Pill,
                FaceShape::Tall,
                FaceShape::Ghost,
                FaceShape::Blob,
                FaceShape::Hex,
                FaceShape::Drop,
            ];
            let opts = shapes
                .into_iter()
                .map(|shape| {
                    let mut preview = look.clone();
                    preview.shape = shape;
                    let label = shape_label(shape);
                    face_preview_option(
                        s,
                        "shape",
                        "Shape",
                        label,
                        label,
                        look.shape == shape,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.shape = shape),
                    )
                })
                .collect();
            out.push(face_row("Shape", "shape", opts));
            let finishes = [
                FaceFinish::Soft,
                FaceFinish::Flat,
                FaceFinish::Glossy,
                FaceFinish::Glow,
            ];
            let opts = finishes
                .into_iter()
                .map(|finish| {
                    let mut preview = look.clone();
                    preview.finish = finish;
                    let label = finish_label(finish);
                    face_preview_option(
                        s,
                        "finish",
                        "Finish",
                        label,
                        label,
                        look.finish == finish,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.finish = finish),
                    )
                })
                .collect();
            out.push(face_row("Finish", "finish", opts));
            let markings = [
                FaceMarking::None,
                FaceMarking::Freckles,
                FaceMarking::Spot,
                FaceMarking::Stripe,
                FaceMarking::Split,
                FaceMarking::Belly,
            ];
            let opts = markings
                .into_iter()
                .map(|marking| {
                    let mut preview = look.clone();
                    preview.marking = marking;
                    let label = marking_label(marking);
                    face_preview_option(
                        s,
                        "marking",
                        "Marking",
                        label,
                        label,
                        look.marking == marking,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.marking = marking),
                    )
                })
                .collect();
            out.push(face_row("Marking", "marking", opts));
        }
        FacePart::Face => {
            let eyes = [
                FaceEyes::Dots,
                FaceEyes::Wide,
                FaceEyes::Sparkle,
                FaceEyes::Happy,
                FaceEyes::Line,
                FaceEyes::Sleepy,
                FaceEyes::Wink,
                FaceEyes::Angry,
                FaceEyes::Glasses,
                FaceEyes::Shades,
                FaceEyes::Visor,
                FaceEyes::Cyclops,
            ];
            let opts = eyes
                .into_iter()
                .map(|eye| {
                    let mut preview = look.clone();
                    preview.eyes = eye;
                    let label = eyes_label(eye);
                    face_preview_option(
                        s,
                        "eyes",
                        "Eyes",
                        label,
                        label,
                        look.eyes == eye,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.eyes = eye),
                    )
                })
                .collect();
            out.push(face_row("Eyes", "eyes", opts));
            let mouths = [
                FaceMouth::None,
                FaceMouth::Smile,
                FaceMouth::Grin,
                FaceMouth::Open,
                FaceMouth::Flat,
                FaceMouth::Cat,
                FaceMouth::Tongue,
                FaceMouth::Fangs,
            ];
            let opts = mouths
                .into_iter()
                .map(|mouth| {
                    let mut preview = look.clone();
                    preview.mouth = mouth;
                    let label = mouth_label(mouth);
                    face_preview_option(
                        s,
                        "mouth",
                        "Mouth",
                        label,
                        label,
                        look.mouth == mouth,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.mouth = mouth),
                    )
                })
                .collect();
            out.push(face_row("Mouth", "mouth", opts));
            let opts = [false, true]
                .into_iter()
                .map(|cheeks| {
                    let mut preview = look.clone();
                    preview.cheeks = cheeks;
                    let label = if cheeks { "on" } else { "off" };
                    face_preview_option(
                        s,
                        "cheeks",
                        "Cheeks",
                        label,
                        label,
                        look.cheeks == cheeks,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.cheeks = cheeks),
                    )
                })
                .collect();
            out.push(face_row("Cheeks", "cheeks", opts));
        }
        FacePart::Hat => {
            let hats = [
                FaceHat::None,
                FaceHat::Antenna,
                FaceHat::Ears,
                FaceHat::Bunny,
                FaceHat::Horns,
                FaceHat::Sprout,
                FaceHat::Tuft,
                FaceHat::Cap,
                FaceHat::Beanie,
                FaceHat::Crown,
                FaceHat::Halo,
                FaceHat::Party,
                FaceHat::Phones,
            ];
            let opts = hats
                .into_iter()
                .map(|hat| {
                    let mut preview = look.clone();
                    preview.hat = hat;
                    let label = hat_label(hat);
                    face_preview_option(
                        s,
                        "hat",
                        "Hat",
                        label,
                        label,
                        look.hat == hat,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.hat = hat),
                    )
                })
                .collect();
            out.push(face_row("Hat", "hat", opts));
            let accents = [
                FaceColor::Red,
                FaceColor::Orange,
                FaceColor::Amber,
                FaceColor::Yellow,
                FaceColor::Lime,
                FaceColor::Green,
                FaceColor::Teal,
                FaceColor::Cyan,
                FaceColor::Sky,
                FaceColor::Blue,
                FaceColor::Indigo,
                FaceColor::Violet,
                FaceColor::Purple,
                FaceColor::Pink,
                FaceColor::White,
                FaceColor::Graphite,
            ];
            let opts = accents
                .into_iter()
                .map(|accent| {
                    let label = face_color_label(accent);
                    face_preview_option(
                        s,
                        "accent",
                        "Accent",
                        label,
                        label,
                        look.accent == accent,
                        None,
                        Some(accent),
                        move |st| st.settings_bot_update_look(move |l| l.accent = accent),
                    )
                })
                .collect();
            out.push(face_row("Accent", "accent", opts));
        }
        FacePart::Motion => {
            let idles = [
                FaceIdle::Still,
                FaceIdle::Blink,
                FaceIdle::Glance,
                FaceIdle::Bob,
            ];
            let opts = idles
                .into_iter()
                .map(|idle| {
                    let mut preview = look.clone();
                    preview.idle = idle;
                    let label = idle_label(idle);
                    face_preview_option(
                        s,
                        "idle",
                        "Idle",
                        label,
                        label,
                        look.idle == idle,
                        Some(&preview),
                        None,
                        move |st| st.settings_bot_update_look(move |l| l.idle = idle),
                    )
                })
                .collect();
            out.push(face_row("Idle", "idle", opts));
        }
    }
    out
}

fn face_color_label(color: FaceColor) -> &'static str {
    match color {
        FaceColor::Red => "red",
        FaceColor::Orange => "orange",
        FaceColor::Amber => "amber",
        FaceColor::Yellow => "yellow",
        FaceColor::Lime => "lime",
        FaceColor::Green => "green",
        FaceColor::Teal => "teal",
        FaceColor::Cyan => "cyan",
        FaceColor::Sky => "sky",
        FaceColor::Blue => "blue",
        FaceColor::Indigo => "indigo",
        FaceColor::Violet => "violet",
        FaceColor::Purple => "purple",
        FaceColor::Pink => "pink",
        FaceColor::White => "white",
        FaceColor::Graphite => "graphite",
    }
}
fn shape_label(v: FaceShape) -> &'static str {
    match v {
        FaceShape::Circle => "circle",
        FaceShape::Squircle => "squircle",
        FaceShape::Egg => "egg",
        FaceShape::Pill => "pill",
        FaceShape::Tall => "tall",
        FaceShape::Ghost => "ghost",
        FaceShape::Blob => "blob",
        FaceShape::Hex => "hex",
        FaceShape::Drop => "drop",
    }
}
fn finish_label(v: FaceFinish) -> &'static str {
    match v {
        FaceFinish::Soft => "soft",
        FaceFinish::Flat => "flat",
        FaceFinish::Glossy => "glossy",
        FaceFinish::Glow => "glow",
    }
}
fn marking_label(v: FaceMarking) -> &'static str {
    match v {
        FaceMarking::None => "none",
        FaceMarking::Freckles => "freckles",
        FaceMarking::Spot => "spot",
        FaceMarking::Stripe => "stripe",
        FaceMarking::Split => "split",
        FaceMarking::Belly => "belly",
    }
}
fn eyes_label(v: FaceEyes) -> &'static str {
    match v {
        FaceEyes::Dots => "dots",
        FaceEyes::Wide => "wide",
        FaceEyes::Sparkle => "sparkle",
        FaceEyes::Happy => "happy",
        FaceEyes::Line => "line",
        FaceEyes::Sleepy => "sleepy",
        FaceEyes::Wink => "wink",
        FaceEyes::Angry => "angry",
        FaceEyes::Glasses => "glasses",
        FaceEyes::Shades => "shades",
        FaceEyes::Visor => "visor",
        FaceEyes::Cyclops => "cyclops",
    }
}
fn mouth_label(v: FaceMouth) -> &'static str {
    match v {
        FaceMouth::None => "none",
        FaceMouth::Smile => "smile",
        FaceMouth::Grin => "grin",
        FaceMouth::Open => "open",
        FaceMouth::Flat => "flat",
        FaceMouth::Cat => "cat",
        FaceMouth::Tongue => "tongue",
        FaceMouth::Fangs => "fangs",
    }
}
fn hat_label(v: FaceHat) -> &'static str {
    match v {
        FaceHat::None => "none",
        FaceHat::Antenna => "antenna",
        FaceHat::Ears => "ears",
        FaceHat::Bunny => "bunny",
        FaceHat::Horns => "horns",
        FaceHat::Sprout => "sprout",
        FaceHat::Tuft => "tuft",
        FaceHat::Cap => "cap",
        FaceHat::Beanie => "beanie",
        FaceHat::Crown => "crown",
        FaceHat::Halo => "halo",
        FaceHat::Party => "party",
        FaceHat::Phones => "phones",
    }
}
fn idle_label(v: FaceIdle) -> &'static str {
    match v {
        FaceIdle::Still => "still",
        FaceIdle::Blink => "blink",
        FaceIdle::Glance => "glance",
        FaceIdle::Bob => "bob",
    }
}

// ── Model ────────────────────────────────────────────────────────────────

fn select_control(
    s: &AppState,
    k: &Kit,
    fit: Fit,
    layer: &mut Vec<El>,
    key: &str,
    state: &rune_kit::SelectState,
    options: &[SelectOption],
    current: Option<&str>,
    label: &str,
    access: impl for<'a> Fn(&'a mut AppState) -> &'a mut rune_kit::SelectState + 'static,
    on_choose: impl Fn(&mut AppState, &str, &mut Tx) + Clone + 'static,
) -> El {
    let el = if fit.mobile {
        components::inline_select_mobile(
            key,
            state,
            options,
            access,
            current,
            label,
            Placement::BottomStart,
            on_choose,
            k,
            layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::inline_select(
            key,
            state,
            options,
            access,
            current,
            label,
            Placement::BottomStart,
            on_choose,
            k,
            layer,
        )
    };
    el.min_w(176.0).shrink_by(0.0)
}

fn disabled_choice(key: &str, label: &str, value: &str) -> El {
    let c = ds::c();
    row()
        .key(format!("{key}-trigger"))
        .role("combobox")
        .label(label.to_owned())
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .radius(r::MD)
        .center_y()
        .fill(c.muted.alpha(0.35))
        .border(1.0, c.border)
        .opacity(0.5)
        .child(
            text(value.to_owned())
                .font(ty::compact())
                .color(c.text_muted)
                .min_w(0.0)
                .truncate(),
        )
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(c.text_muted))
}

fn profile_label(preset_harness: HarnessId, name: &str) -> String {
    if name.eq_ignore_ascii_case("default") {
        harness_label(preset_harness).to_owned()
    } else {
        name.to_owned()
    }
}

fn model_section(
    s: &AppState,
    k: &Kit,
    fit: Fit,
    ed: &BotEditor,
    bot: &Bot,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let _ = bot;
    let harness_labels: Vec<&str> = HarnessId::ALL.iter().map(|h| harness_label(*h)).collect();
    let harness_idx = HarnessId::ALL
        .iter()
        .position(|h| *h == ed.model.harness)
        .unwrap_or(0);
    let harness = choice_segmented(
        "bot-model-harness",
        &harness_labels,
        harness_idx,
        "Harness",
        |st: &mut AppState, i| {
            if let Some(h) = HarnessId::ALL.get(i) {
                st.settings_bot_choose_harness(*h);
            }
        },
    );
    let mut rows = col().w_full().gap(20.0).child(
        settings_row(
            "Harness",
            Some("Changing it starts a new conversation.".into()),
            harness,
            false,
            fit,
        )
        .key("bot-model-harness-row"),
    );
    if !s.settings.presets.presets.is_empty() {
        let preset_options: Vec<SelectOption> = s
            .settings
            .presets
            .presets
            .iter()
            .map(|preset| {
                SelectOption::new(
                    preset.id.clone(),
                    format!(
                        "{} · {}",
                        profile_label(preset.harness, &preset.name),
                        harness_label(preset.harness)
                    ),
                )
            })
            .collect();
        let choose = |st: &mut AppState, value: &str, _: &mut Tx| {
            st.settings_bot_copy_profile(value);
        };
        let control = select_control(
            s,
            k,
            fit,
            layer,
            "bot-copy-profile",
            &ed.copy_select,
            &preset_options,
            None,
            "Copy a profile's settings",
            |st| {
                &mut st
                    .settings
                    .bot_editor
                    .as_mut()
                    .expect("bot editor")
                    .copy_select
            },
            choose,
        );
        rows = rows.child(
            settings_row(
                "Copy from",
                Some("Copies a profile's settings once. Later changes to the profile don't reach the bot.".into()),
                control,
                false,
                fit,
            )
            .key("bot-copy-row"),
        );
    }
    let model_options: Vec<SelectOption> = {
        let mut options = vec![SelectOption::new(
            DEFAULT_MODEL,
            "Harness default (no override)",
        )];
        for model in s.settings.models_for(ed.model.harness) {
            let option = SelectOption::new(model.id.clone(), model.label.clone());
            options.push(match &model.provider {
                Some(provider) => option.detail(provider.clone()),
                None => option,
            });
        }
        options.push(SelectOption::new(CUSTOM_MODEL, "Custom model ID…"));
        options
    };
    let choose_model =
        |st: &mut AppState, value: &str, _: &mut Tx| st.settings_bot_choose_model(value);
    let model_control = select_control(
        s,
        k,
        fit,
        layer,
        "bot-model",
        &ed.model_select,
        &model_options,
        Some(ed.model.model_choice.as_str()),
        "Model",
        |st| {
            &mut st
                .settings
                .bot_editor
                .as_mut()
                .expect("bot editor")
                .model_select
        },
        choose_model,
    );
    rows = rows.child(
        row_with_error(fit, "Model", None, model_control, None, false, false).key("bot-model-row"),
    );
    if ed.model.model_choice == CUSTOM_MODEL {
        let custom = TextInput::new(&ed.model.custom_model)
            .placeholder("claude-opus-4-8")
            .label("Custom ID")
            .width(None)
            .height(32.0)
            .on_edit(|st: &mut AppState| {
                &mut st
                    .settings
                    .bot_editor
                    .as_mut()
                    .expect("bot editor")
                    .model
                    .custom_model
            })
            .on_submit(|st: &mut AppState, _| st.settings_bot_save_custom_model())
            .on_blur(|st: &mut AppState, _| st.settings_bot_save_custom_model())
            .build(k)
            .key("bot-custom-model");
        rows = rows.child(
            settings_row("Custom ID", None, custom, false, fit)
                .key("bot-custom-model-row")
                .pl(24.0),
        );
    }
    let reasoning_disabled = ed.model.model_choice == DEFAULT_MODEL;
    let reasoning_control = if reasoning_disabled {
        disabled_choice("bot-reasoning", "Reasoning", "Model default")
    } else {
        let options: Vec<SelectOption> = bots::reasoning_options(s, &ed.model)
            .into_iter()
            .map(|level| {
                if level.is_empty() {
                    SelectOption::new(String::new(), "Model default")
                } else {
                    SelectOption::new(level.clone(), level)
                }
            })
            .collect();
        let choose =
            |st: &mut AppState, value: &str, _: &mut Tx| st.settings_bot_choose_reasoning(value);
        select_control(
            s,
            k,
            fit,
            layer,
            "bot-reasoning",
            &ed.reasoning_select,
            &options,
            Some(ed.model.reasoning.as_str()),
            "Reasoning",
            |st| {
                &mut st
                    .settings
                    .bot_editor
                    .as_mut()
                    .expect("bot editor")
                    .reasoning_select
            },
            choose,
        )
    };
    rows = rows.child(
        settings_row("Reasoning", None, reasoning_control, false, fit).key("bot-reasoning-row"),
    );
    if bots::show_service_tier(s, ed.model.harness) {
        let options: Vec<SelectOption> = bots::speed_options(s, &ed.model)
            .into_iter()
            .map(|(id, label)| SelectOption::new(id, label))
            .collect();
        let choose =
            |st: &mut AppState, value: &str, _: &mut Tx| st.settings_bot_choose_speed(value);
        let speed_control = select_control(
            s,
            k,
            fit,
            layer,
            "bot-speed",
            &ed.speed_select,
            &options,
            Some(ed.model.service_tier.as_str()),
            "Speed",
            |st| {
                &mut st
                    .settings
                    .bot_editor
                    .as_mut()
                    .expect("bot editor")
                    .speed_select
            },
            choose,
        );
        rows =
            rows.child(settings_row("Speed", None, speed_control, false, fit).key("bot-speed-row"));
    }
    if let Some(error) = &ed.model_error {
        rows = rows.child(
            text(error.clone())
                .key("bot-model-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    settings_section("model", "Model", None, None, rows, fit)
}

// ── Projects / Behaviour / Voice ─────────────────────────────────────────

fn projects_section(s: &AppState, k: &Kit, fit: Fit, ed: &BotEditor, bot: &Bot) -> El {
    let c = ds::c();
    if bot.id == ASSISTANT_BOT_ID {
        return settings_section(
            "projects",
            "Projects",
            None,
            None,
            settings_row(
                "Works in",
                Some("All projects. The assistant also adds and renames projects.".into()),
                el(),
                false,
                fit,
            ),
            fit,
        );
    }
    let desc = match ed.purview_kind {
        BotPurviewDraft::Named => "It lists in these projects only.",
        BotPurviewDraft::All => "It lists in every project.",
        BotPurviewDraft::None => "It only talks, and starts no agents.",
    };
    let control = choice_segmented(
        "bot-projects-kind",
        &["None", "Chosen", "All"],
        ed.purview_kind.index(),
        "Projects",
        |st: &mut AppState, i| {
            st.settings_bot_choose_purview(match i {
                0 => BotPurviewDraft::None,
                1 => BotPurviewDraft::Named,
                _ => BotPurviewDraft::All,
            });
        },
    );
    let row_el =
        settings_row("Works in", Some(desc.into()), control, false, fit).key("bot-projects-row");
    let mut body = col().w_full().gap(12.0).child(row_el);
    if ed.purview_kind == BotPurviewDraft::Named {
        let projects = s.settings_bot_project_choices();
        let mut list = col()
            .key("bot-project-list")
            .w_full()
            .gap(6.0)
            .max_h(192.0)
            .scroll(ScrollSpec::default())
            .px(12.0)
            .py(10.0)
            .radius(r::MD)
            .border(1.0, Color::WHITE.alpha(0.06));
        if projects.is_empty() {
            list = list.child(
                text("No projects yet.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            );
        }
        for project in projects {
            let checked = ed.project_ids.iter().any(|id| id == &project.id);
            let id = project.id.clone();
            let checkbox = forms::checkbox(
                checked,
                project.name.clone(),
                None,
                move |st: &mut AppState| st.settings_bot_toggle_project(&id, !checked),
                k,
            )
            .key(format!("bot-project-{}", project.id));
            list = list.child(checkbox);
        }
        body = body.child(list);
        if ed.project_ids.is_empty() {
            body = body.child(
                text("Choose at least one project.")
                    .key("bot-projects-hint")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .wrap(),
            );
        }
    }
    let _ = c;
    settings_section("projects", "Projects", None, None, body, fit)
}

fn behaviour_section(
    s: &AppState,
    k: &Kit,
    fit: Fit,
    ed: &BotEditor,
    bot: &Bot,
    layer: &mut Vec<El>,
) -> El {
    let id = bot.id.clone();
    let memory_on = bot.memory;
    let digests_on = bot.digests;
    let focus_on = bot.focus;
    let requests_on = bot.requests;
    let memory = settings_row(
        "Memory",
        Some(if bot.id == ASSISTANT_BOT_ID {
            "Shared memory for the assistant, routines and agents in every project.".into()
        } else {
            "Reads and adds to the shared memory.".into()
        }),
        forms::switch_only(
            bot.memory,
            "Memory",
            move |st: &mut AppState| st.settings_bot_set_memory(!memory_on),
            k,
        )
        .key("bot-memory"),
        true,
        fit,
    )
    .key("bot-memory-row");
    let mut rows = col().w_full().gap(20.0).child(memory);
    if bot.memory {
        let options: Vec<SelectOption> = MEMORY_BUDGETS
            .into_iter()
            .map(|budget| {
                SelectOption::new(
                    budget.to_string(),
                    format!("≈ {} tokens", thousands(budget)),
                )
            })
            .collect();
        let _ = &id;
        let budget = bot.memory_budget_tokens.to_string();
        let choose =
            |st: &mut AppState, value: &str, _: &mut Tx| st.settings_bot_set_memory_budget(value);
        let control = select_control(
            s,
            k,
            fit,
            layer,
            "bot-memory-budget",
            &ed.memory_select,
            &options,
            Some(budget.as_str()),
            "Memory context budget",
            |st| {
                &mut st
                    .settings
                    .bot_editor
                    .as_mut()
                    .expect("bot editor")
                    .memory_select
            },
            choose,
        );
        rows = rows.child(
            settings_row(
                "Budget",
                Some("How much memory it reads at the start of a conversation.".into()),
                control,
                false,
                fit,
            )
            .key("bot-memory-budget-row")
            .pl(24.0),
        );
    }
    rows = rows
        .child(
            settings_row(
                "Digests",
                Some("Sends it a short summary when agents in its projects need you or finish.".into()),
                forms::switch_only(
                    bot.digests,
                    "Digests",
                    move |st: &mut AppState| st.settings_bot_set_digests(!digests_on),
                    k,
                )
                .key("bot-digests"),
                true,
                fit,
            )
            .key("bot-digests-row"),
        )
        .child(
            settings_row(
                "Focus mode",
                Some("Lets it hold notifications, messages and reports until you're done focusing.".into()),
                forms::switch_only(
                    bot.focus,
                    "Focus mode",
                    move |st: &mut AppState| st.settings_bot_set_focus(!focus_on),
                    k,
                )
                .key("bot-focus"),
                true,
                fit,
            )
            .key("bot-focus-row"),
        )
        .child(
            settings_row(
                "Agent requests",
                Some("Lets it reject permission requests and answer questions waiting for you in its projects, and approve one-time reads of ordinary workspace and skill files. You're still notified.".into()),
                forms::switch_only(
                    bot.requests,
                    "Agent requests",
                    move |st: &mut AppState| st.settings_bot_set_requests(!requests_on),
                    k,
                )
                .key("bot-requests"),
                true,
                fit,
            )
            .key("bot-requests-row"),
        );
    settings_section("behaviour", "Behaviour", None, None, rows, fit)
}

fn voice_section(
    s: &AppState,
    k: &Kit,
    fit: Fit,
    ed: &BotEditor,
    bot: &Bot,
    layer: &mut Vec<El>,
) -> El {
    let supports = bots::supports_voice(s, bot.harness);
    let voice_on = bot.voice.enabled;
    let enabled = settings_row(
        "Voice calls",
        Some(if supports {
            "Talk to it in a GPT-Live voice call.".into()
        } else {
            "Voice calls are not supported by this harness.".into()
        }),
        forms::switch_only(
            bot.voice.enabled,
            "Voice calls",
            move |st: &mut AppState| st.settings_bot_set_voice_enabled(!voice_on),
            k,
        )
        .key("bot-voice"),
        true,
        fit,
    )
    .key("bot-voice-row");
    let mut rows = col().w_full().gap(20.0).child(enabled);
    if bot.voice.enabled {
        let mut voice_options = vec![SelectOption::new("default", "Default")];
        for voice in &s.settings.bots_ui.voices {
            let mut chars = voice.chars();
            let label = match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => voice.clone(),
            };
            voice_options.push(SelectOption::new(voice.clone(), label));
        }
        let current = bot
            .voice
            .voice
            .map(BotVoiceName::as_str)
            .unwrap_or("default");
        let choose =
            |st: &mut AppState, value: &str, _: &mut Tx| st.settings_bot_choose_voice(value);
        let voice_control = select_control(
            s,
            k,
            fit,
            layer,
            "bot-voice-name",
            &ed.voice_select,
            &voice_options,
            Some(current),
            "Voice",
            |st| {
                &mut st
                    .settings
                    .bot_editor
                    .as_mut()
                    .expect("bot editor")
                    .voice_select
            },
            choose,
        );
        rows = rows.child(
            settings_row("Speaks as", None, voice_control, false, fit)
                .key("bot-voice-name-row")
                .pl(24.0),
        );
        let profile_idx = if bot.voice.profile == BotVoiceProfile::Patterm {
            1
        } else {
            0
        };
        let profile = choice_segmented(
            "bot-voice-profile",
            &["Codex default", "Patterm"],
            profile_idx,
            "Voice profile",
            |st: &mut AppState, i| {
                st.settings_bot_set_voice_profile(if i == 0 {
                    BotVoiceProfile::Codex
                } else {
                    BotVoiceProfile::Patterm
                });
            },
        );
        rows = rows.child(
            settings_row(
                "Voice profile",
                Some(
                    "Patterm answers status questions itself and hands longer jobs to agents."
                        .into(),
                ),
                profile,
                false,
                fit,
            )
            .key("bot-voice-profile-row")
            .pl(24.0),
        );
        let ack_idx = match bot.voice.acknowledgements {
            BotVoiceAcknowledgements::Default => 0,
            BotVoiceAcknowledgements::On => 1,
            BotVoiceAcknowledgements::Off => 2,
        };
        let ack = choice_segmented(
            "bot-voice-acknowledgements",
            &["Default", "On", "Off"],
            ack_idx,
            "Acknowledgements",
            |st: &mut AppState, i| {
                st.settings_bot_set_voice_acknowledgements(match i {
                    0 => BotVoiceAcknowledgements::Default,
                    1 => BotVoiceAcknowledgements::On,
                    _ => BotVoiceAcknowledgements::Off,
                });
            },
        );
        rows = rows.child(
            settings_row(
                "Acknowledge",
                Some("Short spoken reassurances, such as \"Let me check\".".into()),
                ack,
                false,
                fit,
            )
            .key("bot-voice-ack-row")
            .pl(24.0),
        );
    }
    settings_section("voice", "Voice", None, None, rows, fit)
}

// ── Discord ──────────────────────────────────────────────────────────────

fn discord_status_text(status: &DiscordBotStatus) -> (String, Color) {
    let c = ds::c();
    match status.state {
        DiscordState::Connected => (
            format!(
                "Connected as {}",
                status
                    .user
                    .as_ref()
                    .map(|u| u.username.as_str())
                    .unwrap_or("the bot")
            ),
            c.primary,
        ),
        DiscordState::Connecting => ("Connecting…".into(), c.text_muted),
        DiscordState::Error => (
            status
                .error
                .clone()
                .unwrap_or_else(|| "Couldn't connect".into()),
            c.danger,
        ),
        DiscordState::Off => (
            status
                .reason
                .clone()
                .unwrap_or_else(|| "Not connected".into()),
            c.text_muted,
        ),
    }
}

fn discord_section(_s: &AppState, k: &Kit, fit: Fit, ed: &BotEditor, bot: &Bot) -> El {
    let c = ds::c();
    let discord_on = bot.discord.enabled;
    let enabled = settings_row(
        "Answer on Discord",
        Some("Answers your mentions and DMs with short replies, and pings you there when work you started finishes.".into()),
        forms::switch_only(
            bot.discord.enabled,
            "Answer on Discord",
            move |st: &mut AppState| st.settings_bot_set_discord_enabled(!discord_on),
            k,
        )
        .key("bot-discord"),
        true,
        fit,
    )
    .key("bot-discord-row");
    let mut rows = col().w_full().gap(20.0).child(enabled);
    if bot.discord.enabled {
        let token_saved = ed
            .discord_status
            .as_ref()
            .is_some_and(|status| status.token_saved);
        let token_text = if ed.token.text.trim().is_empty() {
            if token_saved {
                "Saved"
            } else {
                "Paste the token"
            }
        } else {
            "Paste the token"
        };
        let mut token_input = TextInput::new(&ed.token)
            .placeholder(token_text)
            .label("Bot token")
            .secure()
            .width(None)
            .height(32.0)
            .on_edit(|st: &mut AppState| {
                &mut st.settings.bot_editor.as_mut().expect("bot editor").token
            })
            .on_submit(|st: &mut AppState, _| st.settings_bot_save_discord_token());
        let has_draft = !ed.token.text.trim().is_empty();
        if ed.discord_token_busy {
            token_input = token_input.trailing(
                forms::compact_outline_button("Save", true, |_st: &mut AppState| {}, k)
                    .key("bot-discord-token-save"),
            );
        } else if has_draft {
            token_input = token_input.trailing(
                forms::compact_outline_button(
                    "Save",
                    false,
                    |st: &mut AppState| st.settings_bot_save_discord_token(),
                    k,
                )
                .key("bot-discord-token-save"),
            );
        } else if token_saved {
            token_input = token_input.trailing(
                forms::xs_ghost_danger_button("Remove", |st: &mut AppState| {
                    st.settings_bot_request_remove_discord_token()
                })
                .key("bot-discord-token-remove"),
            );
        }
        let token_control = token_input.build(k).key("bot-discord-token");
        rows = rows.child(
            row_with_error(
                fit,
                "Bot token",
                Some("From your Discord application's Bot page. It can't be shown again.".into()),
                token_control,
                None,
                false,
                true,
            )
            .key("bot-discord-token-row"),
        );
        let users_input = TextInput::new(&ed.discord_ids)
            .placeholder("123456789012345678")
            .label("Your user ID")
            .width(None)
            .height(32.0)
            .on_edit(|st: &mut AppState| {
                &mut st
                    .settings
                    .bot_editor
                    .as_mut()
                    .expect("bot editor")
                    .discord_ids
            })
            .on_submit(|st: &mut AppState, _| st.settings_bot_save_discord_users())
            .on_blur(|st: &mut AppState, _| st.settings_bot_save_discord_users())
            .build(k)
            .key("bot-discord-users");
        rows = rows.child(
            settings_row(
                "Your user ID",
                Some("In Discord, turn on Developer Mode, then right-click your name and choose Copy User ID. Separate several with commas.".into()),
                users_input,
                false,
                fit,
            )
            .key("bot-discord-users-row")
            .pl(24.0),
        );
        if let Some(error) = &ed.discord_error {
            rows = rows.child(
                text(error.clone())
                    .key("bot-discord-error")
                    .role("alert")
                    .font(ty::caption())
                    .color(c.danger)
                    .wrap()
                    .pl(24.0),
            );
        }
        if let Some(status) = &ed.discord_status {
            let (status_text, color) = discord_status_text(status);
            let mut line = row().w_full().min_w(0.0).gap(12.0).center_y().child(
                text(status_text)
                    .key("bot-discord-status-text")
                    .font(ty::caption())
                    .color(color)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            );
            if let Some(url) = status
                .invite_url
                .clone()
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
            {
                let open_url = url.clone();
                line = line.child(
                    row()
                        .key("bot-discord-invite")
                        .role("link")
                        .label("Add to server")
                        .help(url)
                        .focusable(true)
                        .h(32.0)
                        .px(10.0)
                        .gap(6.0)
                        .radius(r::MD)
                        .center_y()
                        .border(1.0, c.border)
                        .hover_fill(c.row_hover)
                        .press_scale(0.98)
                        .on_press(move |_st: &mut AppState, tx: &mut Tx| {
                            let _ =
                                tx.open_url_then(&open_url, |_: &mut AppState, _, _: &mut Tx| {});
                        })
                        .child(
                            text("Add to server")
                                .font(ty::compact())
                                .color(c.primary)
                                .single_line(),
                        )
                        .child(icon(&LINK_ICON, 14.0).color(c.text_muted)),
                );
            }
            let mut block = col()
                .key("bot-discord-status")
                .w_full()
                .min_w(0.0)
                .pl(24.0)
                .gap(4.0)
                .child(
                    text("Status")
                        .font(ty::tool_row())
                        .color(c.primary)
                        .single_line(),
                );
            if status.invite_url.is_some() {
                block = block.child(
                    text("Add the bot to a server you manage, then mention it there.")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .wrap(),
                );
            }
            block = block.child(line);
            rows = rows.child(block);
        }
    }
    settings_section(
        "discord",
        "Discord",
        Some(
            "Create an application in the Discord Developer Portal. On its Bot page, copy the token and turn on Message Content Intent, so the bot can read messages you tag it in a reply to. Once it connects, add it to a server from here.",
        ),
        None,
        rows,
        fit,
    )
}

// ── Dialogs ──────────────────────────────────────────────────────────────

fn add_bot_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(add) = s.settings.bots_ui.add.as_ref() else {
        return;
    };
    let labels: Vec<&str> = HarnessId::ALL.iter().map(|h| harness_label(*h)).collect();
    let idx = HarnessId::ALL
        .iter()
        .position(|h| *h == add.harness)
        .unwrap_or(0);
    let name = TextInput::new(&add.name)
        .placeholder("Fable")
        .label("Name")
        .max_len(40)
        .width(None)
        .height(32.0)
        .autofocus()
        .on_edit(|st: &mut AppState| &mut st.settings.bots_ui.add.as_mut().expect("add bot").name)
        .on_submit(|st: &mut AppState, _| st.settings_bot_create())
        .build(k)
        .key("bot-add-name");
    let harness = choice_segmented(
        "bot-add-harness",
        &labels,
        idx,
        "Harness",
        |st: &mut AppState, i| {
            if let Some(h) = HarnessId::ALL.get(i) {
                st.settings_add_bot_choose_harness(*h);
            }
        },
    );
    let body = col()
        .key("bot-add-dialog")
        .w_full()
        .gap(14.0)
        .child(field("Name", name))
        .child(field("Harness", harness))
        .children(error_line(&add.error));
    components::modal_dialog(
        "bot-add-dialog",
        "Add bot",
        Some("You can set up the rest on its settings page.".into()),
        true,
        dialog_width(mobile),
        body,
        Some(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    forms::compact_outline_button(
                        "Cancel",
                        false,
                        |st: &mut AppState| st.settings_close_bot_add(),
                        k,
                    )
                    .key("bot-add-cancel"),
                )
                .child(
                    forms::compact_primary_button(
                        "Add bot",
                        add.creating,
                        |st: &mut AppState| st.settings_bot_create(),
                        k,
                    )
                    .key("bot-add-submit"),
                ),
        ),
        |st: &mut AppState| st.settings_close_bot_add(),
        k,
        layer,
    );
}

fn bot_confirm_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some((heading, body, label)) = s.settings.bots_ui.confirm_prompt() else {
        return;
    };
    components::confirm_dialog(
        "settings-bot-confirm",
        heading,
        body,
        None,
        label,
        true,
        true,
        mobile,
        |st: &mut AppState| st.settings_bot_cancel_confirm(),
        |st: &mut AppState| st.settings_bot_run_confirm(),
        k,
        layer,
    );
}

fn thousands(n: u32) -> String {
    let mut digits = n.to_string();
    let mut out = String::new();
    while digits.len() > 3 {
        let split = digits.len() - 3;
        out = format!(",{}{}", &digits[split..], out);
        digits.truncate(split);
    }
    format!("{digits}{out}")
}
