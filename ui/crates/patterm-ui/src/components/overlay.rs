//! Spring-animated popovers and mobile bottom sheets tuned 1:1 to Penpot Page 03.

use std::rc::Rc;

use crate::state::AppState;
use crate::state::telemetry::UsageTelemetryHost;
use crate::theme::icons;
use rune::{Color, El, Link, PointerPress, ScrollSpec, Span, Tx, col, el, icon, row, text};

use crate::ds::{self, r, ty};
use crate::motion;

/// Outside presses close the popover and still reach their original target.
/// When that target is the open trigger, close on down too, so release cannot
/// toggle the newly closed popover back open.
pub fn popover<S: 'static>(
    key: impl Into<String>,
    trigger: El,
    open: bool,
    close: fn(&mut S),
) -> rune_kit::Popover {
    let trigger = if open {
        trigger.on_press(close).press_on_down()
    } else {
        trigger
    };
    rune_kit::Popover::new(key)
        .trigger(trigger)
        .open(open)
        .non_blocking_dismiss(true)
        .on_close(close)
}

/// Raised popover container matching `PopoverContent.vue` (`bg-popover #1C1C1C`,
/// `1px solid #27272A`, `rounded-md` 10.8px, `shadow-md`).
pub fn popover_card(key: impl Into<String>, children: impl IntoIterator<Item = El>) -> El {
    let c = ds::c();
    motion::apply_popover(
        col()
            .key(key.into())
            .w_full()
            .padding(4.0)
            .gap(2.0)
            .radius(r::MD)
            .fill(c.popover)
            .border(1.0, c.border)
            .shadow(4.0, 14.0, Color::BLACK.alpha(0.42))
            .children(children),
    )
}

/// Mobile bottom sheet matching `ResponsiveMenu.vue` & `IntegratedControlDrawer.vue` (Penpot Page 03):
/// - `bg-background` (`#151515`), full `border-border` (`#27272A`), `rounded-t-2xl` (`16px`),
/// - centred `48×6` drag handle (`muted-foreground/40`), `18px / 600` title (no Done button).
pub fn bottom_sheet<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body_children: impl IntoIterator<Item = El>,
) -> El {
    let scroll = col()
        .key(format!("{key_prefix}-scroll"))
        .w_full()
        .min_h(0.0)
        .max_h(440.0)
        .shrink()
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .children(body_children);
    sheet_shell(key_prefix, title, bottom_pad, on_close, scroll, true, 0.65, false)
}

/// A modal bottom sheet whose body controls its own layout (for a pinned search field above a
/// scrolling list, or a listbar that scrolls itself). Dismisses on Escape, the backdrop and Back.
pub fn bottom_sheet_with_body<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body: El,
) -> El {
    let body = col().w_full().min_h(0.0).shrink().child(body);
    sheet_shell(key_prefix, title, bottom_pad, on_close, body, true, 0.65, false)
}

/// A non-modal bottom drawer that keeps focus where it is (composer `@` and `/` menus).
/// Outside presses and Escape still dismiss it, and it never traps or steals keyboard focus.
/// Its `bottom_pad` sits outside the sheet so the composer beneath stays visible and usable.
pub fn bottom_sheet_passive<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body: El,
) -> El {
    let body = col().w_full().min_h(0.0).shrink().preserve_focus_on_press(true).child(body);
    sheet_shell(key_prefix, title, bottom_pad, on_close, body, false, 0.35, true)
}

#[allow(clippy::too_many_arguments)]
fn sheet_shell<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body: El,
    modal: bool,
    backdrop_alpha: f32,
    outer_bottom: bool,
) -> El {
    let c = ds::c();
    let sheet = motion::apply_sheet(
        col()
            .key(format!("{key_prefix}-sheet"))
            .w_full()
            .max_h_full()
            .min_h(0.0)
            .shrink()
            .corners([r::R2XL, r::R2XL, 0.0, 0.0])
            .fill(c.surface)
            .border(1.0, c.border)
            .shadow(12.0, 28.0, Color::BLACK.alpha(0.55))
            .pt(10.0)
            .px(16.0)
            .pb(if outer_bottom {
                14.0
            } else {
                14.0 + bottom_pad
            })
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center()
                    .py(2.0)
                    .child(el().w(48.0).h(6.0).radius(r::FULL).fill(c.text_muted.alpha(0.40))),
            )
            .child(
                text(title.to_owned())
                    .font(ty::dialog_title())
                    .color(c.primary)
                    .min_w(0.0)
                    .single_line()
                    .truncate(),
            )
            .child(body),
    );

    let close: Rc<dyn Fn(&mut S)> = Rc::new(on_close);
    let sheet = if modal {
        sheet.on_any_press(|s: &mut S, button, press, tx| {
            s.observe_usage_press(button, press, tx);
        })
    } else {
        sheet
    };
    let close_backdrop = close.clone();
    let root = col()
        .key(format!("{key_prefix}-overlay"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .pb(if outer_bottom { bottom_pad } else { 0.0 })
        .role("dialog")
        .label(title.to_owned())
        .fill(Color::BLACK.alpha(backdrop_alpha))
        .child(
            el().key(format!("{key_prefix}-backdrop"))
                .grow(1.0)
                .w_full()
                .on_press(move |st: &mut S| close_backdrop(st)),
        )
        .child(sheet);
    let root = if modal {
        root.modal(false, move |st: &mut S| close(st))
    } else {
        root.on_escape(move |st: &mut S, tx: &mut Tx| {
            tx.instant();
            close(st);
        })
    };
    motion::apply_backdrop(root)
}

/// Links open in the default browser on every platform; without a handler Rune draws them as
/// inert text. Rune routes a stationary touch hold to the link's secondary press, cancelling
/// the tap, so phones also get the copy and open sheet. Larger non-Android windows keep the
/// standard desktop context menu.
///
/// A single newline breaks the line, as agents and chat expect.
pub fn markdown(source: &str, mobile: bool) -> rune_kit::Markdown {
    let md = rune_kit::Markdown::new(source).hard_breaks(true);
    // Handlers disable Rune's full Markdown cache. Keep it for ordinary text.
    if !(source.contains([':', '[', '<']) || source.contains("www.")) {
        return md;
    }
    let md = md.on_link_tx(open_link);
    if mobile || cfg!(target_os = "android") {
        md.on_link_secondary(show_link)
    } else {
        md
    }
}

/// Puts a Copy button on each code or diff block, shown on hover and always where there's no
/// hover (`touch`). `key` names the text among those on screen. Text without a block keeps
/// Rune's full Markdown cache.
pub fn with_code_copy(
    md: rune_kit::Markdown,
    source: &str,
    key: String,
    copied_key: Option<&str>,
    touch: bool,
) -> rune_kit::Markdown {
    if !["```", "~~~", "    "].iter().any(|mark| source.contains(mark)) {
        return md;
    }
    let copied = copied_key.filter(|copied| copied.starts_with(&key)).map(str::to_owned);
    let cache_key = (key.clone(), copied.clone(), touch);
    let framed = std::rc::Rc::new(move |card: El, copy: String, source: &str| {
        let button = super::transcript::copy_icon(
            copied.as_ref() == Some(&copy),
            copy.clone(),
            source.to_owned(),
            "Copy code",
        )
        .fill(ds::c().surface)
        .pin(None, Some(6.0), Some(6.0), None);
        col()
            .key(format!("{copy}-block"))
            .w_full()
            .min_w(0.0)
            .hover_group()
            .child(card)
            .child(if touch {
                button
            } else {
                button.group_opacity(0.0, 1.0)
            })
    });
    let (code_key, code_framed) = (key.clone(), framed.clone());
    // Diff blocks are counted apart from code blocks.
    md.code_frame_key(cache_key)
        .code_frame(move |card, code| {
            code_framed(card, format!("{code_key}-code-{}", code.index), code.source)
        })
        .diff_frame(move |card, diff| {
            framed(card, format!("{key}-diff-{}", diff.index), diff.source)
        })
}

/// User messages stay plain text. Mark standalone web addresses without parsing Markdown.
pub fn message_text(body: &str, mobile: bool) -> El {
    let mut label = text(body.to_owned());
    if !body.contains("://") {
        return label;
    }
    let mut spans = Vec::new();
    let mut offset = 0;
    for part in body.split_inclusive(char::is_whitespace) {
        let start = offset;
        offset += part.len();
        let url = part.trim_end().trim_end_matches([',', '.', ';', '!']);
        if url.starts_with("https://") || url.starts_with("http://") {
            let end = start + url.len();
            label = label.link(Link::new(start..end, url.to_owned()));
            spans.push(Span::new(start, end).underline(ds::c().primary));
        }
    }
    if spans.is_empty() {
        return label;
    }
    let label = label.spans(spans).on_link(open_link);
    if mobile || cfg!(target_os = "android") {
        label.on_link_secondary(show_link)
    } else {
        label
    }
}

fn open_link(st: &mut AppState, url: &str, tx: &mut Tx) {
    // Rune refuses anything but HTTP(S) and mail links, and opens them in a new tab without
    // an opener or referrer on the web, or in the default browser natively.
    let failed = |st: &mut AppState| {
        st.shell.feedback = Some((
            crate::state::shell::Feedback::ActionFailed(
                "Couldn’t open this link. Check your default browser or mail app.".into(),
            ),
            None,
        ));
    };
    if tx
        .open_url_redacted_then(url, move |st: &mut AppState, result, _| {
            if result.is_err() {
                failed(st);
            }
        })
        .is_err()
    {
        failed(st);
    }
}

fn show_link(st: &mut AppState, url: &str, _: PointerPress, _: &mut Tx) {
    st.link_menu = Some(url.to_owned());
}

pub fn link_hold(target: El, url: &str, mobile: bool) -> El {
    if !mobile && !cfg!(target_os = "android") {
        return target;
    }
    let url = url.to_owned();
    target.on_secondary_press(move |st: &mut AppState, press, tx| show_link(st, &url, press, tx))
}

pub fn link_sheet(url: &str, bottom: f32) -> El {
    let c = ds::c();
    let close = |st: &mut AppState| st.link_menu = None;
    let action = |key: &'static str, title: &'static str, glyph: &'static rune::Icon| {
        row()
            .key(key)
            .role("button")
            .label(title)
            .focusable(true)
            .h(48.0)
            .w_full()
            .px(10.0)
            .gap(12.0)
            .center_y()
            .radius(r::MD)
            .press_fill(c.row_active)
            .child(icon(glyph, 18.0).color(c.text_muted))
            .child(text(title).color(c.primary))
    };
    let mut items = vec![
        text(url.to_owned())
            .font(ty::body())
            .color(c.text_muted)
            .wrap_anywhere()
            .max_lines(3),
        action("link-copy", "Copy link", &icons::COPY).autofocus().on_press(
            |st: &mut AppState, tx: &mut rune::Tx| {
                if let Some(url) = st.link_menu.take() {
                    st.shell.feedback = Some((crate::state::shell::Feedback::LinkCopied, None));
                    tx.copy(url);
                }
            },
        ),
    ];
    if url.split_once(':').is_some_and(|(scheme, _)| {
        ["https", "http", "mailto"].iter().any(|s| scheme.eq_ignore_ascii_case(s))
    }) {
        items.push(action("link-open", "Open link", &icons::ARROW_UP_RIGHT).on_press(
            |st: &mut AppState, tx: &mut rune::Tx| {
                if let Some(url) = st.link_menu.take() {
                    open_link(st, &url, tx);
                }
            },
        ));
    }
    items.push(action("link-cancel", "Cancel", &icons::CHEVRON_DOWN).on_press(close));
    bottom_sheet("link-actions", "Link", bottom, close, items).modal(false, close)
}
