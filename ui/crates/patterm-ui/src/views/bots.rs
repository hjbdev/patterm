//! Bots & Assistant chat (`BotPage.vue` + `BotChat.vue` + `BotAvatar.vue`).
//!
//! On desktop the bot list lives in the sidebar's Bots mode, so the workspace card is the
//! chat alone: a header lined up with the conversation (`max-w-[50rem]`), a quiet messenger
//! feed of grey bubbles grouped into runs with times between them, and a pill composer. A
//! phone keeps a picker the Bots tab can open; [`bot_picker_list`] is shared with its sheet.

use patterm_protocol::bots::BotAvatarKind;
use patterm_protocol::conversation::{MessageKind, Role};
use patterm_protocol::harnesses::{FaceColor, FaceEyes, FaceMouth, FaceShape, ProfileLook};
use patterm_protocol::status_labels::StatusLabelColor;
use rune::{Color, Cx, El, GrowthSpec, LoopSpec, ScrollSpec, TextStyle, col, el, icon, row, text};
use rune_kit::{Kit, Loader, Markdown, MarkdownStyle, Placement, Popover, TextArea, glyphs};

use crate::ds::{self, r, sz, ty};
use crate::state::bots::{BotMessage, SendState};
use crate::state::routines::{local_offset_secs, now_secs, parse_iso};
use crate::state::{AppState, BotItem, ConnState};
use crate::theme::{self, icons};

/// `RUN_GAP` in `botChat.ts`: same sender within five minutes joins the run above.
const RUN_GAP_SECS: i64 = 5 * 60;
/// `STAMP_GAP`: a time sits between messages more than fifteen minutes apart.
const STAMP_GAP_SECS: i64 = 15 * 60;
/// `BotPage.vue` header avatar, `BotList` rows, and the empty state.
const HEADER_AVATAR: f32 = 28.0;
const ROW_AVATAR: f32 = 24.0;
const EMPTY_AVATAR: f32 = 72.0;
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

pub fn view(s: &AppState, k: &Kit, _cx: &mut Cx<AppState>, mobile: bool) -> El {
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
        .child(body)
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
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.select_bot(&id);
        })
        .child(bot_avatar(s, bot, ROW_AVATAR, working && !selected))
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
/// while it replies, a `?` badge when it needs you, and dimmed once it has exited.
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
        // A picture is a data URL the canvas can't draw yet; the face it keeps stands in.
        Some(a) => face_avatar(&a.look, size),
        None if bot.assistant => mark_avatar(size),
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

/// The face's body colour, eye colour and whether its features are light (`facePalette`),
/// resolved through the design system's face palette.
fn face_colors(color: FaceColor) -> (Color, Color) {
    let c = ds::c();
    let hue = match color {
        FaceColor::White => return (c.primary, c.surface),
        FaceColor::Graphite => {
            return (
                ds::status_label_palette(StatusLabelColor::Graphite).dot,
                c.primary,
            );
        }
        FaceColor::Red => StatusLabelColor::Red,
        FaceColor::Orange => StatusLabelColor::Orange,
        FaceColor::Amber => StatusLabelColor::Amber,
        FaceColor::Yellow => StatusLabelColor::Yellow,
        FaceColor::Lime => StatusLabelColor::Lime,
        FaceColor::Green => StatusLabelColor::Green,
        FaceColor::Teal => StatusLabelColor::Teal,
        FaceColor::Cyan => StatusLabelColor::Cyan,
        FaceColor::Sky => StatusLabelColor::Sky,
        FaceColor::Blue => StatusLabelColor::Blue,
        FaceColor::Indigo => StatusLabelColor::Indigo,
        FaceColor::Violet => StatusLabelColor::Violet,
        FaceColor::Purple => StatusLabelColor::Purple,
        FaceColor::Pink => StatusLabelColor::Pink,
    };
    (ds::status_label_palette(hue).dot, c.surface)
}

/// `ProfileFace.vue` drawn from the look's parts in its 24-unit box: the head's shape and
/// colour, two eyes at the shape's eye line and a small mouth.
fn face_avatar(look: &ProfileLook, size: f32) -> El {
    let u = size / 24.0;
    let (fill, ink) = face_colors(look.color);
    // (x, y, w, h, radius) of the head and the shape's eye line and eye spacing (`SHAPES`).
    let (head, eye_y, dx) = match look.shape {
        FaceShape::Circle | FaceShape::Egg | FaceShape::Blob => {
            ((2.0, 2.0, 20.0, 20.0, 10.0), 11.6, 3.6)
        }
        FaceShape::Squircle => ((2.5, 2.5, 19.0, 19.0, 6.5), 11.6, 3.6),
        FaceShape::Pill => ((1.5, 5.0, 21.0, 14.0, 7.0), 11.4, 4.4),
        FaceShape::Tall => ((4.5, 2.0, 15.0, 20.0, 7.5), 10.4, 3.3),
        FaceShape::Ghost => ((4.0, 3.0, 16.0, 18.0, 7.0), 10.8, 3.4),
        FaceShape::Hex => ((3.4, 3.2, 17.2, 17.6, 4.0), 11.6, 3.5),
        FaceShape::Drop => ((4.0, 5.0, 16.0, 17.0, 8.0), 13.8, 3.2),
    };
    let (hx, hy, hw, hh, hr) = head;

    let mut face = col().w(size).h(size).child(
        el().absolute(hx * u, hy * u)
            .w(hw * u)
            .h(hh * u)
            .radius(hr * u)
            .fill(fill),
    );

    let eye = |cx: f32, w: f32, h: f32| {
        el().absolute((cx - w / 2.0) * u, (eye_y - h / 2.0) * u)
            .w(w * u)
            .h(h * u)
            .radius(r::FULL)
            .fill(ink)
    };
    face = match look.eyes {
        FaceEyes::Cyclops => face.child(eye(12.0, 3.4, 3.4)),
        FaceEyes::Visor | FaceEyes::Shades | FaceEyes::Glasses => {
            face.child(eye(12.0, dx * 2.0 + 3.0, 2.4))
        }
        FaceEyes::Line | FaceEyes::Sleepy | FaceEyes::Happy => face
            .child(eye(12.0 - dx, 2.6, 0.9))
            .child(eye(12.0 + dx, 2.6, 0.9)),
        FaceEyes::Wink => face
            .child(eye(12.0 - dx, 2.6, 0.9))
            .child(eye(12.0 + dx, 2.2, 2.2)),
        FaceEyes::Wide => face
            .child(eye(12.0 - dx, 2.8, 2.8))
            .child(eye(12.0 + dx, 2.8, 2.8)),
        _ => face
            .child(eye(12.0 - dx, 2.2, 2.2))
            .child(eye(12.0 + dx, 2.2, 2.2)),
    };
    let mouth_w = match look.mouth {
        FaceMouth::None => 0.0,
        FaceMouth::Flat | FaceMouth::Cat => 2.4,
        FaceMouth::Open | FaceMouth::Grin => 3.6,
        _ => 3.0,
    };
    if mouth_w > 0.0 {
        let mouth_h = if matches!(look.mouth, FaceMouth::Open) {
            1.8
        } else {
            0.9
        };
        face = face.child(
            el().absolute((12.0 - mouth_w / 2.0) * u, (eye_y + 3.4) * u)
                .w(mouth_w * u)
                .h(mouth_h * u)
                .radius(r::FULL)
                .fill(ink),
        );
    }
    face.a11y_hidden()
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
    if !live {
        pane = pane.child(stopped_bar(s, bot));
    }
    pane.child(feed(s, k, bot, mobile, live))
        .child(composer(s, bot, mobile, live))
}

/// `BotPage.vue` header: `pb-3 pt-4`, a `max-w-[50rem] gap-3 px-4` row with the 28px avatar,
/// `text-sm font-medium` name, `text-xs` muted purview, chips, then the `⋯` menu.
fn header(s: &AppState, k: &Kit, bot: &BotItem, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let working = s.bots.is_working(bot);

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
        .child(bot_avatar(s, bot, HEADER_AVATAR, working))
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
        .child(actions_menu(s, k, bot, layer));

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
    row()
        .key("bot-waiting-helper")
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
        .on_press_tx(|st: &mut AppState, tx| {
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
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.show_bot_picker();
        })
        .child(icon(&icons::ARROW_LEFT, 18.0).color(c.text_soft))
}

/// The `⋯` (`h-8 w-8 rounded-tab`) bot actions menu (`DropdownMenuContent w-48`).
fn actions_menu(s: &AppState, k: &Kit, bot: &BotItem, layer: &mut Vec<El>) -> El {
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
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.toggle_bot_menu();
        })
        .child(icon(&icons::MORE, 16.0).color(c.text_muted));

    let item = |key: &'static str, label: String, enabled: bool| {
        row()
            .key(key)
            .role("menuitem")
            .label(label.clone())
            .focusable(enabled)
            .w_full()
            .h(sz::BTN_SM)
            .px(8.0)
            .gap(8.0)
            .radius(r::SM)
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
            )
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
    let mut body = col().key("bot-menu-body").w_full().gap(1.0);
    if focus_allowed {
        body = body
            .child(
                item("bot-menu-focus", "Focus mode".into(), true)
                    .role("menuitemcheckbox")
                    .checked(focus_on)
                    .children(focus_on.then(|| icon(&icons::CHECK, 16.0).color(c.text_muted)))
                    .on_press_tx(|st: &mut AppState, tx| {
                        tx.instant();
                        st.toggle_bot_focus();
                    }),
            )
            .child(separator("bot-menu-sep-focus"));
    }
    let mut restart = item("bot-menu-restart", "Restart".into(), !busy);
    let mut fresh = item("bot-menu-new", "New conversation".into(), !busy);
    if !busy {
        restart = restart.on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.restart_bot(false);
        });
        fresh = fresh.on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.restart_bot(true);
        });
    }
    body = body
        .child(restart)
        .child(fresh)
        .child(separator("bot-menu-sep"))
        .child(
            item("bot-menu-context", "Session context".into(), true).on_press_tx(
                |st: &mut AppState, tx| {
                    tx.instant();
                    st.open_bot_context();
                },
            ),
        );
    // A paired host's bot is set up and pinned on that host.
    if bot.host.is_none() {
        body = body
            .child(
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
                .on_press_tx(|st: &mut AppState, tx| {
                    tx.instant();
                    st.toggle_selected_bot_pinned();
                }),
            )
            .child(
                item("bot-menu-settings", "Bot settings".into(), true).on_press_tx(
                    |st: &mut AppState, tx| {
                        tx.instant();
                        st.open_bot_settings();
                    },
                ),
            );
    }

    Popover::new("bot-menu")
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomEnd)
        .gutter(4.0)
        .width(192.0)
        .padding(4.0)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .label("Bot actions")
        .child(body)
        .on_close(|st: &mut AppState| st.bots.menu_open = false)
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
            .on_press_tx(|st: &mut AppState, tx| {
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
                .on_press_tx(|st: &mut AppState, tx| {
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

/// One feed row: a chat message with its place in its run (`botChat.ts` `chatRows`).
#[derive(Clone, Debug, PartialEq)]
struct FeedRow {
    index: usize,
    stamp: Option<String>,
    joins_above: bool,
    ends_run: bool,
}

/// The messages the chat shows: what each side said, not the bot's background work.
fn is_chat_message(m: &BotMessage) -> bool {
    matches!(m.row.role, Role::User | Role::Assistant)
        && m.row.kind == MessageKind::Text
        && (!m.row.text.trim().is_empty() || m.row.streaming)
}

/// `chatRows`: a time between messages more than fifteen minutes apart or on a new day, and
/// bubbles from one side within five minutes joined into a run. A row without a time (an
/// optimistic send) joins the row above it.
fn feed_rows(messages: &[BotMessage], offset: i64, now: i64) -> Vec<FeedRow> {
    let mut rows: Vec<FeedRow> = Vec::new();
    let mut previous: Option<(Role, Option<i64>)> = None;
    let mut previous_day: Option<i64> = None;
    for (index, m) in messages.iter().enumerate() {
        if !is_chat_message(m) {
            continue;
        }
        let at = m.row.created_at.as_deref().and_then(parse_iso);
        let day = at.map(|t| (t + offset).div_euclid(86_400));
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
            && previous.is_some_and(|p| p.0 == m.row.role)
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
        previous = Some((m.row.role, at.or(previous.and_then(|p| p.1))));
    }
    rows
}

/// `formatTime` (`HH:MM`), led by `Today`/`Yesterday`/the date on a new day.
fn stamp_label(at: i64, offset: i64, now: i64, new_day: bool) -> String {
    let local = at + offset;
    let mins = local.rem_euclid(86_400) / 60;
    let time = format!("{:02}:{:02}", mins / 60, mins % 60);
    if !new_day {
        return time;
    }
    let day = local.div_euclid(86_400);
    let today = (now + offset).div_euclid(86_400);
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

/// `BotChat.vue` feed: `px-3 py-4 sm:px-4`, a centred `max-w-[50rem]` column of runs.
fn feed(s: &AppState, k: &Kit, bot: &BotItem, mobile: bool, live: bool) -> El {
    let md_style = theme::patterm_markdown_style(k);
    let messages = s.bots.messages();
    let working = live && s.bots.is_working(bot);
    let rows = feed_rows(messages, local_offset_secs(), now_secs());

    let mut column = col()
        .key("bot-transcript-col")
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .animated_changes()
        .growth(GrowthSpec::default());

    if rows.is_empty() && !working {
        column = column.child(empty_feed(s, bot));
    } else {
        column = column.children(
            rows.iter()
                .map(|row| feed_row(&messages[row.index], row, &md_style, mobile)),
        );
    }
    if working {
        column = column.child(working_indicator());
    }

    col()
        .key("bot-transcript-scroll")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::stick_bottom())
        .child(
            col()
                .w_full()
                .px(if mobile { 12.0 } else { 16.0 })
                .py(16.0)
                .child(column),
        )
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

fn feed_row(m: &BotMessage, row_info: &FeedRow, md: &MarkdownStyle, mobile: bool) -> El {
    let c = ds::c();
    let user = m.row.role == Role::User;
    let failed = m.send == SendState::Failed;
    let small = r::MD;
    let big = r::BOT_BUBBLE;

    let bubble = if user {
        col()
            .key(format!("bot-bubble-{}", m.row.id))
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
            .opacity(if failed { 0.60 } else { 1.0 })
            .child(
                text(m.row.text.clone())
                    .font(bubble_text())
                    .color(c.primary)
                    .wrap_anywhere()
                    .selectable(true),
            )
    } else {
        col()
            .key(format!("bot-bubble-{}", m.row.id))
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
                Markdown::new(&m.row.text)
                    .streaming(m.row.streaming)
                    .selectable(true)
                    .scroll_wide(true)
                    .wrap_anywhere(true)
                    .render(md),
            )
    };

    let mut side = col().w_full().min_w(0.0).child(bubble);
    side = if user {
        side.items_end()
    } else {
        side.items_start()
    };
    if failed && user {
        let id = m.row.id.clone();
        side = side.child(
            row()
                .key(format!("bot-send-failed-{}", m.row.id))
                .role("alert")
                .help(m.error.clone().unwrap_or_default())
                .pt(4.0)
                .pr(4.0)
                .gap(6.0)
                .center_y()
                .child(
                    text("Not sent")
                        .font(stamp_text())
                        .color(c.danger)
                        .single_line(),
                )
                .child(
                    row()
                        .key(format!("bot-retry-{}", m.row.id))
                        .role("button")
                        .label("Retry")
                        .focusable(true)
                        .px(6.0)
                        .py(2.0)
                        .radius(r::MD)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(c.muted)
                        .press_scale(0.96)
                        .on_press_tx(move |st: &mut AppState, tx| {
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
        );
    }

    col()
        .key(format!("bot-row-{}", m.row.id))
        .w_full()
        .min_w(0.0)
        // `mb-3` closes a run; `mb-0.5` keeps a run's bubbles tight.
        .pb(if row_info.ends_run { 12.0 } else { 2.0 })
        .children(row_info.stamp.clone().map(|label| {
            row()
                .key(format!("bot-stamp-{}", m.row.id))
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

/// `bot-chat-dots`: three 6px dots in a `h-9` bot bubble, then `Thinking` in 11px.
fn working_indicator() -> El {
    let c = ds::c();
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
        .label("Thinking")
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
            text("Thinking")
                .font(stamp_text())
                .color(c.text_muted)
                .pl(8.0)
                .single_line(),
        )
}

// ---------------------------------------------------------------------------
// Composer
// ---------------------------------------------------------------------------

/// `BotChat.vue` composer: `px-3 pb-3 pt-2 sm:px-4`, a 40px round `+`, and the
/// `rounded-[22px]` pill whose 32px Send and Stop share one slot.
fn composer(s: &AppState, bot: &BotItem, mobile: bool, live: bool) -> El {
    let c = ds::c();
    let draft = &s.bots.composer;
    let can_send = live && !draft.text.trim().is_empty();
    let working = live && s.bots.is_working(bot);
    let stop = working && !can_send;
    let placeholder = if live {
        format!("Message {}…", bot.name)
    } else {
        format!("{} is offline", bot.name)
    };

    let attach = row()
        .key("bot-attach-btn")
        .role("button")
        .label("Attach file")
        .help("Attach file")
        .focusable(live)
        .w(sz::BTN_LG)
        .h(sz::BTN_LG)
        .radius(r::FULL)
        .center()
        .fill(c.composer_bg)
        .hover_fill(c.muted)
        .press_scale(0.96)
        .opacity(if live { 1.0 } else { 0.5 })
        .child(icon(&icons::PLUS, 20.0).color(c.text_muted));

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
            .on_press_tx(|st: &mut AppState, tx| {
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
            send = send.hover_brightness(0.92).press_scale(0.96).on_press_tx(
                |st: &mut AppState, tx| {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ChatRow;

    fn msg(id: &str, role: Role, at: Option<&str>) -> BotMessage {
        BotMessage {
            row: ChatRow {
                id: id.into(),
                role,
                kind: MessageKind::Text,
                text: "hi".into(),
                created_at: at.map(str::to_owned),
                ..ChatRow::default()
            },
            send: SendState::Sent,
            error: None,
        }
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
            msg("a", Role::User, Some("2026-12-11T09:00:00Z")),
            msg("b", Role::User, Some("2026-12-11T09:02:00Z")),
            msg("c", Role::Assistant, Some("2026-12-11T09:03:00Z")),
            msg("d", Role::Assistant, Some("2026-12-11T09:10:00Z")),
            msg("e", Role::Assistant, Some("2026-12-11T09:40:00Z")),
        ];
        let now = parse_iso("2026-12-11T12:00:00Z").unwrap();
        let rows = feed_rows(&messages, 0, now);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].stamp.as_deref(), Some("Today 09:00"));
        assert!(!rows[0].ends_run && rows[1].joins_above && rows[1].ends_run);
        assert!(!rows[2].joins_above, "the other side starts a new run");
        assert!(!rows[3].joins_above, "seven minutes apart breaks the run");
        assert_eq!(rows[4].stamp.as_deref(), Some("09:40"));
        assert!(!rows[4].joins_above, "a time between rows breaks the run");
    }

    #[test]
    fn untimed_rows_join_and_background_work_is_hidden() {
        let mut tool = msg("t", Role::Assistant, None);
        tool.row.kind = MessageKind::Tool;
        let messages = vec![
            msg("a", Role::Assistant, None),
            tool,
            msg("b", Role::Assistant, None),
        ];
        let rows = feed_rows(&messages, 0, 0);
        assert_eq!(rows.iter().map(|r| r.index).collect::<Vec<_>>(), vec![0, 2]);
        assert!(rows[1].joins_above && rows[0].stamp.is_none());
    }

    #[test]
    fn stamps_name_the_day() {
        let now = parse_iso("2026-12-11T12:00:00Z").unwrap();
        let yesterday = parse_iso("2026-12-10T08:05:00Z").unwrap();
        let older = parse_iso("2026-11-02T23:59:00Z").unwrap();
        assert_eq!(stamp_label(yesterday, 0, now, true), "Yesterday 08:05");
        assert_eq!(stamp_label(older, 0, now, true), "2 Nov 23:59");
    }

    #[test]
    fn every_face_colour_resolves_through_the_palette() {
        let colours = [
            FaceColor::Red,
            FaceColor::Teal,
            FaceColor::Violet,
            FaceColor::White,
            FaceColor::Graphite,
        ];
        for colour in colours {
            let (body, eyes) = face_colors(colour);
            assert!(body.a > 0.99 && eyes.a > 0.99);
            assert_ne!(body, eyes);
        }
    }
}
