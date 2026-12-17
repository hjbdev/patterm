//! Bots & Assistant chat (`BotPage.vue` + `BotChat.vue` + `BotAvatar.vue`).
//!
//! On desktop the bot list lives in the sidebar's Bots mode, so the workspace card is the
//! chat alone: a header lined up with the conversation (`max-w-[50rem]`), a quiet messenger
//! feed of grey bubbles grouped into runs with times between them, and a pill composer. A
//! phone keeps a picker the Bots tab can open; [`bot_picker_list`] is shared with its sheet.
//!
//! The feed is the bot's own message timeline (Bot Chat v2): Patterm and Discord messages,
//! voice call markers, and the typing dots while it responds. Its tools and reasoning stay in
//! the `⋯` › Work log drawer.

use patterm_protocol::agents::PermissionChoice;
use patterm_protocol::bots::{BotAvatarKind, BotMessageRole, default_assistant_look};
use patterm_protocol::conversation::{FormRequest, Permission, Question, QuestionRequest};
use patterm_protocol::harnesses::ProfileLook;
use rune::{
    Color, Cx, El, GrowthSpec, Icon, Key, KeyEvent, LoopSpec, ScrollSpec, SurfaceFit, TextStyle,
    Transition, Tx, col, el, icon, row, text,
};
use rune_kit::{Kit, Loader, MarkdownStyle, Placement, TextArea, TextInput, glyphs};

use crate::components::transcript::{self, SendDelivery, TranscriptHooks, TranscriptItem};
use crate::ds::{self, r, sz, ty};
use crate::motion;
use crate::state::bots::{BotControl, BotMessage, SendState, VoiceCall, VoiceStatus};
use crate::state::conversation::answer_key;
use crate::state::routines::{local_offset_at, now_secs, parse_iso};
use crate::state::{AppState, BotItem, ConnState};
use crate::theme::{self, icons};

/// Lucide `phone`, for a voice call marker that has ended.
static PHONE: Icon = Icon {
    name: "phone",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"/>"#,
};

/// Lucide `audio-lines`, for the header's Voice call button.
static AUDIO_LINES: Icon = Icon {
    name: "audio-lines",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3"/>"#,
};

/// Lucide `message-square`, for returning to the chat from a call.
static MESSAGE_SQUARE: Icon = Icon {
    name: "message-square",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>"#,
};

/// Lucide `mic`.
static MIC: Icon = Icon {
    name: "mic",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

/// Lucide `mic-off`.
static MIC_OFF: Icon = Icon {
    name: "mic-off",
    view: 24.0,
    body: r#"<line x1="2" x2="22" y1="2" y2="22" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M18.89 13.23A7.12 7.12 0 0 0 19 12v-2"/><path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M5 10v2a7 7 0 0 0 12 5"/><path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M15 9.34V5a3 3 0 0 0-5.68-1.33"/><path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M9 9v3a3 3 0 0 0 5.12 2.12"/><line x1="12" x2="12" y1="19" y2="22" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

/// Lucide `phone-off`, for ending a call.
static PHONE_OFF: Icon = Icon {
    name: "phone-off",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M10.68 13.31a16 16 0 0 0 3.41 2.6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7 2 2 0 0 1 1.72 2v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.42 19.42 0 0 1-3.33-2.67m-2.67-3.34a19.79 19.79 0 0 1-3.07-8.63A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91"/><line x1="22" x2="2" y1="2" y2="22" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

/// Lucide `shield-alert`, for an automation's approval.
static SHIELD_ALERT: Icon = Icon {
    name: "shield-alert",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M12 8v4"/><path d="M12 16h.01"/></g>"#,
};

/// `RUN_GAP` in `botChat.ts`: same sender within five minutes joins the run above.
const RUN_GAP_SECS: i64 = 5 * 60;
/// `STAMP_GAP`: a time sits between messages more than fifteen minutes apart.
const STAMP_GAP_SECS: i64 = 15 * 60;
/// `BotPage.vue` header avatar, `BotList` rows, and the empty state.
const HEADER_AVATAR: f32 = 28.0;
const ROW_AVATAR: f32 = 24.0;
const EMPTY_AVATAR: f32 = 72.0;
/// The Work log sheet's `max-w-2xl`.
const WORK_LOG_MAX_W: f32 = 672.0;
/// `max-w-[74%]` / `max-w-[82%]` of the 800px column (user), `82%` / `88%` (bot).
const USER_BUBBLE_MAX_W: f32 = 592.0;
const BOT_BUBBLE_MAX_W: f32 = 656.0;
const USER_BUBBLE_MAX_W_MOBILE: f32 = 300.0;
const BOT_BUBBLE_MAX_W_MOBILE: f32 = 320.0;
/// `text-[length:var(--patterm-conversation-font-size,0.875rem)] leading-relaxed`.
fn bubble_text() -> TextStyle {
    TextStyle::new(14.0, 400.0).lh(22.75)
}
/// `text-[11px]`.
fn stamp_text() -> TextStyle {
    TextStyle::new(11.0, 400.0).lh(16.0)
}

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, mobile: bool) -> El {
    let c = ds::c();
    // `workspace_card` hands this view no overlay layer, so the actions menu builds its own
    // and mounts it last in the page, where anchored overlays draw above the feed.
    let mut layer: Vec<El> = Vec::new();

    let selected = s.bots.selected();
    let show_picker = selected.is_none() || (mobile && s.bots.picker_open);
    let body = match selected {
        Some(bot) if !show_picker => chat_pane(s, k, bot, mobile, &mut layer),
        _ => picker_pane(s, mobile),
    };
    // The Work log slides over the chat, which stays a pure messenger underneath.
    let work_log = selected
        .filter(|bot| !show_picker && s.bots.work_log_open && bot.process_id.is_some())
        .map(|bot| work_log_drawer(s, k, bot, mobile));
    if let Some(peek) = crate::views::browser::peek(s, k, cx, mobile, &mut layer) {
        layer.push(peek);
    }

    col()
        .key(if mobile {
            "bots-mobile"
        } else {
            "bots-desktop"
        })
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        // Escape closes the Work log from anywhere on the page.
        .on_key(|st: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape && st.close_bot_work_log() {
                tx.instant();
                return true;
            }
            false
        })
        .child(body)
        .children(work_log)
        .children(layer)
}

// ---------------------------------------------------------------------------
// Bot picker (the phone's Bots sheet, and the no-bot fallback)
// ---------------------------------------------------------------------------

/// The bot list as rows, ready to drop into any column or bottom sheet.
pub fn bot_picker_list(s: &AppState) -> Vec<El> {
    s.bots
        .bots
        .iter()
        .map(|bot| bot_picker_row(s, bot))
        .collect()
}

fn picker_pane(s: &AppState, mobile: bool) -> El {
    let c = ds::c();
    let body = if s.bots.bots.is_empty() {
        col()
            .key("bots-empty")
            .grow(1.0)
            .w_full()
            .center()
            .padding(20.0)
            .gap(6.0)
            .child(
                text(if s.bots.loading {
                    "Loading bots…"
                } else {
                    "No bots yet. Add one in Settings › Bots."
                })
                .font(ty::ui_row())
                .color(c.text_muted)
                .wrap(),
            )
            .children(s.bots.error.as_ref().map(|error| {
                text(error.clone())
                    .font(ty::caption())
                    .color(c.danger)
                    .wrap()
            }))
    } else {
        col()
            .key("bots-picker-scroll")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .gap(2.0)
            .scroll(ScrollSpec::default())
            .children(bot_picker_list(s))
    };

    col()
        .key(if mobile {
            "bots-picker-mobile"
        } else {
            "bots-picker-desktop"
        })
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .h_full()
        .min_h(0.0)
        .px(if mobile { 12.0 } else { 16.0 })
        .py(12.0)
        .gap(8.0)
        .child(
            text("Bots")
                .font(ty::compact())
                .color(c.text_muted)
                .px(8.0)
                .single_line(),
        )
        .child(body)
}

/// `BotList.vue` row: `items-start gap-2.5 px-2 py-2`, 24px avatar, name and a muted line.
fn bot_picker_row(s: &AppState, bot: &BotItem) -> El {
    let c = ds::c();
    let selected = s.bots.selected_bot_id.as_deref() == Some(bot.id.as_str());
    let working = s.bots.is_working(bot);
    let responding = s.bot_responding(&bot.id);
    let needs_you = bot.activity == "permission" || bot.activity == "question";
    let id = bot.id.clone();
    let line = if working {
        "Working…".to_owned()
    } else if needs_you {
        "Needs you".to_owned()
    } else if bot.activity == "dead" {
        "Stopped".to_owned()
    } else {
        bot.scope_label.clone()
    };

    row()
        .key(format!("bot-pick-{}", bot.id))
        .role("button")
        .label(format!("Open {}", bot.name))
        .focusable(true)
        .w_full()
        .px(8.0)
        .py(8.0)
        .gap(10.0)
        .items_start()
        .radius(r::TAB)
        .fill(if selected {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.select_bot(&id);
        })
        .child(bot_avatar(s, bot, ROW_AVATAR, responding && !selected))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(bot.name.clone())
                                .font(ty::ui_row())
                                .color(c.primary)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(bot.host.as_ref().map(|host| {
                            text(host.clone())
                                .font(ty::host_badge())
                                .color(c.text_muted)
                                .single_line()
                        })),
                )
                .child(
                    text(line)
                        .font(ty::caption())
                        .color(if needs_you { c.warning } else { c.text_muted })
                        .truncate(),
                ),
        )
}

// ---------------------------------------------------------------------------
// BotAvatar
// ---------------------------------------------------------------------------

/// `BotAvatar.vue`: the bot's face, emoji or Patterm's mark at `size`, with a comet ring
/// while it replies (pass [`AppState::bot_responding`], never background work), a `?` badge when it needs you, and dimmed once it has exited.
pub fn bot_avatar(s: &AppState, bot: &BotItem, size: f32, responding: bool) -> El {
    let c = ds::c();
    let dead = bot.activity == "dead";
    let badge = matches!(bot.activity.as_str(), "permission" | "question" | "error");
    let avatar = s.bot_avatar(&bot.id);

    let body = match avatar {
        Some(a) if a.kind == BotAvatarKind::Mark => mark_avatar(size),
        Some(a) if a.kind == BotAvatarKind::Emoji && a.emoji.is_some() => {
            emoji_avatar(a.emoji.as_deref().unwrap_or_default(), size)
        }
        // `object-cover` in a circle; a picture that won't decode falls back to its face.
        Some(a) if a.kind == BotAvatarKind::Picture => a
            .picture
            .as_deref()
            .and_then(|url| s.decode_data_url(url, size.max(32.0)))
            .map(|img| picture_avatar(&img, size))
            .unwrap_or_else(|| face_avatar(s, &a.look, size)),
        Some(a) => face_avatar(s, &a.look, size),
        // Before bot settings arrive, the assistant is still its little character.
        None if bot.assistant => face_avatar(s, &default_assistant_look(), size),
        None => monogram_avatar(bot, size),
    };

    let mut stack = col()
        .key(format!("bot-avatar-{}-{}", bot.id, size as u32))
        .role("img")
        .label(bot.name.clone())
        .w(size)
        .h(size)
        .center()
        .child(body.opacity(if dead { 0.42 } else { 1.0 }));
    if responding {
        // `inset: -3px` comet ring.
        stack = stack.child(
            Loader::new()
                .size(size + 6.0)
                .color(c.primary.alpha(0.92))
                .period(1.1)
                .build(theme::patterm_kit())
                .a11y_hidden()
                .absolute(-3.0, -3.0),
        );
    }
    if badge {
        let b = (size * 0.45).max(10.0);
        stack = stack.child(
            col()
                .w(b)
                .h(b)
                .radius(r::FULL)
                .center()
                .fill(c.surface)
                .absolute(size - b + 3.0, size - b + 3.0)
                .child(
                    icon(
                        if bot.activity == "error" {
                            &icons::CLOSE
                        } else {
                            &icons::QUESTION_MARK
                        },
                        b * 0.8,
                    )
                    .color(if bot.activity == "error" {
                        c.danger
                    } else {
                        c.warning
                    }),
                ),
        );
    }
    stack
}

/// `kind === 'mark'`: a muted disc with the sparkle at 55%, `text-foreground/80`.
fn mark_avatar(size: f32) -> El {
    let c = ds::c();
    col()
        .w(size)
        .h(size)
        .radius(r::FULL)
        .center()
        .fill(c.muted)
        .child(icon(&glyphs::SPARKLE, size * 0.55).color(c.primary.alpha(0.80)))
}

/// `.bot-avatar-emoji`: the emoji at 84% of the avatar.
fn emoji_avatar(emoji: &str, size: f32) -> El {
    let px = (size * 0.84).round();
    col().w(size).h(size).center().child(
        text(emoji.to_owned())
            .font(TextStyle::new(px, 400.0).lh(px))
            .single_line()
            .a11y_hidden(),
    )
}

/// The bot has no avatar settings yet (a stub from its session): a quiet monogram disc.
fn monogram_avatar(bot: &BotItem, size: f32) -> El {
    let c = ds::c();
    col()
        .w(size)
        .h(size)
        .radius(r::FULL)
        .center()
        .fill(c.muted)
        .child(
            text(bot.initial.clone())
                .font(TextStyle::new((size * 0.42).round(), 600.0).lh(size * 0.5))
                .color(c.text_soft)
                .single_line(),
        )
}

/// `BotAvatar.vue`'s picture: a decoded data URL covering the round avatar.
fn picture_avatar(img: &rune::Image, size: f32) -> El {
    el().w(size)
        .h(size)
        .radius(r::FULL)
        .clip_rounded(size / 2.0)
        .pixels_fit(img.pixels(), SurfaceFit::Fill)
        .a11y_hidden()
}

/// `ProfileFace.vue`: the look as SVG (`faceMarkup`), rasterised once at 32 pt or more so
/// every 22–28 pt avatar shares a crisp cache entry and mips down.
fn face_avatar(s: &AppState, look: &ProfileLook, size: f32) -> El {
    let img = s.svg_image(&ds::face_svg(look, size), size.max(32.0));
    el().w(size)
        .h(size)
        .pixels_fit(img.pixels(), SurfaceFit::Fit)
        .a11y_hidden()
}

// ---------------------------------------------------------------------------
// BotPage
// ---------------------------------------------------------------------------

fn is_live(s: &AppState, bot: &BotItem) -> bool {
    bot.enabled && (bot.remote || bot.process_id.is_some() || s.conn == ConnState::Demo)
}

fn chat_pane(s: &AppState, k: &Kit, bot: &BotItem, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let live = is_live(s, bot);
    let mut pane = col()
        .key("bot-chat-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header(s, k, bot, mobile, layer));

    if let Some(error) = &s.bots.error {
        pane = pane.child(
            text(error.clone())
                .key("bot-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .w_full()
                .px(16.0)
                .py(6.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], c.border_subtle)
                .wrap(),
        );
    }

    // Never started (and not starting yet): the page's centred start state.
    if !live && bot.session_id.is_none() && s.bots.messages().is_empty() {
        return pane.child(start_state(s, bot));
    }
    // The call pane replaces the feed while voice is open, as `AssistantVoice`
    // stands in for `BotChat`; the chat's draft stays in state underneath.
    if let Some(call) = s.bot_voice().filter(|call| call.bot_id == bot.id) {
        return pane.child(motion::reveal(voice_pane(s, bot, call, mobile), 0.0));
    }
    if !live {
        pane = pane.child(stopped_bar(s, bot));
    }
    pane.child(feed(s, k, bot, mobile))
        .child(composer(s, bot, mobile, live))
}

/// `BotPage.vue` header: `pb-3 pt-4`, a `max-w-[50rem] gap-3 px-4` row with the 28px avatar,
/// `text-sm font-medium` name, `text-xs` muted purview, chips, then the `⋯` menu.
fn header(s: &AppState, k: &Kit, bot: &BotItem, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let responding = s.bot_responding(&bot.id);

    let mut line = row().key("bot-header-row").w_full().min_w(0.0).center_y();
    line = if mobile {
        line.h(48.0)
            .gap(6.0)
            .pl(12.0)
            .pr(6.0)
            .child(back_to_picker())
    } else {
        line.max_w(sz::CONVERSATION_MAX_W)
            .self_center()
            .gap(12.0)
            .px(16.0)
    };
    line = line
        .child(bot_avatar(s, bot, HEADER_AVATAR, responding))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(bot.name.clone())
                                .font(TextStyle::new(14.0, 500.0).lh(20.0))
                                .color(c.primary)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(bot.host.as_ref().map(|host| {
                            text(host.clone())
                                .font(ty::ui_row())
                                .color(c.text_muted)
                                .single_line()
                        })),
                )
                .child(
                    text(bot.scope_label.clone())
                        .font(TextStyle::new(12.0, 400.0).lh(16.0))
                        .color(c.text_muted)
                        .truncate(),
                ),
        )
        .children(s.bot_waiting_helper(bot).then(waiting_helper_chip))
        // The bot's own browser, once it runs (`BotPage.vue`); a dot while it needs the user.
        .children(crate::views::browser::chip(s, mobile))
        .children(voice_button(s, bot))
        .child(actions_menu(s, k, bot, mobile, layer));

    col()
        .key("bot-header")
        .w_full()
        .pt(if mobile { 0.0 } else { 16.0 })
        .pb(if mobile { 4.0 } else { 12.0 })
        .fill(c.surface)
        .child(line)
}

/// `Open waiting helper`: `h-7 text-xs text-warning` ghost button.
fn waiting_helper_chip() -> El {
    let c = ds::c();
    motion::reveal(row().key("bot-waiting-helper"), 3.0)
        .role("button")
        .label("Open waiting helper")
        .focusable(true)
        .h(sz::CONTEXT_CHIP_H)
        .px(10.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.chip_hover)
        .press_scale(0.97)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_bot_waiting_helper();
        })
        .child(
            text("Open waiting helper")
                .font(ty::compact())
                .color(c.warning)
                .single_line(),
        )
}

/// The header's `AudioLines`/`MessageSquare` icon button (`h-8 w-8 rounded-tab`).
/// Shown when the relay says voice is available, or while a call is open so the
/// user can get back to chat.
fn voice_button(s: &AppState, bot: &BotItem) -> Option<El> {
    let c = ds::c();
    let open = s.bot_voice().is_some_and(|call| call.bot_id == bot.id);
    if !open && !s.bot_voice_available(&bot.id) {
        return None;
    }
    let enabled = open || s.can_start_bot_voice(bot);
    let label = if open { "Back to chat" } else { "Voice call" };
    let mut button = row()
        .key("bot-voice-toggle")
        .role("button")
        .label(label)
        .help(label)
        .focusable(enabled)
        .w(sz::BTN_SM)
        .h(sz::BTN_SM)
        .radius(r::TAB)
        .center()
        .fill(if open { c.muted } else { Color::TRANSPARENT })
        .opacity(if enabled { 1.0 } else { 0.5 })
        .child(icon(if open { &MESSAGE_SQUARE } else { &AUDIO_LINES }, 16.0).color(c.text_soft));
    if enabled {
        button =
            button
                .hover_fill(c.muted)
                .press_scale(0.95)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.toggle_bot_voice();
                });
    }
    Some(button)
}

/// `AssistantVoice.vue` without the orb or the action log: the phase label and
/// hint, a failure with Retry, the last spoken line, and the call controls.
fn voice_pane(s: &AppState, bot: &BotItem, call: &VoiceCall, mobile: bool) -> El {
    let c = ds::c();
    let phase = call.phase(s.bots.is_working(bot));
    let connected = call.status == VoiceStatus::Connected;
    let failed = call.status == VoiceStatus::Failed;
    let failure = !call.failure.is_empty();
    let top = if mobile { 16.0 } else { 32.0 };

    let retry = row()
        .key("bot-voice-retry")
        .role("button")
        .label("Try again")
        .help("Try the voice call again")
        .focusable(true)
        .h(sz::CONTEXT_CHIP_H)
        .px(10.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(c.muted)
        .hover_fill(c.muted_hover)
        .press_scale(0.97)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.retry_bot_voice();
        })
        .child(icon(&icons::ROTATE_CW, 14.0).color(c.primary))
        .child(
            text("Try again")
                .font(ty::compact())
                .color(c.primary)
                .single_line(),
        );

    let mut status = col()
        .key("bot-voice-stage")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .items_center()
        .pt(top)
        .px(24.0)
        .pb(16.0)
        .gap(8.0)
        .child(col().key("bot-voice-status").child(
            motion::reveal(text(phase.label()).key(format!("voice-{}", phase.label())), 0.0)
                .role("status")
                .font(ty::body())
                .color(c.primary)
                .single_line(),
        ))
        .child(
            text(phase.hint())
                .key("bot-voice-hint")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    if failure {
        status = status
            .child(
                text(call.failure.clone())
                    .key("bot-voice-failure")
                    .role("alert")
                    .font(ty::caption())
                    .color(c.danger)
                    .max_w(360.0)
                    .wrap(),
            )
            .children(failed.then_some(retry));
    } else if !call.caption.is_empty() {
        status = status.child(
            text(call.caption.clone())
                .key("bot-voice-caption")
                .font(ty::caption())
                .color(c.text_muted)
                .max_w(480.0)
                .wrap(),
        );
    }

    let mut mute = row()
        .key("bot-voice-mute")
        .role("button")
        .label(if call.muted { "Unmute" } else { "Mute" })
        .help(if call.muted {
            "Unmute the microphone"
        } else {
            "Mute the microphone"
        })
        .focusable(connected)
        .h(sz::BTN_SM)
        .px(10.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .opacity(if connected { 1.0 } else { 0.5 })
        .fill(Color::TRANSPARENT)
        .child(icon(if call.muted { &MIC_OFF } else { &MIC }, 16.0).color(c.text_soft))
        .child(
            text(if call.muted { "Unmute" } else { "Mute" })
                .font(ty::compact())
                .color(c.primary)
                .single_line(),
        );
    if connected {
        mute =
            mute.hover_fill(c.chip_hover)
                .press_scale(0.97)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.toggle_bot_voice_mute();
                });
    }

    let end = row()
        .key("bot-voice-end")
        .role("button")
        .label("End voice")
        .help("End the voice call")
        .focusable(true)
        .h(sz::BTN_SM)
        .px(10.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(c.muted)
        .hover_fill(c.muted_hover)
        .press_scale(0.97)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.end_bot_voice();
        })
        .child(icon(&PHONE_OFF, 16.0).color(c.primary))
        .child(
            text("End voice")
                .font(ty::compact())
                .color(c.primary)
                .single_line(),
        );

    col()
        .key("bot-voice-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(status)
        .child(
            row()
                .key("bot-voice-controls")
                .w_full()
                .center()
                .gap(8.0)
                .py(12.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], c.border_subtle)
                .child(mute)
                .child(end),
        )
}

fn back_to_picker() -> El {
    let c = ds::c();
    row()
        .key("bot-back")
        .role("button")
        .label("Back to bots")
        .focusable(true)
        .w(sz::TOUCH_MIN_H)
        .h(sz::TOUCH_MIN_H)
        .radius(r::LG)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.95)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.show_bot_picker();
        })
        .child(icon(&icons::ARROW_LEFT, 18.0).color(c.text_soft))
}

/// The `⋯` (`h-8 w-8 rounded-tab`) bot actions menu (`DropdownMenuContent w-48`).
fn actions_menu(
    s: &AppState,
    k: &Kit,
    bot: &BotItem,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let open = s.bots.menu_open;
    let busy = s.bots.busy;
    let trigger = row()
        .key("bot-menu-trigger")
        .role("button")
        .label("Bot actions")
        .help("Bot actions")
        .focusable(true)
        .w(sz::BTN_SM)
        .h(sz::BTN_SM)
        .radius(r::TAB)
        .center()
        .fill(if open { c.muted } else { Color::TRANSPARENT })
        .hover_fill(c.muted)
        .press_scale(0.95)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.toggle_bot_menu();
        })
        .child(icon(&icons::MORE, 16.0).color(c.text_muted));

    let item = |key: &'static str, label: String, enabled: bool| {
        let row = row()
            .key(key)
            .role("menuitem")
            .label(label.clone())
            .focusable(enabled)
            .w_full()
            .h(if mobile { 44.0 } else { sz::BTN_SM })
            .px(if mobile { 12.0 } else { 8.0 })
            .gap(8.0)
            .radius(if mobile { r::MD } else { r::SM })
            .center_y()
            .opacity(if enabled { 1.0 } else { 0.5 })
            .fill(Color::TRANSPARENT)
            .hover_fill(if enabled { c.muted } else { Color::TRANSPARENT })
            .child(
                text(label)
                    .font(ty::ui_row())
                    .color(c.primary)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line(),
            );
        if mobile { row.press_fill(c.row_active) } else { row }
    };
    let separator = |key: &'static str| {
        el().key(key)
            .w_full()
            .h(1.0)
            .my(4.0)
            .fill(c.border)
            .a11y_hidden()
    };

    let (focus_allowed, focus_on) = s.bots.focus.get(&bot.id).copied().unwrap_or_default();
    let mut items: Vec<El> = Vec::new();
    if focus_allowed {
        items.push(
            item("bot-menu-focus", "Focus mode".into(), true)
                .role("menuitemcheckbox")
                .checked(focus_on)
                .children(focus_on.then(|| icon(&icons::CHECK, 16.0).color(c.text_muted)))
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.toggle_bot_focus();
                }),
        );
        items.push(separator("bot-menu-sep-focus"));
    }
    let mut restart = item("bot-menu-restart", "Restart".into(), !busy);
    let mut fresh = item("bot-menu-new", "New conversation".into(), !busy);
    if !busy {
        restart = restart.on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.restart_bot(false);
        });
        fresh = fresh.on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.restart_bot(true);
        });
    }
    let has_process = bot.process_id.is_some();
    let mut work_log = item("bot-menu-work-log", "Work log".into(), has_process);
    if has_process {
        work_log = work_log.on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_bot_work_log();
        });
    }
    items.push(restart);
    items.push(fresh);
    items.push(separator("bot-menu-sep"));
    items.push(work_log);
    items.push(
        item("bot-menu-context", "Session context".into(), true).on_press(
            |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.open_bot_context();
            },
        ),
    );
    // A paired host's bot is set up and pinned on that host.
    if bot.host.is_none() {
        items.push(
            item(
                "bot-menu-pin",
                if bot.pinned {
                    "Unpin from rail"
                } else {
                    "Pin to rail"
                }
                .into(),
                true,
            )
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.toggle_selected_bot_pinned();
            }),
        );
        items.push(
            item("bot-menu-settings", "Bot settings".into(), true).on_press(
                |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.open_bot_settings();
                },
            ),
        );
    }

    if mobile {
        if open {
            layer.push(crate::components::bottom_sheet(
                "bot-menu",
                "Bot actions",
                s.sheet_bottom_inset(),
                |st: &mut AppState| st.bots.menu_open = false,
                items,
            ));
        }
        return trigger;
    }
    let body = col()
        .key("bot-menu-body")
        .w_full()
        .gap(1.0)
        .children(items);
    crate::components::overlay::popover(
        "bot-menu",
        trigger,
        open,
        |st: &mut AppState| st.bots.menu_open = false,
    )
        .placement(Placement::BottomEnd)
        .gutter(4.0)
        .width(192.0)
        .padding(4.0)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .label("Bot actions")
        .child(body)
        .build(k, layer)
}

/// `{name} has stopped.` with an outline `Start again` (`h-6 px-2 text-xs`), under the header.
fn stopped_bar(s: &AppState, bot: &BotItem) -> El {
    let c = ds::c();
    let busy = s.bots.busy;
    let mut button = row()
        .key("bot-start-again")
        .role("button")
        .label("Start again")
        .focusable(!busy)
        .h(24.0)
        .px(8.0)
        .radius(r::MD)
        .center_y()
        .border(1.0, c.border)
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted)
        .opacity(if busy { 0.5 } else { 1.0 })
        .child(
            text("Start again")
                .font(ty::compact())
                .color(c.primary)
                .single_line(),
        );
    if !busy {
        button = button
            .press_scale(0.96)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.restart_bot(false);
            });
    }
    row()
        .key("bot-stopped")
        .role("status")
        .w_full()
        .px(16.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_subtle)
        .child(
            text(format!("{} has stopped.", bot.name))
                .font(ty::caption())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(button)
}

/// A bot with no session yet: its 72px avatar, `Starting {name}…`, and `Start again` once a
/// start has failed.
fn start_state(s: &AppState, bot: &BotItem) -> El {
    let c = ds::c();
    let busy = s.bots.busy;
    col()
        .key("bot-start-state")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .padding(24.0)
        .gap(12.0)
        .center()
        .child(bot_avatar(s, bot, EMPTY_AVATAR, false))
        .child(
            text(if busy || s.bots.error.is_none() {
                format!("Starting {}…", bot.name)
            } else {
                format!("{} has stopped.", bot.name)
            })
            .font(ty::ui_row())
            .color(c.text_muted)
            .wrap(),
        )
        .children((s.bots.error.is_some() && !busy).then(|| {
            row()
                .key("bot-start-button")
                .role("button")
                .label("Start again")
                .focusable(true)
                .h(sz::BTN_SM)
                .px(12.0)
                .radius(r::MD)
                .center()
                .fill(c.primary)
                .hover_brightness(0.92)
                .press_scale(0.96)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.restart_bot(false);
                })
                .child(
                    text("Start again")
                        .font(ty::compact())
                        .color(c.primary_fg)
                        .single_line(),
                )
        }))
}

// ---------------------------------------------------------------------------
// BotChat feed
// ---------------------------------------------------------------------------

/// One feed row: a timeline message with its place in its run (`botChat.ts` `chatRows`).
#[derive(Clone, Debug, PartialEq)]
struct FeedRow {
    index: usize,
    stamp: Option<String>,
    joins_above: bool,
    ends_run: bool,
}

/// Rows with nothing to show (no words, no attachments) stay out of the chat.
fn is_shown(m: &BotMessage) -> bool {
    !m.message.text.trim().is_empty() || m.is_voice_marker() || !m.attachment_names().is_empty()
}

/// `chatRows`: a time between messages more than fifteen minutes apart or on a new day, and
/// bubbles from one side within five minutes joined into a run. Voice markers never join.
fn feed_rows(messages: &[BotMessage], offset: fn(i64) -> i64, now: i64) -> Vec<FeedRow> {
    let mut rows: Vec<FeedRow> = Vec::new();
    let mut previous: Option<(BotMessageRole, Option<i64>)> = None;
    let mut previous_day: Option<i64> = None;
    for (index, m) in messages.iter().enumerate() {
        if !is_shown(m) {
            continue;
        }
        let role = m.message.role;
        let at = parse_iso(&m.message.created_at);
        let day = at.map(|t| (t + offset(t)).div_euclid(86_400));
        let new_day = day.is_some() && day != previous_day;
        if day.is_some() {
            previous_day = day;
        }
        let gap = match (previous.and_then(|p| p.1), at) {
            (Some(before), Some(now_at)) => Some(now_at - before),
            _ => None,
        };
        let stamped = new_day || gap.is_some_and(|g| g > STAMP_GAP_SECS);
        let joins_above = !stamped
            && role != BotMessageRole::Event
            && previous.is_some_and(|p| p.0 == role)
            && gap.is_none_or(|g| g < RUN_GAP_SECS);
        let stamp = stamped
            .then(|| at.map(|t| stamp_label(t, offset, now, new_day)))
            .flatten();
        if joins_above {
            if let Some(last) = rows.last_mut() {
                last.ends_run = false;
            }
        }
        rows.push(FeedRow {
            index,
            stamp,
            joins_above,
            ends_run: true,
        });
        previous = Some((role, at.or(previous.and_then(|p| p.1))));
    }
    rows
}

/// `formatTime` (`HH:MM`), led by `Today`/`Yesterday`/the date on a new day.
fn stamp_label(at: i64, offset: fn(i64) -> i64, now: i64, new_day: bool) -> String {
    let local = at + offset(at);
    let mins = local.rem_euclid(86_400) / 60;
    let time = format!("{:02}:{:02}", mins / 60, mins % 60);
    if !new_day {
        return time;
    }
    let day = local.div_euclid(86_400);
    let today = (now + offset(now)).div_euclid(86_400);
    let label = match today - day {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => {
            let (_, m, d) = civil(day);
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            format!("{d} {}", MONTHS[(m as usize).saturating_sub(1) % 12])
        }
    };
    format!("{label} {time}")
}

/// Days since the epoch to `(year, month, day)`.
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `BotChat.vue` feed: `px-3 py-4 sm:px-4`, a centred `max-w-[50rem]` column of runs, with
/// `Load older messages` above and the typing dots below while the bot responds.
fn feed(s: &AppState, k: &Kit, bot: &BotItem, mobile: bool) -> El {
    let md_style = theme::patterm_markdown_style(k);
    let messages = s.bots.messages();
    let page = s.bots.page();
    let presence = s.bots.responding_presence(&bot.id);
    let rows = feed_rows(messages, local_offset_at, now_secs());

    let mut column = col()
        .key("bot-transcript-col")
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .animated_changes()
        .growth(GrowthSpec::default());

    if page.can_load_older() {
        column = column.child(load_older_button(page.loading_older));
    }
    if rows.is_empty() && presence.is_none() {
        column = column.child(empty_feed(s, bot));
    } else {
        column = column.children(
            rows.iter()
                .map(|row| {
                    let message = &messages[row.index];
                    let el = feed_row(message, row, &md_style, mobile);
                    if s.bots.arrival.as_deref() == Some(message.key()) {
                        motion::reveal(el, 5.0)
                    } else {
                        el
                    }
                }),
        );
    }
    // Requests arrive as the bot's own message, where the conversation is; only a live chat
    // shows them (`shownPermissions`, `shownQuestions`, `shownForms`).
    if is_live(s, bot) {
        column = column.children(request_cards(s, k, mobile));
    }
    if let Some(presence) = presence {
        column = column.child(motion::reveal(typing_indicator(
            presence.emoji.as_deref(),
            presence.label.as_deref(),
        ), 3.0));
    }

    col()
        .key("bot-transcript-scroll")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::stick_bottom())
        // An earlier page lands above the row in view without moving it.
        .scroll_anchor()
        .child(
            col()
                .w_full()
                .px(if mobile { 12.0 } else { 16.0 })
                .py(16.0)
                .child(column),
        )
}

/// `Load older messages`: a ghost `h-7 text-xs` button centred over the first row.
fn load_older_button(loading: bool) -> El {
    let c = ds::c();
    let mut button = row()
        .key("bot-load-older")
        .role("button")
        .label(if loading {
            "Loading older messages…"
        } else {
            "Load older messages"
        })
        .focusable(!loading)
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(if loading { Color::TRANSPARENT } else { c.muted })
        .opacity(if loading { 0.6 } else { 1.0 })
        .children(loading.then(|| {
            Loader::new()
                .size(12.0)
                .color(c.text_muted)
                .build(theme::patterm_kit())
        }))
        .child(
            text(if loading {
                "Loading older messages…"
            } else {
                "Load older messages"
            })
            .font(ty::caption())
            .color(c.text_muted)
            .single_line(),
        );
    if !loading {
        button = button
            .press_scale(0.96)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.load_older_bot_messages();
            });
    }
    row()
        .key("bot-load-older-wrap")
        .w_full()
        .pb(12.0)
        .center()
        .no_scroll_anchor()
        .child(button)
}

/// `Loading chat…`, or `Chat with {name}` with its 72px avatar before the first message.
fn empty_feed(s: &AppState, bot: &BotItem) -> El {
    let c = ds::c();
    if s.bots.loading {
        return row()
            .key("bot-loading")
            .w_full()
            .py(48.0)
            .gap(8.0)
            .center()
            .child(
                Loader::new()
                    .size(14.0)
                    .color(c.text_muted)
                    .build(theme::patterm_kit()),
            )
            .child(
                text("Loading chat…")
                    .font(ty::caption())
                    .color(c.text_muted),
            );
    }
    col()
        .key("bot-empty")
        .w_full()
        .py(64.0)
        .gap(4.0)
        .center()
        .child(col().pb(12.0).child(bot_avatar(s, bot, EMPTY_AVATAR, false)))
        .child(
            text(format!("Chat with {}", bot.name))
                .font(TextStyle::new(14.0, 500.0).lh(20.0))
                .color(c.primary.alpha(0.90))
                .wrap(),
        )
        .child(
            text("Direct messages, Discord replies, and voice call markers appear here. Background work stays in Work log.")
                .font(ty::caption())
                .color(c.text_muted)
                .max_w(384.0)
                .wrap(),
        )
}

/// A voice call marker: a centred `rounded-full bg-muted/40` pill, a pulsing dot while the
/// call is on, else a phone.
fn voice_pill(m: &BotMessage) -> El {
    let c = ds::c();
    let mark = if m.voice_active() {
        el().key(format!("bot-voice-live-{}", m.key()))
            .w(8.0)
            .h(8.0)
            .radius(r::FULL)
            .fill(c.success)
            .looping(LoopSpec::opacity(1.6, 0.0, 0.45, 1.0))
            .a11y_hidden()
    } else {
        icon(&PHONE, 14.0).color(c.text_muted).a11y_hidden()
    };
    row()
        .key(format!("bot-voice-{}", m.key()))
        .w_full()
        .my(4.0)
        .center()
        .child(
            row()
                .role("status")
                .label(m.message.text.clone())
                .px(12.0)
                .py(4.0)
                .gap(8.0)
                .radius(r::FULL)
                .center_y()
                .fill(c.muted.alpha(0.40))
                .child(mark)
                .child(
                    text(m.message.text.clone())
                        .font(ty::caption())
                        .color(c.primary.alpha(0.90))
                        .single_line(),
                ),
        )
}

/// `Discord` under the last bubble of a run that came through Discord.
fn channel_label(m: &BotMessage) -> El {
    let c = ds::c();
    text("Discord")
        .key(format!("bot-channel-{}", m.key()))
        .font(stamp_text())
        .color(c.text_muted)
        .pt(4.0)
        .px(8.0)
        .single_line()
}

/// Attachment chips at the top of a user bubble (`rounded-md bg-black/25 text-[11px]`).
fn attachment_chips(m: &BotMessage) -> Option<El> {
    let names = m.attachment_names();
    if names.is_empty() {
        return None;
    }
    let c = ds::c();
    Some(
        row()
            .key(format!("bot-attachments-{}", m.key()))
            .pb(6.0)
            .gap(4.0)
            .flex_wrap()
            .children(names.into_iter().enumerate().map(|(i, name)| {
                row()
                    .key(format!("bot-attachment-{}-{i}", m.key()))
                    .px(8.0)
                    .py(2.0)
                    .gap(4.0)
                    .radius(r::BASE)
                    .center_y()
                    .fill(c.surface.alpha(0.45))
                    .child(icon(&icons::PAPERCLIP, 12.0).color(c.text_soft))
                    .child(text(name).font(stamp_text()).color(c.primary).single_line())
            })),
    )
}

fn feed_row(m: &BotMessage, row_info: &FeedRow, md: &MarkdownStyle, mobile: bool) -> El {
    let c = ds::c();
    let key = m.key().to_owned();
    let small = r::MD;
    let big = r::BOT_BUBBLE;

    let side = if m.is_voice_marker() {
        voice_pill(m)
    } else if m.message.role == BotMessageRole::User {
        user_side(m, row_info, mobile)
    } else {
        let bubble = col()
            .key(format!("bot-bubble-{key}"))
            .min_w(0.0)
            .max_w(if mobile {
                BOT_BUBBLE_MAX_W_MOBILE
            } else {
                BOT_BUBBLE_MAX_W
            })
            .px(14.0)
            .py(8.0)
            // `rounded-[18px] rounded-bl-md`, and `rounded-tl-md` joined to the bubble above.
            .corners([
                if row_info.joins_above { small } else { big },
                big,
                big,
                small,
            ])
            .fill(c.composer_bg)
            .child(
                crate::components::overlay::markdown(&m.message.text, mobile)
                    .selectable(true)
                    .scroll_wide(true)
                    .wrap_anywhere(true)
                    .render(md),
            );
        col()
            .w_full()
            .min_w(0.0)
            .items_start()
            .child(bubble)
            .children((m.is_discord() && row_info.ends_run).then(|| channel_label(m)))
    };

    col()
        .key(format!("bot-row-{key}"))
        .w_full()
        .min_w(0.0)
        // `mb-3` closes a run; `mb-0.5` keeps a run's bubbles tight.
        .pb(if row_info.ends_run { 12.0 } else { 2.0 })
        .children(row_info.stamp.clone().map(|label| {
            row()
                .key(format!("bot-stamp-{key}"))
                .w_full()
                .pt(16.0)
                .pb(12.0)
                .center()
                .child(
                    text(label)
                        .font(stamp_text())
                        .color(c.text_muted)
                        .single_line(),
                )
        }))
        .child(side)
}

/// The user's bubble, right-aligned, with its delivery beneath it: `Sending…` only once slow,
/// `Not sent` with an inline Retry once failed, otherwise `Discord` when it came from there.
fn user_side(m: &BotMessage, row_info: &FeedRow, mobile: bool) -> El {
    let c = ds::c();
    let key = m.key().to_owned();
    let failed = m.send == SendState::Failed;
    let small = r::MD;
    let big = r::BOT_BUBBLE;
    let bubble = col()
        .key(format!("bot-bubble-{key}"))
        .min_w(0.0)
        .max_w(if mobile {
            USER_BUBBLE_MAX_W_MOBILE
        } else {
            USER_BUBBLE_MAX_W
        })
        .px(14.0)
        .py(8.0)
        // `rounded-[18px] rounded-br-md`, and `rounded-tr-md` joined to the bubble above.
        .corners([
            big,
            if row_info.joins_above { small } else { big },
            small,
            big,
        ])
        .fill(c.bot_user_bubble)
        .opacity_motion(motion::POPOVER_ENTER)
        .opacity(if failed { 0.60 } else { 1.0 })
        .children(attachment_chips(m))
        .children((!m.message.text.is_empty()).then(|| {
            text(m.message.text.clone())
                .font(bubble_text())
                .color(c.primary)
                .wrap_anywhere()
                .selectable(true)
        }));

    let delivery = if failed {
        let id = key.clone();
        Some(
            row()
                .key(format!("bot-send-failed-{key}"))
                .role("alert")
                .help(m.error.clone().unwrap_or_default())
                .pt(4.0)
                .pr(4.0)
                .gap(6.0)
                .center_y()
                .child(
                    text(
                        if m.error
                            .as_deref()
                            .is_some_and(|e| e.starts_with("Connection lost"))
                        {
                            "Unconfirmed"
                        } else {
                            "Not sent"
                        },
                    )
                    .font(stamp_text())
                    .color(c.danger)
                    .single_line(),
                )
                .child(
                    row()
                        .key(format!("bot-retry-{key}"))
                        .role("button")
                        .label("Retry")
                        .focusable(true)
                        .px(6.0)
                        .py(2.0)
                        .radius(r::MD)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(c.muted)
                        .press_scale(0.96)
                        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                            tx.instant();
                            st.retry_bot_message(&id);
                        })
                        .child(
                            text("Retry")
                                .font(TextStyle::new(11.0, 500.0).lh(16.0))
                                .color(c.primary)
                                .single_line(),
                        ),
                ),
        )
    } else if m.send == SendState::Pending && m.slow {
        Some(
            text("Sending…")
                .key(format!("bot-sending-{key}"))
                .role("status")
                .font(stamp_text())
                .color(c.text_muted)
                .pt(4.0)
                .pr(8.0)
                .single_line(),
        )
    } else if m.is_discord() && row_info.ends_run {
        Some(channel_label(m))
    } else {
        None
    };

    col()
        .w_full()
        .min_w(0.0)
        .items_end()
        .child(bubble)
        .children(delivery)
}

/// `bot-chat-dots`: three 6px dots in a `h-9` bot bubble, then the presence's emoji and label
/// (`Thinking` without one) in 11px.
fn typing_indicator(emoji: Option<&str>, label: Option<&str>) -> El {
    let c = ds::c();
    let label = label
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or("Thinking");
    let line = match emoji.map(str::trim).filter(|e| !e.is_empty()) {
        Some(emoji) => format!("{emoji} {label}"),
        None => label.to_owned(),
    };
    let dot = |i: usize| {
        el().key(format!("bot-dot-{i}"))
            .w(6.0)
            .h(6.0)
            .radius(r::FULL)
            .fill(c.text_muted)
            .looping(LoopSpec::opacity(1.2, i as f64 * 0.15, 0.35, 1.0))
    };
    col()
        .key("bot-working")
        .role("status")
        .label(label.to_owned())
        .pb(4.0)
        .gap(4.0)
        .items_start()
        .child(
            row()
                .h(36.0)
                .px(14.0)
                .gap(4.0)
                .center_y()
                .corners([r::BOT_BUBBLE, r::BOT_BUBBLE, r::BOT_BUBBLE, r::MD])
                .fill(c.composer_bg)
                .a11y_hidden()
                .children((0..3).map(dot)),
        )
        .child(
            text(line)
                .key("bot-working-label")
                .font(stamp_text())
                .color(c.text_muted)
                .pl(8.0)
                .single_line(),
        )
}

// ---------------------------------------------------------------------------
// Work log drawer
// ---------------------------------------------------------------------------

/// `BotPage.vue`'s Work log sheet: a right-hand slide-over (`w-[90vw] max-w-2xl`, full width
/// on a phone) over a dimmed chat, with `{name} · Work log` and Close, holding the bot's
/// agent transcript (tools and reasoning) grouped as an agent's page shows it.
fn work_log_drawer(s: &AppState, k: &Kit, bot: &BotItem, mobile: bool) -> El {
    let c = ds::c();
    let md_style = theme::patterm_markdown_style(k);
    let rows = s.bots.work_log_rows();
    let items: Vec<TranscriptItem<'_>> = rows
        .iter()
        .map(|row| TranscriptItem {
            row,
            send: SendDelivery::Sent,
        })
        .collect();
    let grouped = transcript::render_grouped(
        &items,
        &s.bots.expanded_rows,
        &md_style,
        mobile,
        TranscriptHooks {
            native_owner: None,
            copied_key: s.shell.copied_key(),
            media: None,
            cx: None,
            key_prefix: "bot-",
            show_working_dot: false,
            bot_bubbles: false,
            tool_names: s.settings.appearance.conversation_tool_names,
            breakout: patterm_protocol::settings::ConversationBreakout::Off,
            prose_width: None,
            on_toggle_expand: AppState::toggle_bot_work_log_row,
            on_retry_send: |_, _| {},
        },
    );
    let status = if s.bots.work_log_loading && rows.is_empty() {
        Some((false, "Loading work log…".to_owned()))
    } else if let Some(error) = &s.bots.work_log_error {
        Some((true, error.clone()))
    } else if rows.is_empty() {
        Some((false, "Nothing in the work log yet.".to_owned()))
    } else {
        None
    };

    let header = row()
        .key("bot-work-log-header")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_subtle)
        .child(
            text(format!("{} · Work log", bot.name))
                .font(TextStyle::new(14.0, 500.0).lh(20.0))
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            row()
                .key("bot-work-log-close")
                .role("button")
                .label("Close")
                .help("Close (Esc)")
                .focusable(true)
                .h(28.0)
                .px(8.0)
                .radius(r::MD)
                .center_y()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.muted)
                .press_scale(0.96)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.close_bot_work_log();
                })
                .child(
                    text("Close")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                ),
        );

    let body = col()
        .key("bot-work-log-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::stick_bottom())
        .child(
            col()
                .key("bot-work-log-col")
                .w_full()
                .px(16.0)
                .py(16.0)
                .children(status.map(|(error, line)| {
                    text(line)
                        .key("bot-work-log-status")
                        .role(if error { "alert" } else { "status" })
                        .font(ty::caption())
                        .color(if error { c.danger } else { c.text_muted })
                        .wrap()
                }))
                .children(grouped),
        );

    let mut panel = col()
        .key("bot-work-log")
        .role("dialog")
        .label("Work log")
        .focusable(true)
        .pin(
            if mobile { Some(0.0) } else { None },
            Some(0.0),
            Some(0.0),
            Some(0.0),
        )
        .min_h(0.0)
        .fill(c.surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], c.border_subtle)
        .on_key(|st: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape && st.close_bot_work_log() {
                tx.instant();
                return true;
            }
            false
        })
        .child(header)
        .child(body);
    if !mobile {
        panel = panel.w_frac(0.9).max_w(WORK_LOG_MAX_W);
    }
    let panel = panel
        .animated_changes()
        .transition(Transition::offset(48.0, 0.0).combined(Transition::opacity()))
        .transition_motion(motion::SHEET_ENTER, motion::sheet_exit())
        .enter_in_instant();

    let scrim = motion::apply_backdrop(
        el().key("bot-work-log-scrim")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(Color::BLACK.alpha(0.40))
            .a11y_hidden()
            .on_press(|st: &mut AppState| {
                st.close_bot_work_log();
            }),
    );

    el().key("bot-work-log-layer")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(scrim)
        .child(panel)
}

// ---------------------------------------------------------------------------
// Composer
// ---------------------------------------------------------------------------

/// `BotChat.vue` composer: `px-3 pb-3 pt-2 sm:px-4`, a 40px round `+`, and the
/// `rounded-[22px]` pill whose 32px Send and Stop share one slot.
fn composer(s: &AppState, bot: &BotItem, mobile: bool, live: bool) -> El {
    let c = ds::c();
    let draft = &s.bots.composer;
    let can_send = live
        && (!draft.text.trim().is_empty() || !s.composer_files().is_empty())
        && s.attachments_block_send().is_none();
    let observing = live && s.bot_observing();
    let can_attach = live && !observing;
    let can_send = can_send && !observing;
    let working = live && s.bots.is_working(bot);
    // Only the controller stops a turn (`action`: `working && controlling && !canSend`).
    let stop = working && !can_send && s.bot_controlling();
    let placeholder = if live {
        format!("Message {}…", bot.name)
    } else {
        format!("{} is offline", bot.name)
    };

    let mut attach = row()
        .key("bot-attach-btn")
        .role("button")
        .label("Attach file")
        .help("Attach file")
        .focusable(can_attach)
        .w(sz::BTN_LG)
        .h(sz::BTN_LG)
        .radius(r::FULL)
        .center()
        .fill(c.composer_bg)
        .hover_fill(c.muted)
        .press_scale(0.96)
        .opacity(if can_attach { 1.0 } else { 0.5 })
        .child(icon(&icons::PLUS, 20.0).color(c.text_muted));

    if can_attach {
        attach = attach.on_press(|st: &mut AppState, tx: &mut rune::Tx| st.pick_attachments(tx));
    } else {
        attach = attach.disabled(true);
    }
    let action = if stop {
        row()
            .key("bot-stop-btn")
            .role("button")
            .label("Stop")
            .help("Stop current turn")
            .focusable(true)
            .w(sz::BTN_SM)
            .h(sz::BTN_SM)
            .radius(r::FULL)
            .center()
            .fill(c.muted)
            .hover_fill(c.muted_hover)
            .press_scale(0.96)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.interrupt_bot();
            })
            .child(icon(&icons::SQUARE, 12.0).color(c.primary))
    } else {
        let mut send = row()
            .key("bot-send-btn")
            .role("button")
            .label("Send message")
            .focusable(can_send)
            .w(sz::BTN_SM)
            .h(sz::BTN_SM)
            .radius(r::FULL)
            .center()
            .fill(c.primary)
            .opacity(if can_send { 1.0 } else { 0.5 })
            .child(icon(&icons::ARROW_UP, 16.0).color(c.primary_fg));
        if can_send {
            send = send.hover_brightness(0.92).press_scale(0.96).on_press(
                |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.send_bot_message();
                },
            );
        }
        send
    };

    let mut editor = TextArea::new(draft)
        .plain()
        .placeholder(placeholder.clone())
        .label(placeholder)
        .width(None)
        .auto_grow(1, 8);
    editor = editor.on_input_paste(|st: &mut AppState, content, _| {
        st.mcp_intercept_callback_paste(content.text())
    });
    if live {
        editor = editor
            .on_edit(|st: &mut AppState| &mut st.bots.composer)
            .on_submit(|st: &mut AppState, _| st.send_bot_message());
    }
    // `min-h-10 py-2.5 pl-4 pr-2 text-sm leading-5` on a zero-padding kit.
    let editor = editor
        .build(ds::kit::composer_kit())
        .key("bot-composer-input")
        .grow(1.0)
        .min_w(0.0)
        .min_h(40.0)
        .pl(16.0)
        .pr(8.0)
        .py(10.0);

    let field = row()
        .key("bot-composer-card")
        .grow(1.0)
        .min_w(0.0)
        .items_end()
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(r::BOT_COMPOSER)
        .child(editor)
        .child(col().padding(4.0).child(action));

    col()
        .key("bot-composer")
        .w_full()
        .px(if mobile { 12.0 } else { 16.0 })
        .pt(8.0)
        .pb(12.0)
        .fill(c.surface)
        .children(observing.then(|| motion::reveal(control_banner(bot), 0.0)))
        .children((!s.composer_files().is_empty()).then(|| super::composer::attachment_strip(s)))
        .child(
            row()
                .key("bot-composer-wrap")
                .w_full()
                .max_w(sz::CONVERSATION_MAX_W)
                .self_center()
                .gap(8.0)
                .items_end()
                .child(attach)
                .child(field),
        )
        .on_drop_file_handles(|st: &mut AppState, files, _| st.drop_attachments(files))
        .accepts_drag(|st: &AppState, _| st.composer_takes_attachments())
}

// ---------------------------------------------------------------------------
// Ownership, approvals, questions and choice forms (`BotChat.vue`)
// ---------------------------------------------------------------------------

/// `Another tab controls {name}. Take control to answer or send messages.` over the composer
/// (`mb-2 rounded-xl bg-muted/40 px-3 py-1.5 text-xs`), with a `h-6` rounded secondary button.
fn control_banner(bot: &BotItem) -> El {
    let c = ds::c();
    row()
        .key("bot-control-banner")
        .role("status")
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .mb(8.0)
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(r::XL)
        .fill(c.muted.alpha(0.40))
        .child(
            text(format!(
                "Another tab controls {}. Take control to answer or send messages.",
                bot.name
            ))
            .font(ty::caption())
            .color(c.text_muted)
            .grow(1.0)
            .min_w(0.0)
            .wrap(),
        )
        .child(
            row()
                .key("bot-take-control")
                .role("button")
                .label("Take control")
                .focusable(true)
                .h(24.0)
                .px(10.0)
                .radius(r::FULL)
                .center()
                .fill(c.muted)
                .hover_fill(c.muted_hover)
                .press_scale(0.96)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.take_bot_control();
                })
                .child(
                    text("Take control")
                        .font(ty::caption())
                        .color(c.primary)
                        .single_line(),
                ),
        )
}

/// The selected bot's oldest approval, then its questions, then its choice forms.
fn request_cards(s: &AppState, k: &Kit, mobile: bool) -> Vec<El> {
    let Some(control) = s.bot_requests() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(permission) = control.permission() {
        out.push(motion::reveal(permission_card(s, k, control, permission, mobile), 5.0));
    }
    for request in control.questions() {
        out.push(motion::reveal(question_card(s, k, control, request, None, mobile), 5.0));
    }
    for (form, request) in control.choice_forms() {
        out.push(motion::reveal(
            question_card(s, k, control, &request, Some(form), mobile),
            5.0,
        ));
    }
    out
}

/// A request in the bot's bubble shape: `rounded-[18px] rounded-bl-md bg-muted/50 p-4`,
/// `max-w-[88%]`, `mb-3 mt-1`.
fn request_bubble(key: String, mobile: bool) -> El {
    let c = ds::c();
    col()
        .key(key)
        .min_w(0.0)
        .max_w(if mobile {
            BOT_BUBBLE_MAX_W_MOBILE
        } else {
            BOT_BUBBLE_MAX_W
        })
        .mt(4.0)
        .mb(12.0)
        .padding(16.0)
        .corners([r::BOT_BUBBLE, r::BOT_BUBBLE, r::BOT_BUBBLE, r::MD])
        .fill(c.muted.alpha(0.50))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Primary,
    Secondary,
    Ghost,
}

/// A `Button size="sm"` at `h-7 px-2.5` (`max-sm:h-11 max-sm:flex-1` on a phone).
fn card_button(
    key: String,
    label: impl Into<String>,
    tone: Tone,
    disabled: bool,
    mobile: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let label = label.into();
    let (fill, fg) = match tone {
        Tone::Primary => (c.primary, c.primary_fg),
        Tone::Secondary => (c.muted, c.primary),
        Tone::Ghost => (Color::TRANSPARENT, c.primary),
    };
    let mut b = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(!disabled)
        .h(if mobile { 44.0 } else { 28.0 })
        .px(10.0)
        .radius(r::MD)
        .center()
        .fill(fill)
        .child(
            text(label)
                .font(TextStyle::new(12.0, 500.0).lh(16.0))
                .color(fg)
                .single_line(),
        );
    if mobile {
        b = b.grow(1.0).flex_basis(0.0);
    }
    if disabled {
        return b.disabled(true).opacity(0.5);
    }
    b = match tone {
        Tone::Primary => b.hover_brightness(0.92),
        Tone::Secondary => b.hover_fill(c.muted_hover),
        Tone::Ghost => b.hover_fill(c.muted.alpha(0.60)),
    };
    b.press_scale(0.97).on_press(on_press)
}

fn request_block(key: String, body: String, mono: bool, max_h: f32) -> El {
    let c = ds::c();
    col()
        .key(key.clone())
        .w_full()
        .min_w(0.0)
        .max_h(max_h)
        .mt(10.0)
        .px(12.0)
        .py(8.0)
        .radius(r::LG)
        .fill(c.surface.alpha(0.60))
        .scroll(ScrollSpec::default())
        .child(
            text(body)
                .key(format!("{key}-text"))
                .w_full()
                .min_w(0.0)
                .font(if mono { ty::mono_xs() } else { ty::caption() })
                .color(c.primary)
                .wrap()
                .selectable(true),
        )
}

/// `BotChat.vue`'s approval: the action, its detail, command, folder, plan, patch or
/// resources, optional feedback for a denial, then Deny, Always allow and Allow once.
fn permission_card(
    s: &AppState,
    k: &Kit,
    control: &BotControl,
    permission: &Permission,
    mobile: bool,
) -> El {
    let c = ds::c();
    let id = permission.id.clone();
    let count = control.requests.permissions().len();
    let disabled = !s.bot_controlling() || control.is_responding(&id);
    let resources: Vec<&str> = permission
        .resources
        .iter()
        .map(String::as_str)
        .filter(|r| *r != "{}")
        .collect();
    let automation = permission.tool_kind.as_deref() == Some("automation_create");
    let mut card = request_bubble(format!("bot-permission-{id}"), mobile)
        .role("region")
        .label(format!("Permission: {}", permission.action));
    if count > 1 {
        card = card.child(
            text(format!("1 of {count} requests"))
                .font(ty::caption())
                .color(c.text_muted)
                .mb(2.0)
                .single_line(),
        );
    }
    let mut title = row().w_full().min_w(0.0).gap(8.0).center_y();
    if automation {
        title = title.child(icon(&SHIELD_ALERT, 16.0).color(c.warning).a11y_hidden());
    }
    card = card.child(
        title.child(
            text(permission.action.clone())
                .key(format!("bot-permission-action-{id}"))
                .grow(1.0)
                .min_w(0.0)
                .font(TextStyle::new(14.0, 500.0).lh(20.0))
                .color(c.primary)
                .wrap(),
        ),
    );
    if let Some(detail) = permission.detail.as_ref().filter(|d| !d.is_empty()) {
        card = card.child(
            text(detail.clone())
                .w_full()
                .min_w(0.0)
                .mt(if automation { 4.0 } else { 2.0 })
                .font(ty::caption())
                .color(c.text_muted)
                .wrap()
                .selectable(true),
        );
    }
    if automation {
        if !resources.is_empty() {
            card = card.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .mt(10.0)
                    .gap(6.0)
                    .flex_wrap()
                    .children(resources.iter().map(|cap| {
                        text((*cap).to_owned())
                            .px(8.0)
                            .py(2.0)
                            .radius(r::MD)
                            .border(1.0, c.border)
                            .fill(c.surface.alpha(0.60))
                            .font(ty::mono_xs())
                            .color(c.primary)
                            .single_line()
                    })),
            );
        }
        if let Some(command) = permission.command.as_ref() {
            card = card.child(request_block(format!("bot-permission-script-{id}"), command.clone(), true, 192.0));
        }
    } else {
        if let Some(command) = permission.command.as_ref() {
            card = card.child(request_block(format!("bot-permission-command-{id}"), command.clone(), true, 160.0));
        }
        if let Some(cwd) = permission.cwd.as_ref() {
            card = card.child(
                text(format!("in {cwd}"))
                    .w_full()
                    .min_w(0.0)
                    .mt(4.0)
                    .font(ty::mono_xs())
                    .color(c.text_muted)
                    .wrap_anywhere(),
            );
        }
        if let Some(plan) = permission.plan.as_ref() {
            card = card.child(request_block(format!("bot-permission-plan-{id}"), plan.clone(), false, 192.0));
        }
        if let Some(patch) = permission.patch.as_ref() {
            card = card.child(request_block(format!("bot-permission-patch-{id}"), patch.clone(), true, 192.0));
        }
        if !resources.is_empty()
            && permission.command.is_none()
            && permission.patch.is_none()
            && permission.plan.is_none()
        {
            card = card.child(request_block(
                format!("bot-permission-resources-{id}"),
                resources.join(", "),
                true,
                160.0,
            ));
        }
    }
    if permission.feedback == Some(true) {
        let note = control
            .requests
            .reject_notes
            .get(&id)
            .cloned()
            .unwrap_or_default();
        let edit = id.clone();
        card = card.child(
            row()
                .key(format!("bot-permission-feedback-{id}"))
                .w_full()
                .min_w(0.0)
                .mt(8.0)
                .px(10.0)
                .radius(r::LG)
                .fill(c.surface.alpha(0.50))
                .child(
                    TextInput::new(&note)
                        .plain()
                        .placeholder("Tell the bot what to do instead (optional)")
                        .label("Tell the bot what to do instead (optional)")
                        .width(None)
                        .height(28.0)
                        .text_style(ty::caption())
                        .on_edit(move |st: &mut AppState| {
                            st.bots
                                .control
                                .requests
                                .reject_notes
                                .entry(edit.clone())
                                .or_default()
                        })
                        .build(k)
                        .grow(1.0),
                ),
        );
    }
    let reply = |choice: PermissionChoice| {
        let id = id.clone();
        move |st: &mut AppState| st.reply_bot_permission(&id, choice)
    };
    let mut actions = row()
        .key(format!("bot-permission-actions-{id}"))
        .w_full()
        .min_w(0.0)
        .mt(12.0)
        .gap(8.0)
        .center_y();
    if !mobile {
        actions = actions.child(rune::spacer());
    }
    actions = actions.child(card_button(
        format!("bot-permission-deny-{id}"),
        permission.reject_label.clone().unwrap_or_else(|| "Deny".into()),
        Tone::Ghost,
        disabled,
        mobile,
        reply(PermissionChoice::Reject),
    ));
    if permission.always != Some(false) {
        actions = actions.child(card_button(
            format!("bot-permission-always-{id}"),
            permission
                .always_label
                .clone()
                .unwrap_or_else(|| "Always allow".into()),
            Tone::Secondary,
            disabled,
            mobile,
            reply(PermissionChoice::Always),
        ));
    }
    actions = actions.child(card_button(
        format!("bot-permission-once-{id}"),
        permission
            .once_label
            .clone()
            .unwrap_or_else(|| "Allow once".into()),
        Tone::Primary,
        disabled,
        mobile,
        reply(PermissionChoice::Once),
    ));
    card.child(actions)
}

/// `IntegratedQuestionCard` in the bot's bubble: one question at a time with Back and Next,
/// options as radio or checkbox rows, `Something else`, and Send. A choice form adds who
/// asked, its error and Decline.
fn question_card(
    s: &AppState,
    k: &Kit,
    control: &BotControl,
    request: &QuestionRequest,
    form: Option<&FormRequest>,
    mobile: bool,
) -> El {
    let c = ds::c();
    let ui = &control.requests;
    let id = request.id.clone();
    let total = request.questions.len();
    let step = ui.question_step(request);
    let disabled = !s.bot_controlling() || control.is_responding(&id);
    let mut card = request_bubble(format!("bot-question-{id}"), mobile)
        .role("region")
        .label(
            request
                .questions
                .first()
                .map(|q| q.question.clone())
                .unwrap_or_else(|| "Question".into()),
        );
    if let Some(note) = form.and_then(|f| f.detail.clone()).filter(|d| !d.is_empty()) {
        card = card.child(
            text(note)
                .w_full()
                .min_w(0.0)
                .mb(8.0)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    if total > 1 && mobile {
        card = card.child(
            text(format!("Question {} of {total}", step + 1))
                .font(ty::caption())
                .color(c.text_muted)
                .mb(2.0)
                .single_line(),
        );
    } else if total > 1 {
        card = card.child(
            row()
                .key(format!("bot-question-nav-{id}"))
                .role("navigation")
                .label("Questions")
                .w_full()
                .min_w(0.0)
                .ml(-8.0)
                .mb(8.0)
                .gap(4.0)
                .flex_wrap()
                .children(request.questions.iter().enumerate().map(|(index, question)| {
                    let current = index == step;
                    let answered = ui.answered(request, question);
                    let label = question
                        .header
                        .clone()
                        .unwrap_or_else(|| format!("Question {}", index + 1));
                    let go = id.clone();
                    row()
                        .key(format!("bot-question-step-{id}-{index}"))
                        .role("button")
                        .focusable(true)
                        .label(label.clone())
                        .px(8.0)
                        .py(2.0)
                        .gap(6.0)
                        .radius(r::MD)
                        .center_y()
                        .fill(if current { c.muted.alpha(0.60) } else { Color::TRANSPARENT })
                        .hover_fill(c.muted.alpha(0.40))
                        .on_press(move |st: &mut AppState| st.bot_question_go(&go, index))
                        .children(answered.then(|| {
                            icon(&icons::CHECK, 12.0)
                                .color(if current { c.primary } else { c.text_muted })
                                .label("Answered")
                        }))
                        .child(
                            text(label)
                                .font(ty::caption())
                                .color(if current { c.primary } else { c.text_muted })
                                .single_line(),
                        )
                })),
        );
    }
    if let Some(question) = request.questions.get(step) {
        card = card.children(question_body(k, ui, request, question, disabled, mobile));
    }

    let last = step + 1 >= total;
    let unanswered = request
        .questions
        .get(step)
        .is_some_and(|q| !ui.ready(request, q));
    let mut footer = row()
        .key(format!("bot-question-footer-{id}"))
        .w_full()
        .min_w(0.0)
        .mt(12.0)
        .gap(8.0)
        .center_y();
    let error = form.and_then(|f| ui.form_errors.get(&f.id));
    if ui.question_attempted.contains(&id) && unanswered {
        footer = footer.child(
            text("Answer this question to send.")
                .key(format!("bot-question-missing-{id}"))
                .role("alert")
                .grow(1.0)
                .min_w(0.0)
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    } else if let Some(error) = error {
        footer = footer.child(
            text(error.clone())
                .key(format!("bot-form-error-{id}"))
                .role("alert")
                .grow(1.0)
                .min_w(0.0)
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    } else if !mobile {
        footer = footer.child(rune::spacer());
    }
    if form.is_some_and(|f| f.declinable == Some(true)) {
        let decline = id.clone();
        footer = footer.child(card_button(
            format!("bot-form-decline-{id}"),
            "Decline",
            Tone::Ghost,
            disabled,
            mobile,
            move |st: &mut AppState| st.decline_bot_form(&decline),
        ));
    }
    if step > 0 {
        let back = id.clone();
        footer = footer.child(card_button(
            format!("bot-question-back-{id}"),
            "Back",
            Tone::Ghost,
            false,
            mobile,
            move |st: &mut AppState| st.bot_question_go(&back, step - 1),
        ));
    }
    if !last {
        let next = id.clone();
        footer = footer.child(card_button(
            format!("bot-question-next-{id}"),
            "Next",
            Tone::Primary,
            disabled,
            mobile,
            move |st: &mut AppState| st.bot_question_go(&next, step + 1),
        ));
    } else {
        let send = request.clone();
        footer = footer.child(card_button(
            format!("bot-question-send-{id}"),
            if total > 1 { "Send answers" } else { "Send answer" },
            Tone::Primary,
            disabled,
            mobile,
            move |st: &mut AppState| st.send_bot_question(&send),
        ));
    }
    card.child(footer)
}

/// One question: its header (single questions only), the question, `Choose any that apply.`,
/// the option rows and `Something else…`, or a plain answer field without options.
fn question_body(
    k: &Kit,
    ui: &crate::state::conversation::ConversationUiState,
    request: &QuestionRequest,
    question: &Question,
    disabled: bool,
    mobile: bool,
) -> Vec<El> {
    let c = ds::c();
    let key = answer_key(&request.id, &question.key);
    let mut out = Vec::new();
    if let Some(header) = question.header.as_ref().filter(|_| request.questions.len() == 1) {
        out.push(
            text(header.clone())
                .w_full()
                .mb(2.0)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }
    out.push(
        text(question.question.clone())
            .key(format!("bot-question-text-{}-{}", request.id, question.key))
            .w_full()
            .min_w(0.0)
            .font(if mobile { ty::question_mobile() } else { TextStyle::new(14.0, 500.0).lh(20.0) })
            .color(c.primary)
            .wrap(),
    );
    if question.multiple {
        out.push(
            text("Choose any that apply.")
                .w_full()
                .mt(2.0)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    }
    let mut options = col()
        .key(format!("bot-question-options-{}-{}", request.id, question.key))
        .w_full()
        .min_w(0.0)
        .ml(-8.0)
        .mt(8.0)
        .gap(2.0);
    let multiple = question.multiple;
    for option in &question.options {
        let chosen = ui.chosen(&key, &option.label);
        let label = option.label.clone();
        let choose = key.clone();
        options = options.child(
            option_row(
                format!("bot-qopt-{}-{}-{}", request.id, question.key, option.label),
                multiple,
                chosen,
                disabled,
                mobile,
                &option.label,
                move |st: &mut AppState| {
                    st.bots
                        .control
                        .requests
                        .choose_question_option(&choose, &label, multiple);
                },
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(option.label.clone())
                            .font(if mobile { ty::option_mobile() } else { ty::ui_row() })
                            .color(c.primary)
                            .wrap(),
                    )
                    .children(
                        option
                            .description
                            .clone()
                            .map(|d| text(d).font(ty::caption()).color(c.text_muted).wrap()),
                    ),
            ),
        );
    }
    let no_options = question.options.is_empty();
    if question.custom || no_options {
        let draft = ui.drafts.get(&key).cloned().unwrap_or_default();
        let edit = key.clone();
        let change = key.clone();
        let advance = request.clone();
        let input = TextInput::new(&draft)
            .plain()
            .placeholder(if no_options {
                "Type your answer"
            } else {
                "Type your own answer"
            })
            .label(if no_options {
                format!("Answer to {}", question.question)
            } else {
                format!("Your own answer to {}", question.question)
            })
            .width(None)
            .height(if no_options { 32.0 } else { 18.0 })
            .text_style(if no_options { ty::ui_row() } else { ty::caption() });
        let input = if disabled {
            input.build(k).grow(1.0).opacity(0.5)
        } else {
            input
                .on_edit(move |st: &mut AppState| {
                    st.bots.control.requests.drafts.entry(edit.clone()).or_default()
                })
                .on_change(move |st: &mut AppState, _| {
                    let ui = &mut st.bots.control.requests;
                    ui.question_other.insert(change.clone());
                    if !multiple {
                        ui.answers.remove(&change);
                    }
                })
                .on_submit(move |st: &mut AppState, _| st.bot_question_advance(&advance))
                .build(k)
                .grow(1.0)
        };
        if no_options {
            options = options.child(
                row()
                    .key(format!("bot-qcustom-{}-{}", request.id, question.key))
                    .w_full()
                    .px(8.0)
                    .radius(r::LG)
                    .hover_fill(c.muted.alpha(0.40))
                    .child(input),
            );
        } else {
            let checked = ui.other_checked(&key, multiple);
            let toggle = key.clone();
            options = options.child(
                option_row(
                    format!("bot-qother-{}-{}", request.id, question.key),
                    multiple,
                    checked,
                    disabled,
                    mobile,
                    "Something else",
                    move |st: &mut AppState| {
                        st.bots
                            .control
                            .requests
                            .toggle_question_other(&toggle, multiple);
                    },
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(if mobile { "Something else…" } else { "Something else" })
                                .font(if mobile { ty::option_mobile() } else { ty::ui_row() })
                                .color(c.primary)
                                .single_line(),
                        )
                        .child(input),
                ),
            );
        }
    }
    out.push(options);
    out
}

/// An answer row (`rounded-lg px-2 py-1.5 hover:bg-muted/40`, `bg-muted/40` when chosen).
fn option_row(
    key: String,
    multiple: bool,
    chosen: bool,
    disabled: bool,
    mobile: bool,
    label: &str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let row = row()
        .key(key)
        .role(if multiple { "checkbox" } else { "radio" })
        .focusable(!disabled)
        .label(label.to_owned())
        .checked(chosen)
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 48.0 } else { 0.0 })
        .px(8.0)
        .py(if mobile { 12.0 } else { 6.0 })
        .gap(12.0)
        .radius(if mobile { r::XL } else { r::LG })
        .items_start()
        .fill(if chosen { c.muted.alpha(0.40) } else { Color::TRANSPARENT })
        .child(choice_mark(multiple, chosen));
    if disabled {
        return row.disabled(true).opacity(0.6);
    }
    row.hover_fill(c.muted.alpha(0.40)).on_press(on_press)
}

/// `Checkbox.vue` or `RADIO_CLASS`: a filled mark when chosen, a hairline when not.
fn choice_mark(multiple: bool, chosen: bool) -> El {
    let c = ds::c();
    let mark = col()
        .w(16.0)
        .h(16.0)
        .mt(2.0)
        .radius(if multiple { r::BASE } else { r::FULL })
        .center()
        .a11y_hidden();
    match (multiple, chosen) {
        (true, true) => mark
            .fill(c.primary)
            .child(icon(&icons::CHECK, 12.0).color(c.primary_fg)),
        (false, true) => mark
            .fill(c.primary)
            .child(el().w(6.0).h(6.0).radius(r::FULL).fill(c.primary_fg)),
        _ => mark.border(1.0, c.checkbox_border),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::bots::BotMessageChannel;
    use rune::{Env, Mods, Runtime};

    use crate::state::Tab;

    fn msg(id: &str, role: BotMessageRole, at: &str) -> BotMessage {
        let value = serde_json::json!({
            "id": id, "botId": "assistant", "role": role, "channel": "patterm",
            "text": "hi", "metadata": {}, "createdAt": at
        });
        let mut app = AppState::demo();
        app.bots.conversations.clear();
        app.bots_on_server_push(
            "assistant-event",
            serde_json::json!({ "type": "message", "message": value }),
        );
        app.bots.conversations["assistant"][0].clone()
    }

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live_key(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements()
            .into_iter()
            .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("{key} not mounted"));
        let [x, y, w, h] = el.target;
        rt.pointer_move(x + w * 0.5, y + h * 0.5);
        settle(rt);
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        settle(rt);
    }

    fn bots_rt() -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Bots;
        state.bots.selected_bot_id = Some("assistant".into());
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        rt
    }

    #[test]
    fn picker_lists_every_demo_bot() {
        let state = AppState::demo();
        let rows = bot_picker_list(&state);
        assert_eq!(rows.len(), state.bots.bots.len());
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn runs_join_within_five_minutes_and_stamp_after_fifteen() {
        let messages = vec![
            msg("a", BotMessageRole::User, "2026-12-11T09:00:00Z"),
            msg("b", BotMessageRole::User, "2026-12-11T09:02:00Z"),
            msg("c", BotMessageRole::Bot, "2026-12-11T09:03:00Z"),
            msg("d", BotMessageRole::Bot, "2026-12-11T09:10:00Z"),
            msg("e", BotMessageRole::Bot, "2026-12-11T09:40:00Z"),
        ];
        let now = parse_iso("2026-12-11T12:00:00Z").unwrap();
        let rows = feed_rows(&messages, |_| 0, now);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].stamp.as_deref(), Some("Today 09:00"));
        assert!(!rows[0].ends_run && rows[1].joins_above && rows[1].ends_run);
        assert!(!rows[2].joins_above, "the other side starts a new run");
        assert!(!rows[3].joins_above, "seven minutes apart breaks the run");
        assert_eq!(rows[4].stamp.as_deref(), Some("09:40"));
        assert!(!rows[4].joins_above, "a time between rows breaks the run");
    }

    #[test]
    fn voice_markers_never_join_a_run() {
        let mut a = msg("a", BotMessageRole::Event, "2026-12-11T09:00:00Z");
        a.message.channel = BotMessageChannel::Voice;
        let mut b = msg("b", BotMessageRole::Event, "2026-12-11T09:01:00Z");
        b.message.channel = BotMessageChannel::Voice;
        let rows = feed_rows(&[a, b], |_| 0, 0);
        assert!(!rows[1].joins_above);
    }

    #[test]
    fn stamps_name_the_day() {
        let now = parse_iso("2026-12-11T12:00:00Z").unwrap();
        let yesterday = parse_iso("2026-12-10T08:05:00Z").unwrap();
        let older = parse_iso("2026-11-02T23:59:00Z").unwrap();
        assert_eq!(stamp_label(yesterday, |_| 0, now, true), "Yesterday 08:05");
        assert_eq!(stamp_label(older, |_| 0, now, true), "2 Nov 23:59");
    }

    #[test]
    fn feed_draws_discord_voice_retry_and_presence() {
        let rt = bots_rt();
        assert!(live_key(&rt, "bot-voice-bot-a0"), "voice call pill");
        assert!(
            live_key(&rt, "bot-channel-bot-a4"),
            "Discord under the run's last bubble"
        );
        assert!(
            live_key(&rt, "bot-channel-bot-a3"),
            "the user's Discord message is labelled"
        );
        assert!(
            !live_key(&rt, "bot-channel-bot-a2"),
            "Patterm messages carry no label"
        );
        assert!(
            live_key(&rt, "bot-retry-demo-failed-1"),
            "failed send keeps Retry"
        );
        assert!(live_key(&rt, "bot-working"), "presence shows the dots");
        assert!(!live_key(&rt, "bot-load-older"), "nothing older to load");
        assert!(
            !rt.elements()
                .into_iter()
                .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("bot-grp-"))),
            "tools stay out of the chat"
        );
    }

    #[test]
    fn background_work_shows_no_dots() {
        let mut rt = bots_rt();
        rt.update(|s, _| {
            s.bots.presences.clear();
        });
        settle(&mut rt);
        assert!(!live_key(&rt, "bot-working"));
    }

    #[test]
    fn load_older_shows_while_the_server_has_more() {
        let mut rt = bots_rt();
        rt.update(|s, _| {
            let page = s.bots.pages.get_mut("assistant").unwrap();
            page.has_more = true;
            page.next_before = Some("cursor".into());
        });
        settle(&mut rt);
        assert!(live_key(&rt, "bot-load-older"));
    }

    #[test]
    fn voice_button_opens_the_call_pane_and_end_returns_to_chat() {
        let mut rt = bots_rt();
        assert!(
            !live_key(&rt, "bot-voice-toggle"),
            "no relay availability yet"
        );
        rt.update(|s, _| {
            s.conn = ConnState::Live;
            s.bots.voice_available.insert("assistant".into(), true);
        });
        settle(&mut rt);
        assert!(live_key(&rt, "bot-voice-toggle"));

        click(&mut rt, "bot-voice-toggle");
        assert!(live_key(&rt, "bot-voice-pane"));
        assert!(live_key(&rt, "bot-voice-status"));
        assert_eq!(
            rt.state.bots.voice.as_ref().unwrap().status,
            VoiceStatus::Failed,
            "native voice start says it needs a browser"
        );
        assert!(live_key(&rt, "bot-voice-failure"));
        assert!(live_key(&rt, "bot-voice-retry"));
        assert!(
            !rt.elements()
                .into_iter()
                .any(|e| e.key.as_deref() == Some("bot-composer-input")),
            "the call pane replaces the chat"
        );

        click(&mut rt, "bot-voice-end");
        assert!(!live_key(&rt, "bot-voice-pane"));
        assert!(rt.state.bots.voice.is_none());
        assert!(live_key(&rt, "bot-composer-input"), "chat returns");
    }

    #[test]
    fn mcp_callback_paste_does_not_enter_the_bot_composer() {
        let mut rt = bots_rt();
        rt.update(|s, _| {
            s.conn = ConnState::Live;
            s.settings.host.select(None);
            s.bots.composer = rune::TextEdit::new("");
        });
        settle(&mut rt);
        click(&mut rt, "bot-composer-input");
        let callback = "http://localhost:43210/callback?code=bot-secret&state=state-1";
        rt.paste_content(rune::ClipboardContent::new(callback));
        settle(&mut rt);
        assert_eq!(rt.state.bots.composer.text, "");
        assert_eq!(rt.state.settings.mcp.pending_callback_pastes.len(), 1);
        rt.paste("ordinary bot paste");
        settle(&mut rt);
        assert_eq!(rt.state.bots.composer.text, "ordinary bot paste");
    }

    #[test]
    fn phone_bot_actions_menu_opens_as_a_bottom_sheet() {
        let mut state = AppState::demo();
        state.tab = Tab::Bots;
        state.mobile_screen = crate::state::MobileScreen::Detail;
        state.shell.mobile_section = crate::state::shell::MobileSection::Bots;
        state.bots.selected_bot_id = Some("assistant".into());
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        click(&mut rt, "bot-menu-trigger");
        let sheet = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-menu-sheet") && !e.exiting)
            .expect("bot actions sheet on phone");
        let [x, y, w, h] = sheet.target;
        assert!(
            x >= -0.5 && x + w <= 390.5 && y >= -0.5 && y + h <= 844.5,
            "bot menu sheet stays in viewport: {:?}",
            sheet.target
        );
        assert!(!live_key(&rt, "bot-menu-content"), "no anchored menu on a phone");
        assert!(live_key(&rt, "bot-menu-focus") && live_key(&rt, "bot-menu-work-log"));
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(!rt.state.bots.menu_open && !live_key(&rt, "bot-menu-sheet"));
        click(&mut rt, "bot-menu-trigger");
        click(&mut rt, "bot-menu-work-log");
        assert!(rt.state.bots.work_log_open && !rt.state.bots.menu_open);
        assert!(!live_key(&rt, "bot-menu-sheet"));

        let desktop = bots_rt();
        let mut desktop = desktop;
        click(&mut desktop, "bot-menu-trigger");
        assert!(live_key(&desktop, "bot-menu-content"));
        assert!(!live_key(&desktop, "bot-menu-sheet"));
    }

    #[test]
    fn work_log_drawer_opens_from_the_menu_and_escape_closes_it() {
        let mut rt = bots_rt();
        assert!(!live_key(&rt, "bot-work-log"));
        click(&mut rt, "bot-menu-trigger");
        click(&mut rt, "bot-menu-work-log");
        assert!(rt.state.bots.work_log_open);
        assert!(live_key(&rt, "bot-work-log"));
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("bot-grp-"))),
            "the Work log groups the bot's tools"
        );
        click(&mut rt, "bot-work-log-close");
        assert!(!rt.state.bots.work_log_open, "Close closes it");

        rt.update(|s, _| s.open_bot_work_log());
        settle(&mut rt);
        // A click inside the drawer gives it focus; Escape then closes it.
        click(&mut rt, "bot-work-log-header");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut rt);
        assert!(!rt.state.bots.work_log_open);
        assert!(!live_key(&rt, "bot-work-log"));
    }

    #[test]
    fn requests_answer_in_the_chat_and_an_observer_is_offered_take_control() {
        let snapshot: patterm_protocol::conversation::Snapshot = serde_json::from_value(serde_json::json!({
            "revision": 1, "status": "permission", "messages": [], "tasks": [], "queue": [],
            "controls": { "selectors": [], "commands": [] },
            "permissions": [{ "id": "perm", "action": "Run fixture.sh", "resources": [], "always": false }],
            "questions": [{ "id": "q1", "questions": [{
                "key": "k", "question": "Which one?", "multiple": false, "custom": false,
                "options": [{ "label": "A" }]
            }] }],
            "forms": [
                { "id": "choice", "title": "Colour", "fields": [{ "key": "c", "type": "string",
                  "required": true, "custom": false, "when": [], "options": [{ "value": "r", "label": "Red" }] }] },
                { "id": "typed", "title": "Port", "fields": [{ "key": "p", "type": "integer",
                  "required": true, "custom": false, "when": [], "options": [] }] }
            ]
        }))
        .expect("snapshot");
        // Scroll the chat until `key` sits inside it and nothing covers it, then tap it, as a
        // user at this window size must.
        fn tap_in_view(rt: &mut Runtime<AppState>, key: &str, size: &str) {
            let find = |rt: &Runtime<AppState>, key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            };
            // `rect` is where it's drawn in the window, scroll included; `target` is the
            // unscrolled layout box, which a wheel never moves.
            for _ in 0..120 {
                let feed = find(rt, "bot-transcript-scroll").expect("feed").rect;
                let el = find(rt, key).unwrap_or_else(|| panic!("{size}: {key} not mounted"));
                let [x, y, w, h] = el.rect;
                let (top, bottom) = (feed[1], feed[1] + feed[3]);
                if y >= top && y + h <= bottom {
                    let (px, py) = (x + w * 0.5, y + h * 0.5);
                    // Press hit-testing, as a real tap: passive layers such as the workspace
                    // card's hairline don't count, another live target on top would. A
                    // disabled target takes no input, so there is nothing to check.
                    if !el.disabled {
                        let hit = rt
                            .element_at_with(px, py, rune::Pick::new().interactive(true))
                            .unwrap_or_else(|| panic!("{size}: nothing takes a tap at {key}"));
                        assert!(
                            hit.path().starts_with(el.path.as_str()),
                            "{size}: {key} is covered by {:?}",
                            hit.key()
                        );
                    }
                    rt.pointer_move(px, py);
                    settle(rt);
                    rt.pointer_down(px, py);
                    rt.pointer_up(px, py);
                    settle(rt);
                    return;
                }
                // A positive wheel delta scrolls back toward earlier rows.
                let dy = if y < top { 40.0 } else { -40.0 };
                rt.wheel(feed[0] + feed[2] * 0.5, top + feed[3] * 0.5, dy);
                settle(rt);
            }
            panic!("{size}: {key} can't be scrolled into view");
        }

        // Every card is reachable and answerable at a desktop window and a 390×844 phone,
        // with the demo chat's history above them.
        for (size, (w, h), mobile) in [("desktop", (1280.0, 800.0), false), ("phone", (390.0, 844.0), true)] {
            let mut state = AppState::demo();
            state.tab = Tab::Bots;
            state.bots.selected_bot_id = Some("assistant".into());
            state.bots.picker_open = false;
            if mobile {
                state.shell.mobile_section = crate::state::shell::MobileSection::Bots;
            }
            state.bots.control.requests.snapshot = Some(snapshot.clone());
            let mut rt = Runtime::new(state, crate::views::view, (w, h), Env::new(true, 1.0));
            rt.set_wheel_glide(false);
            settle(&mut rt);
            assert!(live_key(&rt, "bot-permission-perm"), "{size}");
            assert!(live_key(&rt, "bot-permission-once-perm"), "{size}");
            assert!(!live_key(&rt, "bot-permission-always-perm"), "{size}: no rule offered");
            assert!(live_key(&rt, "bot-question-q1"), "{size}");
            assert!(live_key(&rt, "bot-question-choice"), "{size}: a choice form reads as a question");
            assert!(!live_key(&rt, "bot-question-typed"), "{size}: a typed form stays out");
            assert!(!live_key(&rt, "bot-control-banner"), "{size}");

            tap_in_view(&mut rt, "bot-permission-deny-perm", size);
            assert!(!live_key(&rt, "bot-permission-perm"), "{size}: denied offline");
            tap_in_view(&mut rt, "bot-qopt-q1-k-A", size);
            tap_in_view(&mut rt, "bot-question-send-q1", size);
            assert!(!live_key(&rt, "bot-question-q1"), "{size}: question answered");
            tap_in_view(&mut rt, "bot-qopt-choice-c-Red", size);
            tap_in_view(&mut rt, "bot-question-send-choice", size);
            assert!(!live_key(&rt, "bot-question-choice"), "{size}: form submitted");
        }

        // An observer at a desktop window sees Take control and can't answer or stop.
        let mut state = AppState::demo();
        state.tab = Tab::Bots;
        state.bots.selected_bot_id = Some("assistant".into());
        state.bots.control.requests.snapshot = Some(snapshot);
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.set_wheel_glide(false);
        rt.update(|s, _| {
            s.conn = ConnState::Live;
            let bot = s.bots.bots.iter_mut().find(|b| b.id == "assistant").unwrap();
            bot.process_id = Some("proc_bot".into());
            bot.enabled = true;
            bot.activity = "working".into();
            s.bots.control.process_id = Some("proc_bot".into());
            s.bots.control.controlling = false;
        });
        settle(&mut rt);
        assert!(live_key(&rt, "bot-control-banner"));
        assert!(live_key(&rt, "bot-take-control"));
        assert!(!live_key(&rt, "bot-stop-btn"), "only the controller stops a turn");
        tap_in_view(&mut rt, "bot-qopt-q1-k-A", "observer");
        tap_in_view(&mut rt, "bot-permission-deny-perm", "observer");
        assert!(
            !rt.state.bots.control.requests.chosen("q1:k", "A"),
            "an observer can't answer"
        );
        assert!(live_key(&rt, "bot-permission-perm"), "nor deny");
        rt.update(|s, _| s.bots_on_control_change("proc_bot", true));
        settle(&mut rt);
        assert!(!live_key(&rt, "bot-control-banner"));
        assert!(live_key(&rt, "bot-stop-btn"));
    }
}
