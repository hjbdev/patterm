//! Streaming agent conversation view styled after Patterm's Vue transcript & floating composer.

use patterm_protocol::context::{ScratchpadStatus, TodoStatus};
use patterm_protocol::conversation::{QueueDelivery, QueuedMessage};
use rune::{
    Color, Cx, El, GrowthSpec, Icon, Key, KeyEvent, ScrollSpec, SurfaceFit, TextStyle, col, el,
    icon, row, spacer, text,
};
use rune_kit::zoom_pan::ZoomPanGeom;
use rune_kit::{Kit, Placement, TextInput};

use crate::components;
use crate::components::chips::context_chip_state;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::images::{MediaStatus, conversation_media};
use crate::state::palette::{AddStep, ContextPopover};
use crate::state::shell::MobileSection;
use crate::state::tiling::PinKind;
use crate::state::{AppState, SessionEntry};
use crate::views::composer;
use crate::views::context_sidebar as ctx;
use crate::views::conversation_cards;
use crate::views::message_text;
use crate::views::transcript::{
    self, SendDelivery, TRANSCRIPT_SCROLL, TranscriptHooks, TranscriptItem,
};

/// Height a transcript row counts for until it's first laid out.
const ROW_ESTIMATE: f32 = 80.0;

/// `ConversationTranscript.vue`'s `px-4` on the reading column.
const TRANSCRIPT_GUTTER: f32 = 16.0;

/// How a prompt the agent's own queue lists stands (`integratedComposer.ts`
/// `outgoingTranscript`).
fn queued_delivery(s: &AppState, item: &QueuedMessage) -> SendDelivery<'static> {
    let can_change = s.can_change_queued(&item.id);
    if item.delivery == QueueDelivery::Undelivered {
        SendDelivery::Undelivered {
            files: item.files > 0,
            can_resend: s.can_resend_queued(&item.id),
            can_dismiss: can_change,
        }
    } else {
        SendDelivery::Queued {
            steering: item.delivery == QueueDelivery::Steer,
            can_edit: can_change,
        }
    }
}

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let header = header(s, k, mobile, layer);

    let md_style = crate::ds::kit::conversation_markdown_style(k, s.conversation_size(mobile));
    let items: Vec<TranscriptItem<'_>> = s
        .conversation
        .older
        .rows
        .iter()
        .chain(s.transcript_rows())
        .chain(&s.conversation.queued_rows)
        .map(|row| {
            let send = if let Some(item) = s.conversation.queued(&row.id) {
                queued_delivery(s, item)
            } else if let Some(err) = s.conversation.send_failure(&row.id) {
                SendDelivery::Failed(err)
            } else if s.conversation.is_send_pending(&row.id) {
                SendDelivery::Pending
            } else {
                SendDelivery::Sent
            };
            TranscriptItem { row, send }
        })
        .collect();
    let gallery = s
        .conversation
        .snapshot()
        .map(|snapshot| conversation_media(&snapshot.messages))
        .unwrap_or_default();
    let preview = s.messages.is_empty() && !s.transcript_rows().is_empty();
    // A saved tail draws through the same rows as the live thread, so the ones both hold stay
    // where they are when it lands.
    let grouped_rows = transcript::render_grouped(
        &items,
        &s.expanded_rows,
        &md_style,
        mobile,
        TranscriptHooks {
            native_owner: None,
            copied_key: s.shell.copied_key(),
            media: Some((s, &gallery)),
            cx: Some(&*cx),
            key_prefix: "",
            show_working_dot: true,
            bot_bubbles: false,
            tool_names: s.settings.appearance.conversation_tool_names,
            agent_messages: s.settings.appearance.conversation_agent_messages,
            breakout: s.settings.appearance.conversation_breakout,
            prose_width: s
                .conversation_breakout_width()
                .map(|_| s.conversation_width() - 2.0 * TRANSCRIPT_GUTTER),
            on_toggle_expand: AppState::toggle_row_expanded,
            on_retry_send: AppState::retry_send,
        },
    );

    // `ConversationTranscript.vue` shows no placeholder while loading or empty, only a failed
    // read. In a thread with messages it follows the last one, where the reader is.
    let error_notice = s.conversation_error.as_ref().map(|err| {
        col()
            .key("conv-error")
            .w_full()
            .py(if s.messages.is_empty() { 36.0 } else { 12.0 })
            .center()
            .child(text(err.clone()).font(ty::body()).color(c.danger).wrap())
    });

    // Inside a breakout column, everything but wide tables and media keeps to the reading
    // column.
    let prose_width = s.conversation_width() - 2.0 * TRANSCRIPT_GUTTER;
    let prose = |el: El| el.w_full().max_w(prose_width).self_center();
    // Virtual rows hold the row being read while an earlier page lands above it, at the very
    // top and under a moving wheel or finger too, where `El::scroll_anchor` lets go.
    let column = col()
        .key("conv-transcript-col")
        .animated_changes()
        .growth(GrowthSpec::default())
        .virtualize(ROW_ESTIMATE);
    let scroll = col()
        .key(TRANSCRIPT_SCROLL)
        // Resize the viewport with the composer even inside an instant thread swap.
        .animated_changes()
        .motion(crate::motion::SHELF_GLIDE)
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::stick_bottom())
        .on_scroll_tail_gap_if(120.0, |st: &mut AppState, far| {
            let changed = st.nav.transcript_far != far;
            st.nav.transcript_far = far;
            changed
        })
        // A short thread sits by the composer, so earlier rows only ever arrive above it.
        .child(el().key("conv-transcript-lead").grow(1.0))
        .child(
            column
                .w_full()
                // Wide tables and media use the breakout column; rows keep to the
                // reading column inside it (`TranscriptHooks::prose_width`).
                .max_w(
                    s.conversation_breakout_width()
                        .map_or(s.conversation_width(), |w| w + 2.0 * TRANSCRIPT_GUTTER),
                )
                .self_center()
                .px(TRANSCRIPT_GUTTER)
                // `ConversationTranscript.vue:271-272`: `pt-6 pb-6`; rows carry their own
                // `pb-3`/`pb-5` rhythm instead of a uniform gap.
                .pt(24.0)
                .pb(24.0)
                .children(
                    ((s.reconnecting() || s.conversation.read_failures > 0)
                        && !preview
                        && s.messages.is_empty()
                        && s.conversation_error.is_none()
                        && s.active_session().is_some())
                    .then(|| {
                        prose(
                            text(if s.reconnecting() {
                                "This conversation will load when you reconnect."
                            } else {
                                "Still loading this conversation…"
                            })
                            .key("conv-offline-empty")
                            .font(ty::body())
                            .color(c.text_muted)
                            .wrap(),
                        )
                    }),
                )
                .children(
                    s.conversation
                        .older
                        .cursor
                        .as_ref()
                        .map(|cursor| {
                            let older = &s.conversation.older;
                            // The error shares the one line, so a failure moves nothing.
                            let label = if older.pending.is_some() {
                                "Loading earlier messages…".to_owned()
                            } else if let Some(error) = &older.error {
                                format!("Retry loading earlier messages: {error}")
                            } else {
                                "Load earlier messages".to_owned()
                            };
                            let color = if older.error.is_some() {
                                c.danger
                            } else {
                                c.text_muted
                            };
                            let button = list_row("conv-earlier".into(), label.clone(), mobile)
                                .center()
                                .on_visible(|st: &mut AppState, visible, _| {
                                    if visible && st.conversation.older.error.is_none() {
                                        st.load_older_rows();
                                    }
                                })
                                .on_press(|st: &mut AppState| st.load_older_rows())
                                .child(row_label(label, color));
                            // A new element for each thing to ask: one that stays in view reports
                            // again, so a short page is followed by the next, and a request
                            // dropped by a moved cursor, restart or disconnect is asked again.
                            col()
                                .key(format!(
                                    "conv-earlier-{}-{cursor}-{}",
                                    s.conversation.epoch.as_deref().unwrap_or_default(),
                                    s.conn == crate::state::ConnState::Live,
                                ))
                                .child(button)
                        })
                        .map(prose),
                )
                .children(grouped_rows)
                .children(figure_notice(s).map(prose))
                .children(error_notice.map(prose)),
        );
    let reading = col()
        .key(format!(
            "reading-{}",
            s.selected_session_id.as_deref().unwrap_or_default()
        ))
        .instant_changes()
        .grow(1.0)
        .min_h(0.0)
        .w_full();
    // A vertical swipe on a short thread otherwise starts text selection. Claim only
    // unhandled swipes outside the scroll view. Keep gaps inside it as hit targets
    // so the parent never intercepts the scroll view's own pan and fling.
    let reading = if cx.touch_controls() {
        reading
            .claims_drag_axis(false)
            .on_drag(|_: &mut AppState, _, _| {})
            .child(scroll.on_press(|_: &mut AppState| {}))
    } else {
        reading.child(scroll)
    };
    let transcript = col()
        .key("conv-transcript")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        // The mobile page already slides. A second fade here keeps the old
        // text over the new thread and repaints the entire viewport for 160ms.
        .child(reading)
        .children(s.nav.transcript_far.then(jump_to_end));

    let composer_region = {
        let (window_w, window_h) = cx.window_size();
        // The card stack: `max-h-[55vh]`, on a phone `max-h-[calc(75vh-1rem)]`.
        let cards_max_h = if mobile || conversation_cards::docked(s, mobile) && window_w < 640.0 {
            (window_h * 0.75 - 16.0).max(240.0)
        } else {
            (window_h * 0.55).max(240.0)
        };
        // The OS preference alone: `cx.is_reduced_motion()` also flips on for the commit that
        // moves the keyboard inset, which would restart the comet every time the keyboard moves.
        #[allow(unused_mut)]
        let mut still = cx.system_reduced_motion();
        #[cfg(target_os = "android")]
        {
            still |= crate::android::reduced_motion();
        }
        composer::region(s, k, mobile, cards_max_h, window_w < 1080.0, still, layer)
    };

    // `IntegratedConversation.vue`: the task drawer covers the transcript and composer
    // (`absolute inset-0`), below the context header, and leaves them `inert` meanwhile.
    let drawer = super::task_drawer::view(s, k, mobile);
    let (transcript, composer_region) = if drawer.is_some() {
        (transcript.inert(), composer_region.inert())
    } else {
        (transcript, composer_region)
    };
    let body = col()
        .key("conv-body")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .child(transcript)
        .children(
            if mobile
                && s.conversation.answered_interaction
                && drawer.is_none()
                && !s.conversation_ended()
                && !conversation_cards::docked(s, mobile)
            {
                next_waiting_pill(s)
            } else {
                None
            },
        )
        .child(composer_region)
        .children(drawer);

    if let Some(viewer) = media_viewer(s, k, cx, mobile) {
        layer.push(viewer);
    }
    if let Some(peek) = super::browser::peek(s, k, cx, mobile, layer) {
        layer.push(peek);
    }

    col()
        .key("conv-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header)
        .child(body)
}

/// `MessageScrollerButton.vue:63`: `size="icon"` is `h-9 w-9`.
const JUMP_TO_END_SIZE: f32 = 36.0;

/// `MessageScrollerButton direction="end"`: a `ArrowDown` button centred
/// `bottom-4` over the transcript once the reader scrolls up from the end.
fn jump_to_end() -> El {
    let c = ds::c();
    row()
        .key("conv-jump-row")
        .pin(Some(0.0), None, Some(0.0), Some(16.0))
        .h(36.0)
        .center()
        .animated_changes()
        .transition(rune::Transition::offset(0.0, 10.0).combined(rune::Transition::opacity()))
        .transition_motion(crate::motion::POPOVER_ENTER, crate::motion::popover_exit())
        .child(
            row()
                .key("conv-jump-end")
                .hover_group()
                .role("button")
                .label("Scroll to end")
                .help("Scroll to end")
                .focusable(true)
                // `size="icon"` (`h-9 w-9`), `rounded-md`, `bg-background shadow-sm`.
                .w(JUMP_TO_END_SIZE)
                .h(JUMP_TO_END_SIZE)
                .radius(r::MD)
                .center()
                .fill(c.surface)
                .shadow(1.0, 2.0, Color::BLACK.alpha(0.05))
                .hover_fill(c.muted)
                .press_scale(0.95)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    st.nav.transcript_far = false;
                    tx.scroll_to_bottom(TRANSCRIPT_SCROLL);
                })
                .child(icon(&icons::ARROW_DOWN, 16.0).color(c.primary)),
        )
}

/// `ContextHeader.vue`: the agent's name, its goal line, then a chip per kind of thing attached
/// to it in a fixed order (worktrees, links, servers, agents, todos, scratchpads) and `+`.
fn header(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = ds::c();
    let session = s.active_session();
    let title = session
        .map(|it| it.title.clone())
        .or_else(|| {
            s.conversation
                .missing_peer
                .as_ref()
                .map(|peer| format!("{} unavailable · {}", peer.host, peer.title))
        })
        .unwrap_or_else(|| "Conversation".into());
    // A host the project already names stays off the title.
    let project_host = s.active_project().and_then(|p| p.host.clone());
    let host = session
        .and_then(|it| it.host.clone())
        .filter(|h| s.nav.sidebar.all_agents || mobile || Some(h) != project_host.as_ref());
    let status_label = session.and_then(|it| it.status_label.clone());

    let mut title_row = row().key("conv-title-row").w_full().min_w(0.0).gap(4.0).center_y();
    if mobile {
        title_row = title_row.child(super::mobile_back_btn());
    }
    title_row = title_row.child(
        row()
            .key("conv-title")
            .grow(1.0)
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(
                text(title)
                    .font(if mobile {
                        ty::context_header_mobile()
                    } else {
                        // `text-[15.5px]` at the default 1.5 leading (23.25px), no tracking, so
                        // the chip strip lands on Vue's vertical rhythm.
                        TextStyle::new(15.5, 500.0).lh(23.0)
                    })
                    .color(c.primary)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .children(host.as_deref().map(components::host_badge))
            .children(
                s.conversation
                    .snapshot()
                    .is_some_and(|snap| snap.auto_managed == Some(true))
                    .then(|| {
                        row()
                            .key("conv-auto-pill")
                            .px(6.0)
                            .py(2.0)
                            .ml(2.0)
                            .gap(4.0)
                            .radius(r::FULL)
                            .fill(c.muted.alpha(0.55))
                            .border(1.0, c.border)
                            .center_y()
                            .child(icon(&icons::SHIELD_CHECK, 11.0).color(c.success))
                            .child(
                                text("Auto")
                                    .font(TextStyle::new(11.0, 500.0).lh(14.0))
                                    .color(c.text_soft)
                                    .single_line(),
                            )
                    }),
            )
            .children(status_label.as_ref().map(|label| {
                components::status_label_pill(&label.name, label.color, false).ml(2.0)
            })),
    );

    // `PhoneAgentHeader.vue:8-17`: a trailing 44×44 `⋯` opens the agent's context and actions.
    if mobile && let Some(sess) = session {
        title_row = title_row.child(more_button(agent_menu_open(s)));
        if agent_menu_open(s) {
            layer.push(agent_menu_sheet(s, sess));
        }
    }

    let chips = session.map(|sess| chips(s, sess, k, mobile, layer));

    col()
        .key("conv-header")
        .w_full()
        .max_w(s.conversation_width())
        .self_center()
        .px(if mobile { 12.0 } else { 16.0 })
        .pt(if mobile { 6.0 } else { 16.0 })
        .pb(if mobile { 10.0 } else { 12.0 })
        .fill(c.surface)
        .child(title_row)
        .children(goal_line(s, mobile))
        .children(chips)
}

/// Whether the phone header's `⋯` sheet is open.
///
fn agent_menu_open(s: &AppState) -> bool {
    s.nav.agent_menu_open
}

fn set_agent_menu(st: &mut AppState, open: bool) {
    st.nav.agent_menu_open = open;
}

fn close_agent_menu(st: &mut AppState) {
    set_agent_menu(st, false);
}

/// `PhoneAgentHeader.vue` `ACTION`: a 44×44 `rounded-lg` ghost holding a 20px `Ellipsis`,
/// muted at rest and foreground while its menu is open.
fn more_button(open: bool) -> El {
    let c = ds::c();
    components::touch_icon_button(
        "conv-more",
        "Context and agent actions",
        icon(&icons::MORE, 20.0).color(if open { c.primary } else { c.text_muted }),
    )
    .help("Context and agent actions")
    .checked(open)
    .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
        tx.instant();
        set_agent_menu(st, !open);
    })
}

/// One row of the `⋯` sheet (`SidebarItemMenu` items as a phone sheet: `min-h-12 gap-3
/// rounded-lg px-3 text-[15px]`, an 18px muted icon).
fn agent_menu_row(
    key: &'static str,
    glyph: &'static Icon,
    label: &str,
    danger: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = ds::c();
    let tone = if danger { c.danger } else { c.primary };
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .w_full()
        .min_h(sz::PHONE_ROW_H)
        .px(12.0)
        .gap(12.0)
        .radius(r::LG)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            close_agent_menu(st);
            on_press(st);
        })
        .child(icon(glyph, 18.0).color(if danger { c.danger } else { c.text_muted }))
        .child(
            text(label.to_owned())
                .font(TextStyle::new(15.0, 400.0).lh(20.0))
                .color(tone)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

/// The `⋯` sheet: `PhoneAgentHeader.vue`'s Context entry first, then the agent's actions that
/// Rune can carry out (diff review, its terminal, wake), and Close set apart in destructive red.
fn agent_menu_sheet(s: &AppState, sess: &SessionEntry) -> El {
    let session_id = sess.id.clone();
    let mut rows = vec![
        agent_menu_row("conv-more-context", &icons::PANEL_RIGHT, "Context", false, |st| {
            st.context.mobile_sheet_open = true;
            st.ensure_session_context_loaded();
            st.ensure_context_loaded();
        }),
        agent_menu_row("conv-more-diff", &icons::GIT_COMPARE, "Diff review", false, |st| {
            st.open_mobile_section(MobileSection::Diff)
        }),
    ];
    if let Some(process) = s.owned_processes(&sess.process_id).first() {
        let pty = process.pty_process_id.clone();
        rows.push(agent_menu_row(
            "conv-more-terminal",
            &icons::SQUARE_TERMINAL,
            &format!("Open {}", process.name),
            false,
            move |st| st.select_pty(&pty),
        ));
    }
    // The agent's browser, whether or not it runs yet (the chip shows only once it does).
    if s.browser_openable() {
        rows.push(agent_menu_row(
            "conv-more-browser",
            &icons::GLOBE,
            "Browser",
            false,
            |st| st.open_browser_peek(None),
        ));
    }
    if sess.is_snoozed() {
        rows.push(agent_menu_row(
            "conv-more-wake",
            &icons::ROTATE_CW,
            "Wake",
            false,
            |st| st.wake_agent(),
        ));
    }
    rows.push(separator("conv-more-sep"));
    rows.push(agent_menu_row(
        "conv-more-close",
        &icons::CLOSE,
        "Close agent",
        true,
        move |st| st.ask_close_session(&session_id),
    ));
    components::bottom_sheet(
        "conv-more",
        &sess.title,
        s.sheet_bottom_inset(),
        close_agent_menu,
        rows,
    )
}

/// `counted(n, one, many)`.
fn counted(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn chips(s: &AppState, sess: &SessionEntry, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let ctx_state = &s.context;
    // Lists open in the Session context panel count as pinned beside the conversation.
    let pinned = ctx_state.sidebar_open && !mobile;
    let open = |which| s.nav.popover == Some(which);
    // Desktop wraps; a phone keeps one row that scrolls sideways (`max-sm:flex-nowrap
    // max-sm:overflow-x-auto`), so the strip never costs the transcript a second row.
    let mut strip = row().key("conv-context-chips").min_w(0.0).gap(6.0).center_y();
    strip = if mobile {
        strip
    } else {
        strip.w_full().mt(10.0).flex_wrap()
    };

    if let Some(error) = &ctx_state.session_error {
        strip = strip
            .child(text(error.clone()).role("alert").font(ty::caption()).color(ds::c().danger));
    }
    let mut chip = |which: ContextPopover,
                    glyph: &'static Icon,
                    label: String,
                    pin: bool,
                    rows: Vec<El>|
     -> El {
        let is_open = open(which);
        let kind = PinKind::of_popover(which).filter(|_| !mobile);
        // A pinned list's chip points at its tile.
        let tiled = kind.clone().filter(|kind| s.pins_tiled() && s.pins.holds(kind));
        let pin = pin || tiled.is_some();
        let mut trigger =
            context_chip_state(glyph, label, is_open, pin, move |st: &mut AppState| match &tiled {
                Some(kind) => st.locate_pin(kind),
                None => st.toggle_context_popover(which),
            })
            .key(format!("conv-chip-{}", which.title().to_lowercase()));
        if let Some(kind) = kind {
            trigger = super::tiling::draggable(s, trigger, kind);
        }
        if mobile {
            // `CHIP` `max-sm:h-8 max-sm:rounded-lg max-sm:px-3`.
            trigger = trigger.h(32.0).radius(r::LG).px(12.0);
        }
        context_popover(
            which,
            is_open,
            trigger,
            rows,
            k,
            mobile,
            s.sheet_bottom_inset(),
            s.pins_tiled(),
            layer,
        )
    };

    // First, so a phone's scrolling strip shows it while the agent waits for one.
    let secrets = s.secrets.secrets();
    if !secrets.is_empty() && s.secrets_owner() == Some(sess.process_id.as_str()) {
        let rows = secret_rows(s, mobile);
        let label = match s.secrets.requested() {
            0 => counted(secrets.len(), "secret", "secrets"),
            1 => "Secret needed".to_owned(),
            needed => format!("{needed} secrets needed"),
        };
        strip = strip.child(chip(ContextPopover::Secrets, &icons::KEY_ROUND, label, pinned, rows));
    }

    if !ctx_state.session_worktrees.is_empty() {
        let rows = worktree_rows(s, mobile);
        strip = strip.child(chip(
            ContextPopover::Worktrees,
            &icons::FOLDER_GIT_2,
            counted(ctx_state.session_worktrees.len(), "worktree", "worktrees"),
            pinned,
            rows,
        ));
    }

    let pages: Vec<_> = ctx_state
        .session_references
        .iter()
        .filter(|r| r.resource_type != "preview")
        .collect();
    if !pages.is_empty() {
        let label = if pages.len() == 1 {
            ctx::link_label(pages[0])
        } else {
            format!("{} links", pages.len())
        };
        let rows = link_rows(s, mobile);
        strip = strip.child(chip(ContextPopover::Links, &icons::LINK_2, label, pinned, rows));
    }

    // The agent's own browser, once it has one (`ContextHeader.vue`).
    if let Some(browser) = super::browser::chip(s, mobile) {
        strip = strip.child(browser);
    }

    let servers = s.family_servers(&sess.id);
    if !servers.is_empty() {
        let label = if servers.len() == 1 {
            servers[0].label.clone()
        } else {
            counted(servers.len(), "server", "servers")
        };
        let rows = server_rows(&servers, mobile);
        strip = strip.child(chip(
            ContextPopover::Servers,
            &icons::MONITOR_PLAY,
            label,
            false,
            rows,
        ));
    }

    let agents = s.family_agents(&sess.id);
    if !agents.is_empty() {
        let is_root = s.family_root_id(&sess.id) == sess.id;
        let label = if is_root {
            counted(agents.len(), "subagent", "subagents")
        } else {
            counted(agents.len(), "agent", "agents")
        };
        let rows = agent_rows(sess, &agents, mobile);
        strip = strip.child(chip(ContextPopover::Agents, &icons::WORKFLOW, label, false, rows));
    }

    let open_todos = ctx_state
        .session_todos
        .iter()
        .filter(|t| t.status != TodoStatus::Completed)
        .count();
    if open_todos > 0 {
        let rows = todo_rows(s, mobile);
        strip = strip.child(chip(
            ContextPopover::Todos,
            &icons::LIST_TODO,
            counted(open_todos, "todo", "todos"),
            pinned,
            rows,
        ));
    }

    if !ctx_state.session_scratchpads.is_empty() {
        let rows = scratchpad_rows(s, mobile);
        strip = strip.child(chip(
            ContextPopover::Scratchpads,
            &icons::NOTEBOOK_PEN,
            counted(ctx_state.session_scratchpads.len(), "scratchpad", "scratchpads"),
            pinned,
            rows,
        ));
    }

    let add_open = open(ContextPopover::Add);
    let add_rows = add_rows(s, k, mobile);
    let strip = strip.child(context_popover(
        ContextPopover::Add,
        add_open,
        add_chip(add_open, s.browser_openable(), mobile),
        add_rows,
        k,
        mobile,
        s.sheet_bottom_inset(),
        false,
        layer,
    ));
    if !mobile {
        return strip;
    }
    row()
        .key("conv-context-chips-scroll")
        .w_full()
        .min_w(0.0)
        .mt(6.0)
        .scroll_x()
        .child(strip)
}

/// `ContextHeader.vue:18-27` goal line: the recap's one line in `13.5px` muted with a 14px
/// chevron at 50% that lifts to 100% on hover; pressing it shows the whole recap.
fn goal_line(s: &AppState, mobile: bool) -> Option<El> {
    if mobile {
        return None;
    }
    let c = ds::c();
    let goal = s.active_session()?.goal.clone()?;
    let open = s.nav.goal_open;
    let label = text(goal)
        .font(ty::sub_135())
        .color(if open { c.text_soft } else { c.text_muted })
        .group_color(c.text_soft)
        .shrink()
        .min_w(0.0);
    Some(
        row()
            .key("conv-goal")
            .hover_group()
            .role("button")
            .label("Goal")
            .checked(open)
            .focusable(true)
            .min_w(0.0)
            .mt(4.0)
            .gap(4.0)
            .items_start()
            .radius(r::BASE)
            .animated_changes()
            .on_press(|st: &mut AppState| {
                st.nav.goal_open = !st.nav.goal_open;
            })
            .child(if open { label.wrap() } else { label.truncate() })
            .child(
                col().pt(3.0).child(
                    icon(&icons::CHEVRON_DOWN, 14.0)
                        .key("conv-goal-chev")
                        .color(c.text_muted)
                        .rotate(if open { std::f32::consts::PI } else { 0.0 })
                        .rotate_motion(crate::motion::ACCORDION)
                        .group_opacity(0.50, 1.0),
                ),
            ),
    )
}

/// The `+` chip (`ADD_CHIP`: `w-7 h-[30px]`, on a phone `w-8 h-8`) with a 16px `Plus` in
/// `foreground/85`; it opens "Add to this agent".
fn add_chip(open: bool, browser: bool, mobile: bool) -> El {
    let c = ds::c();
    let label = if browser {
        "Add a worktree, todo, scratchpad, link or secret, or open the browser"
    } else {
        "Add a worktree, todo, scratchpad, link or secret"
    };
    row()
        .key("conv-chip-add")
        .role("button")
        .label(label)
        .help(label)
        .checked(open)
        .focusable(true)
        .w(if mobile { 32.0 } else { 28.0 })
        .h(if mobile { 32.0 } else { sz::CONTEXT_CHIP_H })
        .radius(if mobile { r::LG } else { r::MD })
        .center()
        .fill(if open { c.chip_active } else { c.chip_bg })
        .hover_fill(if open { c.chip_active } else { c.chip_hover })
        .press_fill(c.chip_active)
        .press_scale(0.96)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.toggle_context_popover(ContextPopover::Add);
        })
        .child(icon(&icons::PLUS, 16.0).color(c.text_soft))
}

/// `ROW` in `ContextList.vue` / `ContextHeader.vue`: `min-h-8 px-2 py-1 gap-2.5 rounded-md
/// text-[13px] hover:bg-muted/40`, on a phone `min-h-11`.
fn list_row(key: String, label: String, mobile: bool) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 44.0 } else { 32.0 })
        .px(8.0)
        .py(4.0)
        .gap(10.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
}

fn row_label(label: String, color: Color) -> El {
    text(label)
        .font(TextStyle::new(13.0, 400.0).lh(20.0))
        .color(color)
        .shrink()
        .min_w(0.0)
        .truncate()
}

/// `SEPARATOR`: `mx-2 my-1 h-px bg-white/[0.07]`.
fn separator(key: &str) -> El {
    let c = ds::c();
    el().key(key.to_owned())
        .mx(8.0)
        .my(4.0)
        .h(1.0)
        .fill(c.border_shell)
        .a11y_hidden()
}

/// `ADD_ROW`: a muted `+` row at the foot of a list.
fn add_row(key: &str, label: &str, mobile: bool, on_press: impl Fn(&mut AppState) + 'static) -> El {
    let c = ds::c();
    list_row(key.to_owned(), label.to_owned(), mobile)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(&icons::PLUS, 14.0).color(c.text_muted))
        .child(row_label(label.to_owned(), c.text_muted))
}

fn secret_rows(s: &AppState, mobile: bool) -> Vec<El> {
    let secrets = s.secrets.secrets().iter();
    let mut rows: Vec<El> = secrets
        .map(|secret| super::secrets::secret_row(secret, "ctx-pop-secret", true, mobile))
        .collect();
    rows.push(separator("ctx-pop-secret-sep"));
    rows.push(add_row("ctx-pop-secret-add", "Add a secret", mobile, |st| {
        st.open_secret_form(None);
    }));
    rows
}

fn todo_rows(s: &AppState, mobile: bool) -> Vec<El> {
    let todos = s.context.session_todos.iter();
    todos.map(|t| ctx::todo_row(t, "ctx-pop-todo", true, mobile)).collect()
}

fn scratchpad_rows(s: &AppState, mobile: bool) -> Vec<El> {
    let pads = s.context.session_scratchpads.iter();
    pads.map(|p| ctx::scratchpad_row(p, "ctx-pop-pad", true, mobile)).collect()
}

/// A pinned list's rows: the same as in its chip's popover.
pub(super) fn pinned_rows(s: &AppState, sess: &SessionEntry, kind: &PinKind) -> Vec<El> {
    match kind {
        PinKind::Worktrees => worktree_rows(s, false),
        PinKind::Links => link_rows(s, false),
        PinKind::Servers => server_rows(&s.family_servers(&sess.id), false),
        PinKind::Agents => agent_rows(sess, &s.family_agents(&sess.id), false),
        PinKind::Todos => todo_rows(s, false),
        PinKind::Scratchpads => scratchpad_rows(s, false),
        PinKind::Secrets if s.secrets_owner() == Some(sess.process_id.as_str()) => {
            secret_rows(s, false)
        }
        PinKind::Secrets | PinKind::Browser | PinKind::Terminal(_) => Vec::new(),
    }
}

fn worktree_rows(s: &AppState, mobile: bool) -> Vec<El> {
    let mut rows: Vec<El> = s
        .context
        .session_worktrees
        .iter()
        .map(|wt| ctx::worktree_row(s, wt, "ctx-pop-wt", true, mobile))
        .collect();
    rows.push(separator("ctx-pop-wt-sep"));
    rows.push(add_row("ctx-pop-wt-link", "Link a worktree", mobile, |st| {
        st.nav.popover = Some(ContextPopover::Add);
        st.choose_add_step(Some(AddStep::Worktree));
    }));
    rows
}

fn link_rows(s: &AppState, mobile: bool) -> Vec<El> {
    let mut rows: Vec<El> = s
        .context
        .session_references
        .iter()
        .filter(|r| r.resource_type != "preview")
        .map(|r| ctx::link_row(r, "ctx-pop-link", true, mobile))
        .collect();
    rows.push(separator("ctx-pop-link-sep"));
    rows.push(add_row("ctx-pop-link-add", "Add a link", mobile, |st| {
        st.nav.popover = Some(ContextPopover::Add);
        st.choose_add_step(Some(AddStep::Link));
    }));
    rows
}

/// `ContextList.vue` servers: status, name and `:port`; Terminal logs and Open in browser.
fn server_rows(servers: &[crate::state::palette::FamilyServer], mobile: bool) -> Vec<El> {
    let c = ds::c();
    servers
        .iter()
        .map(|server| {
            let pty = server.pty_process_id.clone();
            let url = server.url.clone();
            let open_pty = pty.clone();
            let open_url = url.clone();
            let lead = match &server.activity {
                Some(activity) => components::status_dot(*activity),
                None => icon(&icons::MONITOR_PLAY, 14.0).color(c.text_muted),
            };
            let main = list_row(
                format!("ctx-pop-srv-open-{}", server.key),
                format!("Open {}", server.label),
                mobile,
            )
            .grow(1.0)
            .hover_fill(Color::TRANSPARENT)
            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.close_context_popover();
                // A server's page opens in the agent's own browser where it has one
                // (`openServer` in `ContextList.vue`).
                if let Some(url) = &open_url
                    && st.active_agent_process_id().is_some_and(crate::state::browser::has_browser)
                {
                    st.open_browser_peek(Some(url.clone()));
                } else if let Some(url) = &open_url {
                    let _ = tx.open_url_then(url, |_: &mut AppState, _res, _tx| {});
                } else if let Some(pty) = &open_pty {
                    st.select_pty(pty);
                }
            })
            .child(lead)
            .child(row_label(server.label.clone(), c.primary))
            .children(server.port.as_ref().map(|port| {
                text(format!(":{port}")).font(ty::mono_sm()).color(c.text_muted).single_line()
            }));
            let main = match &url {
                Some(url) => message_text::link_hold(main, url, mobile),
                None => main,
            };
            let action = |key: String, glyph: &'static Icon, label: String, help: &'static str| {
                row()
                    .key(key)
                    .role("button")
                    .label(label)
                    .help(help)
                    .focusable(true)
                    .w(24.0)
                    .h(24.0)
                    .radius(r::BASE)
                    .center()
                    .fill(Color::TRANSPARENT)
                    .hover_fill(c.muted.alpha(0.60))
                    .child(icon(glyph, 14.0).color(c.text_muted.alpha(0.80)))
            };
            row()
                .key(format!("ctx-pop-srv-{}", server.key))
                .w_full()
                .min_w(0.0)
                .pr(4.0)
                .gap(2.0)
                .radius(r::MD)
                .center_y()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.muted.alpha(0.40))
                .child(main)
                .children(pty.map(|pty| {
                    action(
                        format!("ctx-pop-srv-logs-{}", server.key),
                        &icons::SQUARE_TERMINAL,
                        format!("Open {} terminal logs", server.label),
                        "Terminal logs",
                    )
                    .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                        tx.instant();
                        st.close_context_popover();
                        st.select_pty(&pty);
                    })
                }))
                .children(url.map(|url| {
                    let button = action(
                        format!("ctx-pop-srv-browser-{}", server.key),
                        &icons::ARROW_UP_RIGHT,
                        format!("Open {} in the browser", server.label),
                        "Open in browser",
                    );
                    message_text::link_hold(button, &url, mobile).on_press(
                        move |_: &mut AppState, tx: &mut rune::Tx| {
                            let _ = tx.open_url_then(&url, |_: &mut AppState, _res, _tx| {});
                        },
                    )
                }))
        })
        .collect()
}

/// `ContextList.vue` agents: the rest of the family with their status and host.
fn agent_rows(sess: &SessionEntry, agents: &[&SessionEntry], mobile: bool) -> Vec<El> {
    let c = ds::c();
    agents
        .iter()
        .map(|member| {
            let id = member.id.clone();
            list_row(format!("ctx-pop-agent-{}", member.id), member.title.clone(), mobile)
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.close_context_popover();
                    st.select_session(&id);
                })
                .child(components::status_dot(member.activity))
                .child(row_label(member.title.clone(), c.primary).grow(1.0))
                .children(
                    member
                        .host
                        .as_deref()
                        .filter(|h| sess.host.as_deref() != Some(*h))
                        .map(components::host_badge),
                )
        })
        .collect()
}

/// The `+` chip's list: Worktree, Todo, Scratchpad and Link, each opening its picker.
fn add_rows(s: &AppState, k: &Kit, mobile: bool) -> Vec<El> {
    let c = ds::c();
    let Some(step) = s.nav.add_step else {
        let item = |step: AddStep, glyph: &'static Icon, label: &str| {
            list_row(format!("ctx-add-{}", label.to_lowercase()), label.to_owned(), mobile)
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.choose_add_step(Some(step));
                })
                .child(icon(glyph, 14.0).color(c.text_muted))
                .child(row_label(label.to_owned(), c.primary))
        };
        let mut rows = vec![
            item(AddStep::Worktree, &icons::FOLDER_GIT_2, "Worktree"),
            item(AddStep::Todo, &icons::LIST_TODO, "Todo"),
            item(AddStep::Scratchpad, &icons::NOTEBOOK_PEN, "Scratchpad"),
            item(AddStep::Link, &icons::LINK_2, "Link"),
        ];
        if s.secrets_owner().is_some() {
            rows.push(
                list_row("ctx-add-secret".into(), "Secret".into(), mobile)
                    .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                        tx.instant();
                        st.open_secret_form(None);
                    })
                    .child(icon(&icons::KEY_ROUND, 14.0).color(c.text_muted))
                    .child(row_label("Secret".to_owned(), c.primary)),
            );
        }
        if !mobile && s.pins_available() {
            rows.push(
                list_row("ctx-add-terminal".into(), "Terminal".into(), mobile)
                    .on_press(|st: &mut AppState, _: &mut rune::Tx| st.spawn_pinned_terminal())
                    .child(icon(&icons::SQUARE_TERMINAL, 14.0).color(c.text_muted))
                    .child(row_label("Terminal".to_owned(), c.primary)),
            );
        }
        // The agent's browser, before it has one too: the peek opens on its address bar,
        // and Chrome starts only for a page the user opens there.
        if s.browser_openable() {
            rows.push(
                list_row("ctx-add-browser".into(), "Browser".into(), mobile)
                    .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                        tx.instant();
                        st.close_context_popover();
                        st.open_browser_peek(None);
                    })
                    .child(icon(&icons::GLOBE, 14.0).color(c.text_muted))
                    .child(row_label("Browser".to_owned(), c.primary)),
            );
        }
        return rows;
    };

    let (title, empty) = match step {
        AddStep::Worktree => ("Link a worktree", "This project has no worktrees."),
        AddStep::Todo => ("Assign a todo", "No todos found."),
        AddStep::Scratchpad => ("Attach a scratchpad", "No scratchpads found."),
        AddStep::Link => ("Add a link", ""),
    };
    let mut rows = vec![
        list_row("ctx-add-back".into(), "Back".into(), mobile)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.choose_add_step(None);
            })
            .child(icon(&icons::CHEVRON_LEFT, 14.0).color(c.text_muted))
            .child(row_label(title.to_owned(), c.text_muted)),
    ];

    let pick = |key: String, label: String, detail: Option<String>, chosen: bool| {
        list_row(key, label.clone(), mobile)
            .child(row_label(label, c.primary))
            .children(detail.map(|d| {
                text(d).font(ty::caption()).color(c.text_muted).grow(1.0).min_w(0.0).truncate()
            }))
            .child(spacer())
            .children(chosen.then(|| icon(&icons::CHECK, 14.0).color(c.text_muted)))
    };
    let before = rows.len();
    match step {
        AddStep::Worktree => {
            rows.extend(s.context.worktrees.iter().map(|w| {
                let id = w.id.clone();
                let name = w
                    .branch
                    .as_deref()
                    .map(|b| b.rsplit('/').next().unwrap_or(b).to_owned())
                    .unwrap_or_else(|| "Detached HEAD".into());
                let chosen = s.context.session_worktrees.iter().any(|x| x.id == w.id);
                pick(
                    format!("ctx-add-wt-{}", w.id),
                    name,
                    Some(w.worktree_path.clone()),
                    chosen,
                )
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.link_session_worktree(&id);
                })
            }));
        }
        AddStep::Todo => {
            rows.extend(
                s.context.todos.iter().filter(|t| t.status != TodoStatus::Completed).map(|t| {
                    let id = t.id.clone();
                    let chosen = s.context.session_todos.iter().any(|x| x.id == t.id);
                    pick(format!("ctx-add-todo-{}", t.id), t.title.clone(), None, chosen).on_press(
                        move |st: &mut AppState, tx: &mut rune::Tx| {
                            tx.instant();
                            st.assign_session_todo(&id);
                        },
                    )
                }),
            );
        }
        AddStep::Scratchpad => {
            rows.extend(
                s.context
                    .scratchpads
                    .iter()
                    .filter(|p| p.status == ScratchpadStatus::Active)
                    .map(|p| {
                        let id = p.id.clone();
                        let chosen = s.context.session_scratchpads.iter().any(|x| x.id == p.id);
                        pick(format!("ctx-add-pad-{}", p.id), p.title.clone(), None, chosen)
                            .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                                tx.instant();
                                st.attach_session_scratchpad(&id);
                            })
                    }),
            );
        }
        AddStep::Link => {
            rows.push(
                col().key("ctx-add-link-form").w_full().px(4.0).py(4.0).child(
                    TextInput::new(&s.context.link_draft)
                        .placeholder("https://…")
                        .label("Link URL")
                        .leading_icon(&icons::CONTEXT_LINK)
                        .width(None)
                        .on_edit(|st: &mut AppState| &mut st.context.link_draft)
                        .on_submit(|st: &mut AppState, _| {
                            st.attach_link();
                            if st.context.error.is_none() {
                                st.close_context_popover();
                            }
                        })
                        .build(k),
                ),
            );
        }
    }
    if rows.len() == before && step != AddStep::Link {
        rows.push(
            text(empty.to_owned())
                .font(TextStyle::new(13.0, 400.0).lh(20.0))
                .color(c.text_muted)
                .px(8.0)
                .py(6.0)
                .w_full()
                .wrap(),
        );
    }
    rows
}

/// `ContextPinBar.vue`: the list's name, then Pin, Tab (while a tile can take it) and Page
/// (`h-9`, `border-b white/6%`). Full-bleed: the popover has no body padding, so the bar's
/// hairline runs edge to edge (`-mx-1.5 -mt-1.5` in `ContextPinBar.vue:4`).
fn pin_bar(which: ContextPopover, tab: bool) -> El {
    let c = ds::c();
    let title = which.title();
    let action = |key: &str, glyph: &'static Icon, label: &str| {
        row()
            .key(key.to_owned())
            .role("button")
            .label(format!("{label} {}", title.to_lowercase()))
            .focusable(true)
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .radius(r::MD)
            .center_y()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.chip_hover)
            .child(icon(glyph, 14.0).color(c.text_muted))
            .child(text(label.to_owned()).font(ty::compact_125()).color(c.text_muted).single_line())
    };
    row()
        .key(format!("ctx-pin-bar-{}", title.to_lowercase()))
        .w_full()
        .h(36.0)
        .pl(14.0)
        .pr(4.0)
        .mb(6.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(
            text(title)
                .font(ty::compact_125())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            action("ctx-pin", &icons::PIN, "Pin")
                .on_press(move |st: &mut AppState| st.pin_context_popover(which)),
        )
        .children(tab.then(|| {
            action("ctx-tab", &icons::PANEL_TOP, "Tab")
                .on_press(move |st: &mut AppState| st.tab_context_popover(which))
        }))
        .children(which.page().map(|_| {
            action("ctx-page", &icons::ARROW_UP_RIGHT, "Page")
                .on_press(move |st: &mut AppState| st.page_context_popover(which))
        }))
}

/// A chip's popover (`bg-popover`, `1px border`, `shadow-md`; `w-[22rem]` for worktrees and
/// todos, `w-56` for `+`, else `w-80`), or a bottom sheet on a phone (`ResponsivePopover.vue`).
fn context_popover(
    which: ContextPopover,
    is_open: bool,
    chip: El,
    rows: Vec<El>,
    k: &Kit,
    mobile: bool,
    bottom_pad: f32,
    tab: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = ds::c();
    let key = which.key();
    let title = which.title();
    if mobile {
        if is_open {
            layer.push(components::bottom_sheet(
                key,
                title,
                bottom_pad,
                AppState::close_context_popover,
                rows,
            ));
        }
        return chip;
    }
    let pinned_list = which != ContextPopover::Add;
    let width = match which {
        ContextPopover::Worktrees | ContextPopover::Todos | ContextPopover::Secrets => {
            sz::CONTEXT_POPOVER_W
        }
        ContextPopover::Add => 224.0,
        // `ResponsivePopover.vue:20`: `w-80`.
        _ => 320.0,
    };
    crate::components::overlay::popover(key, chip, is_open, |st: &mut AppState| {
        st.close_context_popover()
    })
    .placement(Placement::BottomStart)
    .gutter(6.0)
    .width(width)
    // The 6px `p-1.5` lives on the list below so the pin bar stays full-bleed.
    .padding(0.0)
    .surface_fill(c.popover)
    .backdrop_blur(0.0)
    .label(title)
    .child(
        col()
            .key(format!("{key}-body"))
            .w_full()
            .min_h(0.0)
            .shrink()
            .children(pinned_list.then(|| pin_bar(which, tab)))
            .child(
                col()
                    .w_full()
                    .min_h(0.0)
                    .shrink()
                    .max_h(360.0)
                    .px(6.0)
                    .pb(6.0)
                    .pt(if pinned_list { 0.0 } else { 6.0 })
                    .gap(1.0)
                    .scroll(ScrollSpec::default())
                    .children(rows),
            ),
    )
    .build(k, layer)
}

fn figure_notice(s: &AppState) -> Option<El> {
    let figures = s.html_figure_ids().count();
    if figures == 0 {
        return None;
    }
    let c = ds::c();
    Some(
        row()
            .key("conv-figures-unavailable")
            .mt(10.0)
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(8.0)
            .radius(r::MD)
            .items_start()
            .fill(c.muted.alpha(0.30))
            .border(1.0, c.border_subtle)
            .child(icon(&icons::CUBE, 14.0).color(c.text_muted))
            .child(
                text(format!(
                    "{} HTML {} in this conversation. Open Patterm in a web browser to view {}.",
                    figures,
                    if figures == 1 { "figure" } else { "figures" },
                    if figures == 1 { "it" } else { "them" },
                ))
                .font(ty::caption())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
            ),
    )
}

pub(super) fn media_viewer(
    s: &AppState,
    k: &Kit,
    cx: &mut Cx<AppState>,
    mobile: bool,
) -> Option<El> {
    let owner = s.active_agent_process_id().map(str::to_owned);
    let viewer = s.media_viewer(owner.as_deref())?;
    let item = viewer.items.get(viewer.index)?.clone();
    let c = ds::c();
    let (window_w, window_h) = cx.window_size();
    let total = viewer.items.len();
    let title = item
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "Image".to_owned());
    let max_w = (window_w - if mobile { 40.0 } else { 160.0 }).max(160.0);
    let image_w = if mobile {
        window_w
    } else if total > 1 {
        // Desktop keeps the arrows and their gaps beside the image.
        (max_w - 96.0).max(1.0)
    } else {
        max_w
    };
    let max_h = (window_h * if mobile { 0.66 } else { 0.72 }).max(140.0);
    let image = s
        .transcript_image(&item.sha256, item.name.as_deref())
        .filter(|image| image.error().is_none());
    let natural = image.as_ref().and_then(|image| {
        image.intrinsic_size().or_else(|| {
            Some([item.width? as f32, item.height? as f32]).filter(|[w, h]| *w > 0.0 && *h > 0.0)
        })
    });
    let body = match image {
        Some(image) => match natural {
            Some([w, h]) => {
                let scale = (image_w / w).min(max_h / h).min(1.0);
                el().key("conv-media-viewer-image")
                    .w((w * scale).round())
                    .h((h * scale).round())
                    .radius(6.0)
                    .clip_rounded(6.0)
                    .pixels_fit(image.pixels(), SurfaceFit::Fit)
            }
            None => el()
                .key("conv-media-viewer-image")
                .w(image_w.min(640.0))
                .h(max_h.min(480.0))
                .pixels_fit(image.pixels(), SurfaceFit::Fit),
        },
        _ => col()
            .key("conv-media-viewer-missing")
            .w(image_w.min(360.0))
            .h(200.0)
            .center()
            .gap(8.0)
            .radius(r::MD)
            .fill(c.muted.alpha(0.40))
            .child(icon(&icons::IMAGE, 22.0).color(c.text_muted))
            .child(
                text(s.transcript_media_error(&item.sha256).unwrap_or_else(|| {
                    if s.transcript_media_status(&item.sha256) == MediaStatus::Failed {
                        "No longer stored".to_owned()
                    } else {
                        "Loading".to_owned()
                    }
                }))
                .font(k.ty.small)
                .color(c.text_muted)
                .single_line(),
            ),
    };

    let body = body
        .matched(format!("media-{}", item.sha256))
        .matched_crop()
        .matched_motion(crate::motion::ACCORDION);
    let (body, zoomed) = match natural {
        Some(size) if mobile => viewer_zoom(s, body, size, [image_w, max_h]),
        _ => (body.animated_changes(), false),
    };
    let bar = row()
        .key("conv-media-viewer-bar")
        .w_full()
        .min_w(0.0)
        .max_w(max_w)
        .self_center()
        .gap(10.0)
        .center_y()
        .child(
            text(if total > 1 {
                format!("{} / {} · {title}", viewer.index + 1, total)
            } else {
                title
            })
            .font(k.ty.small)
            .color(c.text_soft)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
        )
        .child(viewer_close_button());

    let stage = row().key("conv-media-viewer-stage").w_full().min_w(0.0).gap(12.0).center_y();
    let body = row().grow(1.0).min_w(0.0).center().child(body);
    let stage = if total > 1 && !zoomed {
        let prev =
            viewer_step_button("conv-media-prev", &icons::CHEVRON_LEFT, "Previous image", -1);
        let next = viewer_step_button("conv-media-next", &icons::CHEVRON_RIGHT, "Next image", 1);
        if mobile {
            stage
                .child(body)
                .child(prev.pin(Some(20.0), None, None, None).wheel_passes_below())
                .child(next.pin(None, None, Some(20.0), None).wheel_passes_below())
        } else {
            stage.child(prev).child(body).child(next)
        }
    } else {
        stage.child(body)
    };

    Some(
        crate::motion::apply_backdrop(col())
            .key("conv-media-viewer")
            .role("dialog")
            .label("Image viewer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .w_full()
            .h_full()
            .fill(Color::BLACK.alpha(0.90))
            .center()
            .px(if mobile { 0.0 } else { 28.0 })
            .py(if mobile { 16.0 } else { 24.0 })
            .gap(12.0)
            .focusable(true)
            .autofocus()
            .modal_tx(true, |st: &mut AppState, tx| {
                tx.animated();
                st.close_media_viewer();
            })
            .on_escape(|st: &mut AppState, tx| {
                tx.animated();
                st.close_media_viewer();
            })
            .on_key(|st: &mut AppState, ev: &KeyEvent, tx| match ev.key {
                Key::Left => {
                    tx.instant();
                    st.step_media_viewer(-1);
                    true
                }
                Key::Right => {
                    tx.instant();
                    st.step_media_viewer(1);
                    true
                }
                _ => false,
            })
            .child(viewer_backdrop(
                el().key("conv-media-viewer-top").grow(1.0).w_full(),
                mobile,
            ))
            .child(
                col()
                    .key("conv-media-viewer-content")
                    .w_full()
                    .max_w(if mobile { window_w } else { max_w })
                    .self_center()
                    .gap(12.0)
                    .child(bar)
                    .child(stage),
            )
            .child(viewer_backdrop(
                el().key("conv-media-viewer-bottom").grow(1.0).w_full(),
                mobile,
            )),
    )
}

fn viewer_zoom(s: &AppState, image: El, content: [f32; 2], viewport: [f32; 2]) -> (El, bool) {
    let mut geom = ZoomPanGeom {
        content,
        viewport,
        min_scale: 0.0,
        ..Default::default()
    };
    geom.min_scale = geom.fit_scale();
    s.with_media_zoom(|zoom| {
        let (scale, [x, y]) = zoom.measure(geom);
        let zoomed = scale > geom.min_scale;
        let mut image = image
            .absolute(x, y)
            .size(content[0] * scale, content[1] * scale)
            .live_offset(zoom.pan_live_binding());
        if zoom.fitted() {
            image = image.animated_changes();
        }
        let mut pane = el()
            .key("conv-media-viewer-zoom")
            .size(viewport[0], viewport[1])
            .clip_soft(0.0)
            .on_magnify(|st: &mut AppState, e, tx| {
                st.with_media_zoom(|zoom| zoom.handle_magnify(e, tx))
            });
        if zoom.overflows() {
            pane = pane.on_drag(|st: &mut AppState, d, tx| {
                st.with_media_zoom(|zoom| zoom.handle_drag(d, tx));
            });
        } else if !zoomed {
            pane = viewer_backdrop(pane, true);
            image = image.on_background_press(rune::TxHandler::any(|tx| tx.live_only()));
        }
        (pane.child(image), zoomed)
    })
}

fn viewer_backdrop(el: El, mobile: bool) -> El {
    let close = |st: &mut AppState, tx: &mut rune::Tx| {
        tx.animated();
        st.close_media_viewer();
    };
    if mobile {
        // Rune suppresses a press past touch slop when the surface handles drags.
        el.on_background_press(close).on_drag_any(|_, tx| tx.live_only())
    } else {
        el.on_press(close)
    }
}

fn viewer_close_button() -> El {
    let c = ds::c();
    row()
        .key("conv-media-close")
        .role("button")
        .label("Close image viewer")
        .help("Close")
        .focusable(true)
        .w(32.0)
        .h(32.0)
        .radius(r::FULL)
        .center()
        .fill(c.surface.alpha(0.80))
        .hover_fill(c.muted)
        .press_scale(0.95)
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.animated();
            st.close_media_viewer();
        })
        .child(icon(&icons::CLOSE, 16.0).color(c.text_soft))
}

fn viewer_step_button(
    key: &'static str,
    glyph: &'static Icon,
    label: &'static str,
    delta: isize,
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
        .radius(r::FULL)
        .center()
        .fill(c.surface.alpha(0.80))
        .hover_fill(c.muted)
        .press_scale(0.95)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.step_media_viewer(delta);
        })
        .child(icon(glyph, 18.0).color(c.text_soft))
}

/// On phones, move from a completed answer to another waiting family.
fn next_waiting_pill(s: &AppState) -> Option<El> {
    let c = ds::c();
    let waiting = s.next_waiting_session()?;
    let root = s.family_root_id(&waiting.id);
    let title = s
        .sessions
        .iter()
        .find(|entry| entry.id == root)
        .unwrap_or(waiting)
        .title
        .clone();
    Some(
        row()
            .key("next-waiting-pill")
            .role("button")
            .focusable(true)
            .label(format!("Next waiting: {title}"))
            .w_full()
            .h(36.0)
            .px(10.0)
            .gap(8.0)
            .radius(r::MD)
            .center_y()
            .fill(c.warning.alpha(0.12))
            .border(1.0, c.warning.alpha(0.28))
            .hover_fill(c.warning.alpha(0.18))
            .press_scale(0.98)
            .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                st.jump_to_next_waiting();
            })
            .child(components::status_dot(waiting.activity))
            .child(
                text(format!("Next waiting · {title}"))
                    .font(ty::compact_125())
                    .color(c.amber_badge)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(c.amber_badge)),
    )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::state::{AppState, MobileScreen, SessionEntry, Tab};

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

    #[test]
    fn correctness_width_changes_the_rendered_transcript_and_header() {
        use patterm_protocol::settings::ConversationWidth;
        let mut app = AppState::demo();
        app.tab = Tab::Conversation;
        app.settings_set_conversation_width(ConversationWidth::Narrow);
        let mut rt = Runtime::new(app, crate::views::view, (1600.0, 900.0), Env::new(true, 1.0));
        settle(&mut rt);
        for key in ["conv-transcript-col", "conv-header"] {
            assert_eq!(find(&rt, key).unwrap().target[2], 680.0);
        }
        rt.update(|s, _| s.settings_set_conversation_width(ConversationWidth::Wide));
        settle(&mut rt);
        for key in ["conv-transcript-col", "conv-header"] {
            assert_eq!(find(&rt, key).unwrap().target[2], 1040.0);
        }

        // Wide tables and media: the transcript widens to the breakout column, a top-level
        // table spans it and the prose and footer keep to the reading column, centred.
        use patterm_protocol::settings::ConversationBreakout;
        let reply = "Intro paragraph.\n\n| Setting | Effect |\n|---|---|\n| Breakout | Wider tables |\n\nAfter the table.";
        rt.update(|s, _| {
            let mut row = s
                .messages
                .iter()
                .rev()
                .find(|m| {
                    m.role == patterm_protocol::conversation::Role::Assistant
                        && m.kind == patterm_protocol::conversation::MessageKind::Text
                })
                .expect("demo reply")
                .clone();
            row.id = "breakout-reply".into();
            row.text = reply.into();
            row.streaming = false;
            s.messages.push(row);
            s.settings_set_conversation_width(ConversationWidth::Narrow);
            s.settings_set_conversation_breakout(ConversationBreakout::Wider);
        });
        settle(&mut rt);
        let col = find(&rt, "conv-transcript-col").unwrap().target;
        // `62.5rem` of breakout plus the column's two 16px gutters.
        assert_eq!(col[2], 1032.0, "narrow breakout column");
        assert_eq!(find(&rt, "conv-header").unwrap().target[2], 680.0);
        let table = find(&rt, "reply-part-breakout-reply-1").expect("table part").target;
        let intro = find(&rt, "reply-part-breakout-reply-0").expect("prose part").target;
        assert_eq!(table[2], 1000.0, "table spans the breakout width");
        assert_eq!(intro[2], 680.0 - 32.0, "prose keeps the reading column's width");
        let centre = |r: [f32; 4]| r[0] + r[2] / 2.0;
        assert!((centre(table) - centre(intro)).abs() < 0.5, "{table:?} {intro:?}");
        // The split reply is still one selection, as the unsplit reply is: Select All after
        // a click in the intro takes the table and the prose after it. A tall window keeps
        // the transcript unscrolled.
        rt.set_viewport((1600.0, 3000.0), 1.0);
        settle(&mut rt);
        let first = find(&rt, "reply-part-breakout-reply-0").expect("prose part").rect;
        rt.pointer_down(first[0] + 20.0, first[1] + first[3] / 2.0);
        rt.pointer_up(first[0] + 20.0, first[1] + first[3] / 2.0);
        settle(&mut rt);
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('a'),
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
        });
        settle(&mut rt);
        let all = rt.selected_text().unwrap_or_default();
        for part in ["Intro paragraph.", "Wider tables", "After the table."] {
            assert!(all.contains(part), "{part} in {all:?}");
        }

        rt.set_viewport((1600.0, 900.0), 1.0);

        // Off keeps every row, tables included, to the reading column.
        rt.update(|s, _| s.settings_set_conversation_breakout(ConversationBreakout::Off));
        settle(&mut rt);
        assert_eq!(find(&rt, "conv-transcript-col").unwrap().target[2], 680.0);
        assert!(find(&rt, "reply-part-breakout-reply-1").is_none());

        // A phone narrower than the reading column keeps the table inside the viewport.
        rt.update(|s, _| {
            s.settings_set_conversation_breakout(ConversationBreakout::Full);
            s.mobile_screen = MobileScreen::Detail;
        });
        rt.set_viewport((390.0, 844.0), 1.0);
        settle(&mut rt);
        let table = find(&rt, "reply-part-breakout-reply-1").expect("phone table").target;
        assert!(table[0] >= 0.0 && table[0] + table[2] <= 390.0, "{table:?}");
    }

    #[test]
    fn phone_context_chips_stay_on_one_scrolling_row() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        rt.update(|s, _| s.ensure_session_context_loaded());
        settle(&mut rt);

        let chips: Vec<[f32; 4]> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("conv-chip-")))
            .map(|e| e.target)
            .collect();
        assert!(chips.len() >= 4, "worktrees, todos, scratchpads and +: {chips:?}");
        for chip in &chips {
            assert!((chip[1] - chips[0][1]).abs() < 0.5, "one row: {chips:?}");
            assert_eq!(chip[3], 32.0, "h-8 phone chips");
        }
        let [_, _, w, h] = find(&rt, "conv-context-chips-scroll").expect("scroll row").target;
        assert!((h - 32.0).abs() < 0.5, "a single 32px row: {h}");
        assert!(w <= 390.0);
    }

    #[test]
    fn desktop_context_chips_still_wrap_without_a_scroller() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(find(&rt, "conv-context-chips").is_some());
        assert!(find(&rt, "conv-context-chips-scroll").is_none());
    }

    #[test]
    fn transcript_images_open_a_safe_viewer() {
        use crate::state::images::MediaItem;
        use patterm_protocol::conversation::Snapshot;

        const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "revision": 1,
            "status": "idle",
            "messages": [{
                "id": "m1",
                "role": "assistant",
                "kind": "tool",
                "text": "",
                "tool": {
                    "name": "Read",
                    "images": [{ "type": "image", "sha256": SHA, "mime": "image/png", "size": 68 }]
                }
            }],
            "permissions": [],
            "questions": [],
            "forms": [],
            "tasks": [],
            "queue": [],
            "controls": { "selectors": [], "commands": [] }
        }))
        .expect("fixture snapshot");

        let mut app = AppState::demo();
        app.tab = Tab::Conversation;
        app.messages = snapshot
            .messages
            .iter()
            .cloned()
            .map(|m| crate::state::chat_row::from_message(m, false))
            .collect();
        app.conversation.snapshot = Some(snapshot);
        let mut rt = Runtime::new(app, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);

        assert!(find(&rt, "conv-media").is_none());
        // A collapsed group still shows its tools' images (`groupImages`); opening it moves
        // them onto the call.
        assert!(find(&rt, "tool-image-m1-0").is_none());
        // Off: a 4:3 frame 160 high while the image's size is unknown, never zero-sized.
        let frame = find(&rt, "grp-images-m1-0").expect("group image").target;
        assert_eq!((frame[2], frame[3]), (213.0, 160.0), "{frame:?}");
        tap(&mut rt, "hdr-grp-m1");
        assert!(find(&rt, "tool-image-m1-0").is_some());
        assert!(find(&rt, "grp-images-m1-0").is_none());
        tap(&mut rt, "hdr-grp-m1");
        assert!(find(&rt, "tool-image-m1-0").is_none());
        assert!(find(&rt, "conv-media-viewer").is_none());

        let items = vec![
            MediaItem {
                sha256: SHA.to_owned(),
                name: Some("shot.png".into()),
                width: Some(1),
                height: Some(1),
                caption: None,
            },
            MediaItem {
                sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                name: Some("second.png".into()),
                width: None,
                height: None,
                caption: None,
            },
        ];
        rt.update(|s, _| s.open_media_viewer(items, 0));
        settle(&mut rt);
        assert!(find(&rt, "conv-media-viewer").is_some());
        assert!(find(&rt, "conv-media-next").is_some(), "two images can step");
        tap(&mut rt, "conv-media-next");
        assert!(find(&rt, "conv-media-viewer").is_some());
        tap(&mut rt, "conv-media-close");
        assert!(find(&rt, "conv-media-viewer").is_none());
    }

    /// A resumed conversation starts with only saved messages, and its place among them moves
    /// while the history import catches up or its agent restarts.
    #[test]
    fn a_resumed_conversation_loads_its_saved_messages_unasked() {
        use patterm_protocol::agents::AgentConversation;
        let mut app = AppState::demo();
        app.tab = Tab::Conversation;
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:1".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = crate::state::ConnState::Live;
        let process = app.active_agent_process_id().expect("demo agent").to_owned();
        let mut snapshot = crate::state::conversation::ConversationUiState::demo_interactive()
            .snapshot
            .expect("demo snapshot");
        snapshot.messages.clear();
        snapshot.queue.clear();
        app.messages.clear();
        let mut rt = Runtime::new(app, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        for (step, epoch, cursor) in [
            ("on opening", "first", "c0"),
            ("once its place has moved", "first", "c1"),
            ("once its agent has restarted", "second", "c1"),
        ] {
            snapshot.history_cursor = Some(cursor.into());
            snapshot.revision += 1;
            let conv = AgentConversation {
                process_id: process.clone(),
                epoch: epoch.into(),
                harness: "claude".into(),
                capabilities: None,
                snapshot: snapshot.clone(),
            };
            rt.update(move |s, _| s.apply_conversation(conv));
            settle(&mut rt);
            settle(&mut rt);
            assert!(rt.state.conversation.older.pending.is_some(), "it asks {step}");
        }
        rt.update(|s, tx| {
            s.on_net_event(
                crate::net::NetEvent::Disconnected {
                    reason: "gone".into(),
                },
                tx,
            );
        });
        settle(&mut rt);
        assert!(rt.state.conversation.older.pending.is_none());
        rt.update(|s, _| s.conn = crate::state::ConnState::Live);
        settle(&mut rt);
        settle(&mut rt);
        assert!(
            rt.state.conversation.older.pending.is_some(),
            "it asks once reconnected"
        );
    }

    #[test]
    fn images_on_earlier_pages_show_as_thumbnails() {
        use patterm_protocol::conversation::{Message, MessageKind, Role};
        for (size, mobile, side) in [
            ((1280.0, 800.0), false, 112.0),
            ((390.0, 844.0), true, 96.0),
        ] {
            let mut app = AppState::demo();
            app.tab = Tab::Conversation;
            if mobile {
                app.mobile_screen = MobileScreen::Detail;
            }
            let mut message = Message::new("old", Role::User, MessageKind::Text, "look");
            for name in ["kept.png", "unstored.png"] {
                let mut image = serde_json::json!({ "type": "image", "name": name });
                if name == "kept.png" {
                    image["sha256"] = format!("workstation:{}", "a".repeat(64)).into();
                }
                message.attachments.push(image.as_object().unwrap().clone());
            }
            app.messages.clear();
            app.conversation.older.rows =
                vec![crate::state::chat_row::from_message(message, false)];
            let mut rt = Runtime::new(app, crate::views::view, size, Env::new(true, 1.0));
            settle(&mut rt);
            let [.., w, h] = find(&rt, "attachment-old-0").expect("thumbnail").rect;
            assert_eq!((w, h), (side, side), "its place is fixed before it loads");
            let [.., h] = find(&rt, "attachment-old-1").expect("chip").rect;
            assert!(h < side, "an image the server never stored keeps its name chip");
        }
    }

    #[test]
    fn copying_a_prompt_leaves_out_its_video_note_but_not_a_quoted_one() {
        use patterm_protocol::conversation::{Message, MessageKind, Role};
        let note = "[Attached video \"clip.mp4\" (video/mp4, 18 KiB) is saved at /data/uploads/0123abcd-0123-4abc-8abc-0123456789ab-clip.mp4. Patterm can't pass video to you directly, so open that file with your own tools, such as ffprobe for its details or ffmpeg to extract frames to look at.]";
        let quoted = format!("why does it say {note} here?");
        for (text, copied) in [
            (format!("watch this {note}"), "watch this"),
            (quoted.clone(), quoted.as_str()),
        ] {
            let mut app = AppState::demo();
            app.tab = Tab::Conversation;
            let message = Message::new("sent", Role::User, MessageKind::Text, text);
            app.messages = vec![crate::state::chat_row::from_message(message, false)];
            let mut rt =
                Runtime::new(app, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
            let clipboard = rune::clipboard::memory();
            rt.use_clipboard(&clipboard);
            settle(&mut rt);
            tap(&mut rt, "footer-sent-copy");
            assert_eq!(clipboard.text().as_ref().map(|t| t.as_str()), Some(copied));
        }
    }

    #[test]
    fn phone_header_more_opens_agent_actions() {
        let mut state = AppState::demo();
        state.tab = Tab::Conversation;
        state.mobile_screen = MobileScreen::Detail;
        let mut rt = Runtime::new(state, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);

        let [_, _, w, h] = find(&rt, "conv-more").expect("⋯ button").target;
        assert_eq!((w, h), (44.0, 44.0));
        let [_, _, _, chip_h] = find(&rt, "conv-chip-worktrees").expect("worktrees chip").target;
        assert_eq!(chip_h, 32.0, "phone chips are h-8");

        tap(&mut rt, "conv-more");
        assert!(find(&rt, "conv-more-context").is_some());
        tap(&mut rt, "conv-more-close");
        assert!(
            find(&rt, "conv-more-context").is_none(),
            "choosing an action closes the sheet"
        );
        assert!(rt.state.shell.confirm.is_some(), "Close agent asks first");
    }

    /// The managed browser: its chip appears once the agent's browser runs, with a dot
    /// while the agent needs the user; it opens the peek with the request's Done and
    /// Decline, and the close button and Escape dismiss it. A disconnected client sends
    /// nothing: Done stays local and the peek never acts on its own.
    #[test]
    fn browser_chip_opens_a_peek_with_help_controls() {
        use patterm_protocol::browser::{
            BrowserHelpRequest, BrowserState, BrowserTab, ChromeInstallState,
        };
        let seeded = || {
            let mut app = AppState::demo();
            app.tab = Tab::Conversation;
            let process = app.active_agent_process_id().expect("demo agent").to_owned();
            app.browser.watched = Some(process.clone());
            app.browser.state = Some(BrowserState {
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
                help: Some(BrowserHelpRequest {
                    reason: "Solve the CAPTCHA".into(),
                    requested_at: "2026-12-14T10:00:00Z".into(),
                }),
            });
            (app, process)
        };
        let (app, process) = seeded();
        // Too narrow for a tile, so it opens as a sheet.
        let mut rt = Runtime::new(app, crate::views::view, (900.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(
            find(&rt, "conv-chip-browser").is_some(),
            "running browser shows its chip"
        );
        assert!(
            find(&rt, "conv-chip-browser-help").is_some(),
            "help request marks the chip"
        );
        assert!(find(&rt, "browser-peek").is_none());

        tap(&mut rt, "conv-chip-browser");
        assert_eq!(rt.state.browser.process.as_deref(), Some(process.as_str()));
        for key in [
            "browser-peek-panel",
            "browser-help",
            "browser-help-done",
            "browser-help-decline",
            "browser-tabs-trigger",
            "browser-open-external",
            "browser-placeholder",
        ] {
            assert!(find(&rt, key).is_some(), "{key}");
        }
        let panel = find(&rt, "browser-peek-panel").unwrap().target;
        assert!(panel[0] + panel[2] <= 900.5 && panel[2] <= 765.5, "{panel:?}");

        tap(&mut rt, "browser-help-done");
        assert!(!rt.state.browser.finishing, "nothing is sent without a live socket");
        assert!(
            rt.state.browser.state.as_ref().unwrap().help.is_some(),
            "only the server clears help"
        );

        tap(&mut rt, "browser-close");
        assert!(find(&rt, "browser-peek-panel").is_none());
        assert!(rt.state.browser.process.is_none());

        tap(&mut rt, "conv-chip-browser");
        assert!(find(&rt, "browser-peek-panel").is_some());
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        settle(&mut rt);
        assert!(find(&rt, "browser-peek-panel").is_none(), "Escape closes the peek");

        // A phone fills the screen with it.
        let (app, _) = seeded();
        let mut rt = Runtime::new(app, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            s.mobile_screen = MobileScreen::Detail;
            s.open_browser_peek(None);
        });
        settle(&mut rt);
        let panel = find(&rt, "browser-peek-panel").expect("phone peek").target;
        assert_eq!(panel[2], 390.0);
    }

    /// A local agent's browser can be opened by hand before it runs, from `+` on a
    /// desktop and the `⋯` sheet on a phone. Showing the thread or the peek sends no
    /// control and starts nothing; a page opens only when the user submits an address,
    /// and the server's controller check still decides. Paired and ended agents offer
    /// no browser, and the phone sheet keeps the server's terminal.
    #[test]
    fn inactive_browser_opens_by_hand_and_only_the_user_starts_it() {
        use crate::state::browser::Control;
        use patterm_protocol::browser::{BrowserState, ChromeInstallState};
        let stopped = || BrowserState {
            running: false,
            headed: false,
            version: None,
            install: ChromeInstallState::Absent,
            tabs: vec![],
            active_target_id: None,
            help: None,
        };
        let seeded = |phone: bool| {
            let mut app = AppState::demo();
            app.tab = Tab::Conversation;
            if phone {
                app.mobile_screen = MobileScreen::Detail;
            }
            let process = app.active_agent_process_id().expect("demo agent").to_owned();
            app.browser.watched = Some(process.clone());
            app.browser.state = Some(stopped());
            app.conn = crate::state::ConnState::Live;
            (app, process)
        };

        // Desktop: no chip while stopped, but `+` offers the browser.
        let (app, process) = seeded(false);
        let mut rt = Runtime::new(app, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        assert!(
            find(&rt, "conv-chip-browser").is_none(),
            "the chip waits for a running browser"
        );
        tap(&mut rt, "conv-chip-add");
        tap(&mut rt, "ctx-add-browser");
        assert_eq!(rt.state.browser.process.as_deref(), Some(process.as_str()));
        assert!(find(&rt, "browser-peek-panel").is_some());
        assert!(find(&rt, "browser-placeholder").is_some());
        assert!(find(&rt, "browser-address").is_some());
        settle(&mut rt);
        assert!(
            rt.state.browser.sent_log.is_empty(),
            "viewing sends no control: {:?}",
            rt.state.browser.sent_log
        );
        assert!(rt.state.browser.open_url.is_none());

        // The user's own address opens the page, as the agent's controller.
        rt.update(|s, _| {
            s.browser.address = rune::TextEdit::new("localhost:5173");
            s.browser_go();
        });
        settle(&mut rt);
        let log = &rt.state.browser.sent_log;
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(matches!(log[0].0, Control::Navigate));
        assert_eq!(log[0].1["url"], "http://localhost:5173");
        assert_eq!(log[0].1["process_id"], process.as_str());

        // An observer is refused by the server and told to take control; nothing queued
        // behind the refusal is sent.
        rt.update(|s, _| {
            s.browser.sending = Some(41);
            s.browser_on_net_reply(
                &format!("browser:control:41:{process}"),
                false,
                None,
                Some("Take control of this agent first".into()),
            );
        });
        settle(&mut rt);
        assert_eq!(
            rt.state.browser.error.as_deref(),
            Some("Take control of this agent to use its browser.")
        );
        assert!(find(&rt, "browser-error").is_some());
        assert_eq!(rt.state.browser.sent_log.len(), 1);

        // Disconnected, the address goes nowhere.
        rt.update(|s, _| {
            s.conn = crate::state::ConnState::Connecting;
            s.browser.sending = None;
            s.browser_go();
        });
        assert_eq!(rt.state.browser.sent_log.len(), 1, "nothing sent without the socket");

        // Phone: the ⋯ sheet offers the browser beside the server's terminal.
        let (mut app, process) = seeded(true);
        let session = app.active_session().unwrap().process_id.clone();
        let pty = app.processes.first().map(|p| p.pty_process_id.clone());
        if let Some(p) = app.processes.first_mut() {
            p.owner_process_id = Some(session);
        }
        let mut rt = Runtime::new(app, crate::views::view, (390.0, 844.0), Env::new(true, 1.0));
        settle(&mut rt);
        tap(&mut rt, "conv-more");
        assert!(find(&rt, "conv-more-browser").is_some());
        if pty.is_some() {
            assert!(
                find(&rt, "conv-more-terminal").is_some(),
                "the server's terminal stays reachable"
            );
        }
        tap(&mut rt, "conv-more-browser");
        assert_eq!(rt.state.browser.process.as_deref(), Some(process.as_str()));
        assert_eq!(find(&rt, "browser-peek-panel").expect("phone peek").target[2], 390.0);
        assert!(
            rt.state.browser.sent_log.is_empty(),
            "opening the sheet starts nothing"
        );

        // Paired and ended agents offer no browser anywhere.
        for (label, edit) in [
            (
                "paired",
                Box::new(|s: &mut SessionEntry| {
                    s.process_id = format!("workstation:{}", s.process_id)
                }) as Box<dyn Fn(&mut SessionEntry)>,
            ),
            ("ended", Box::new(|s: &mut SessionEntry| s.status = "exited".into())),
        ] {
            for phone in [false, true] {
                let (mut app, _) = seeded(phone);
                let id = app.selected_session_id.clone().unwrap();
                edit(app.sessions.iter_mut().find(|s| s.id == id).unwrap());
                let size = if phone {
                    (390.0, 844.0)
                } else {
                    (1280.0, 800.0)
                };
                let mut rt = Runtime::new(app, crate::views::view, size, Env::new(true, 1.0));
                settle(&mut rt);
                assert!(!rt.state.browser_openable(), "{label}");
                if phone {
                    tap(&mut rt, "conv-more");
                    assert!(find(&rt, "conv-more-browser").is_none(), "{label}");
                } else {
                    tap(&mut rt, "conv-chip-add");
                    assert!(find(&rt, "ctx-add-worktree").is_some());
                    assert!(find(&rt, "ctx-add-browser").is_none(), "{label}");
                }
                assert!(
                    rt.state.browser.process.is_none() && rt.state.browser.sent_log.is_empty(),
                    "{label}"
                );
            }
        }
    }

    /// Input reaches the agent's page only once a frame is on screen. On a phone a tap is
    /// one click and a swipe scrolls the page without clicking; a mouse press and release
    /// is a click at the mapped page point (`PeekBrowser.vue`).
    #[test]
    fn browser_frame_takes_taps_swipes_and_clicks() {
        use base64::Engine as _;
        use patterm_protocol::browser::{BrowserState, ChromeInstallState};
        use rune::TouchPhase;
        use serde_json::Value;
        let jpeg = base64::engine::general_purpose::STANDARD.decode(
            "/9j/4AAQSkZJRgABAgAAAQABAAD//gAPTGF2YzYzLjEuMTAyAP/bAEMACBQUFxQXGxsbGxsbIB4gISEhICAgICEhISQkJCoqKiQkJCEhJCQoKCoqLi8uKysqKy8vMjIyPDw5OUZGSFZWZ//EAEwAAQEAAAAAAAAAAAAAAAAAAAAGAQEBAAAAAAAAAAAAAAAAAAAFBhABAAAAAAAAAAAAAAAAAAAAABEBAAAAAAAAAAAAAAAAAAAAAP/AABEIAAwAEAMBIgACEQADEQD/2gAMAwEAAhEDEQA/AJsBRAX/2Q==",
        ).unwrap();
        let types = |log: &[(crate::state::browser::Control, Value)]| -> Vec<String> {
            log.iter()
                .map(|(_, args)| {
                    args.pointer("/input/type").and_then(Value::as_str).unwrap_or("").to_owned()
                })
                .collect()
        };
        for phone in [true, false] {
            let mut app = AppState::demo();
            app.tab = Tab::Conversation;
            if phone {
                app.mobile_screen = MobileScreen::Detail;
            }
            let process = app.active_agent_process_id().expect("demo agent").to_owned();
            app.browser.watched = Some(process);
            app.browser.state = Some(BrowserState {
                running: true,
                headed: false,
                version: None,
                install: ChromeInstallState::Absent,
                tabs: vec![],
                active_target_id: None,
                help: None,
            });
            app.open_browser_peek(None);
            // Nothing is sent before a frame shows.
            app.conn = crate::state::ConnState::Live;
            assert!(!app.browser_input(
                patterm_protocol::browser::BrowserInput::Text { text: "x".into() },
                false
            ));
            let image = app.images.load(jpeg.clone());
            assert_eq!(image.wait().ok(), Some([16, 12]));
            app.browser.frame = Some(image);
            app.browser.frame_size = [1280, 960];
            let size = if phone {
                (390.0, 844.0)
            } else {
                (1280.0, 800.0)
            };
            let mut rt = Runtime::new(app, crate::views::view, size, Env::new(true, 1.0));
            settle(&mut rt);
            settle(&mut rt);
            let [x, y, w, h] = find(&rt, "browser-frame").expect("frame").rect;
            let (cx, cy) = (x + w * 0.5, y + h * 0.5);
            if phone {
                rt.touch(1, TouchPhase::Started, cx, cy, 1.0);
                rt.touch(1, TouchPhase::Ended, cx, cy, 1.05);
                settle(&mut rt);
                assert_eq!(
                    types(&rt.state.browser.sent_log),
                    ["mousePressed", "mouseReleased"],
                    "a tap clicks"
                );
                let (_, press) = &rt.state.browser.sent_log[0];
                let px = press.pointer("/input/x").and_then(Value::as_f64).unwrap();
                assert!((px - 640.0).abs() <= 2.0, "tap maps to the page centre: {px}");
                rt.state.browser.sent_log.clear();
                rt.touch(2, TouchPhase::Started, cx, cy, 2.0);
                for step in 1..=6 {
                    rt.touch(
                        2,
                        TouchPhase::Moved,
                        cx,
                        cy - 10.0 * step as f32,
                        2.0 + 0.016 * step as f64,
                    );
                    rt.frame(1.0 / 60.0);
                }
                rt.touch(2, TouchPhase::Ended, cx, cy - 60.0, 2.2);
                settle(&mut rt);
                let sent = types(&rt.state.browser.sent_log);
                assert!(
                    !sent.is_empty() && sent.iter().all(|t| t == "mouseWheel"),
                    "a swipe only scrolls: {sent:?}"
                );
                let down = rt
                    .state
                    .browser
                    .sent_log
                    .iter()
                    .filter_map(|(_, a)| a.pointer("/input/deltaY").and_then(Value::as_f64))
                    .sum::<f64>();
                assert!(down > 0.0, "swiping up scrolls the page down: {down}");
            } else {
                rt.pointer_down(cx, cy);
                rt.pointer_up(cx, cy);
                settle(&mut rt);
                // A hovering mouse may also send moves; the click is a press then a release.
                let sent: Vec<String> = types(&rt.state.browser.sent_log)
                    .into_iter()
                    .filter(|t| t != "mouseMoved")
                    .collect();
                assert_eq!(sent, ["mousePressed", "mouseReleased"]);
                rt.state.browser.sent_log.clear();
                assert!(find(&rt, "browser-caret").is_some(), "it asks for native pastes");
                rt.paste("typed elsewhere");
                settle(&mut rt);
                let pasted = rt.state.browser.sent_log.last().expect("the paste");
                assert_eq!(pasted.1["input"]["text"], "typed elsewhere");
            }
            assert!(
                rt.state.browser.sent_log.iter().all(|(control, args)| {
                    *control == crate::state::browser::Control::Input
                        && args["process_id"] == rt.state.active_agent_process_id().unwrap()
                }),
                "only input, for the shown agent"
            );
        }
    }
}
