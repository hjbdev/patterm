//! Message bodies: Markdown and plain text with working links, code Copy buttons, and the
//! phone's link sheet.

use std::rc::Rc;

use rune::{El, Link, PointerPress, Span, Tx, col, icon, row, text};

use crate::components::bottom_sheet;
use crate::ds::{self, icons, r, ty};
use crate::state::AppState;
use crate::views::transcript;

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
    let framed = Rc::new(move |card: El, copy: String, source: &str| {
        let button = transcript::copy_icon(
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

/// Byte ranges of standalone `http://` and `https://` web addresses in plain message text.
pub(super) fn url_ranges(body: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    if !body.contains("://") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut offset = 0;
    for part in body.split_inclusive(char::is_whitespace) {
        let start = offset;
        offset += part.len();
        let url = part.trim_end().trim_end_matches([',', '.', ';', '!']);
        if url.starts_with("https://") || url.starts_with("http://") {
            out.push((start..start + url.len(), url));
        }
    }
    out
}

/// User messages stay plain text. Mark standalone web addresses without parsing Markdown.
pub fn message_text(body: &str, mobile: bool) -> El {
    let mut label = text(body.to_owned());
    let urls = url_ranges(body);
    if urls.is_empty() {
        return label;
    }
    let mut spans = Vec::with_capacity(urls.len());
    for (range, url) in urls {
        label = label.link(Link::new(range.clone(), url.to_owned()));
        spans.push(Span::new(range.start, range.end).underline(ds::c().primary));
    }
    let label = label.spans(spans).on_link(open_link);
    if mobile || cfg!(target_os = "android") {
        label.on_link_secondary(show_link)
    } else {
        label
    }
}

pub(super) fn open_link(st: &mut AppState, url: &str, tx: &mut Tx) {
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

pub(super) fn show_link(st: &mut AppState, url: &str, _: PointerPress, _: &mut Tx) {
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
