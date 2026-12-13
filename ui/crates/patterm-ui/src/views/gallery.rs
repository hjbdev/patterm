//! The project's imported conversation images. Keep the source link separate
//! from the image so viewing a thumbnail never navigates away from the gallery.
use crate::{
    components::forms,
    ds::{r, ty},
    state::{
        AppState, Tab,
        context::ProjectPageKind,
        gallery::{Item, PAGE},
    },
    theme,
};
use rune::{El, ScrollSpec, SurfaceFit, col, el, row, text};
use rune_kit::Kit;

fn action(key: &str, label: &str, click: impl Fn(&mut AppState) + 'static) -> El {
    let c = theme::c();
    row()
        .key(key.to_owned())
        .label(label.to_owned())
        .role("button")
        .focusable(true)
        .h(34.)
        .px(10.)
        .center_y()
        .radius(r::MD)
        .hover_fill(c.muted.alpha(0.6))
        .on_press(click)
        .child(
            text(label.to_owned())
                .font(ty::ui_row())
                .color(c.primary)
                .truncate(),
        )
}

fn picture(item: &Item) -> El {
    if let Some(img) = &item.image
        && img.error().is_none()
    {
        return el()
            .grow(1.)
            .min_h(0.)
            .w_full()
            .pixels_fit(img.pixels(), SurfaceFit::Fit);
    }
    text(if item.unavailable || item.image.is_some() {
        "Image unavailable"
    } else {
        "Loading…"
    })
    .font(ty::compact())
    .color(theme::c().text_muted)
    .grow(1.)
}

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let g = &s.gallery;
    if let Some(index) = g.selected
        && let Some(item) = g.items.get(index)
    {
        let id = item.conversation_id.clone();
        return col()
            .key("media-detail")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(12.)
            .gap(10.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(action("media-close", "Back to images", |st| {
                        st.gallery.selected = None
                    }))
                    .child(action("media-source", "Open conversation", move |st| {
                        st.context.page = ProjectPageKind::History;
                        st.open_tab(Tab::ProjectPages);
                        st.open_history(&id);
                    })),
            )
            .child(picture(item).role("img").label(item.label().to_owned()))
            .child(
                text(item.label().to_owned())
                    .font(ty::ui_row())
                    .color(c.primary)
                    .truncate(),
            );
    }
    let filters = forms::segmented_tabs(
        &["All", "Pasted", "Viewed"],
        Some(g.filter),
        "Show images",
        |st: &mut AppState, i, _| st.load_gallery(i, 0),
        k,
    );
    let mut body = col()
        .key("media-list")
        .w_full()
        .max_w(1024.)
        .self_center()
        .padding(if mobile { 12. } else { 24. })
        .gap(12.)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(filters)
                .child(
                    text(format!(
                        "{} {}",
                        g.total,
                        if g.total == 1 { "image" } else { "images" }
                    ))
                    .font(ty::compact())
                    .color(c.text_muted),
                ),
        );
    if let Some(error) = &g.error {
        body = body
            .child(
                text(error.clone())
                    .role("alert")
                    .font(ty::ui_row())
                    .color(c.primary),
            )
            .child(action("media-retry", "Retry", |st| {
                st.load_gallery(st.gallery.filter, st.gallery.offset)
            }));
    } else if g.items.is_empty() {
        let label = if g.loading {
            "Loading…"
        } else {
            match g.filter {
                1 => "No pasted images.",
                2 => "No images viewed by agents.",
                _ => "No images in this project's conversations yet.",
            }
        };
        body = body.child(text(label).font(ty::ui_row()).color(c.text_muted));
    }
    let columns = if mobile { 3 } else { 4 };
    for (n, items) in g.items.chunks(columns).enumerate() {
        let mut line = row().w_full().gap(8.).h(if mobile { 124. } else { 174. });
        for (i, item) in items.iter().enumerate() {
            let index = n * columns + i;
            line = line.child(
                col()
                    .key(format!("media-{index}"))
                    .role("button")
                    .label(format!(
                        "{} · {}",
                        item.label(),
                        item.conversation_title
                            .as_deref()
                            .unwrap_or("Untitled conversation")
                    ))
                    .focusable(true)
                    .grow(1.)
                    .min_w(0.)
                    .w(0.)
                    .h_full()
                    .gap(5.)
                    .padding(6.)
                    .radius(r::MD)
                    .fill(c.muted.alpha(0.25))
                    .hover_fill(c.muted.alpha(0.55))
                    .on_press(move |st: &mut AppState| st.gallery.selected = Some(index))
                    .child(picture(item))
                    .child(
                        text(item.label().to_owned())
                            .font(ty::compact())
                            .color(c.primary)
                            .truncate(),
                    )
                    .children(item.conversation_title.as_ref().map(|name| {
                        text(name.clone())
                            .font(ty::compact())
                            .color(c.text_muted)
                            .truncate()
                    })),
            );
        }
        for _ in items.len()..columns {
            line = line.child(el().w(0.).grow(1.));
        }
        body = body.child(line);
    }
    body = body.child(
        row()
            .w_full()
            .justify_between()
            .children((g.offset > 0).then(|| {
                action("media-prev", "Previous images", |st| {
                    st.load_gallery(st.gallery.filter, st.gallery.offset.saturating_sub(PAGE))
                })
            }))
            .children(
                (!g.items.is_empty() && g.offset + g.items.len() < g.total).then(|| {
                    action("media-next", "Next images", |st| {
                        st.load_gallery(
                            st.gallery.filter,
                            st.gallery.offset + st.gallery.items.len(),
                        )
                    })
                }),
            ),
    );
    col()
        .key("media-page")
        .grow(1.)
        .min_h(0.)
        .w_full()
        .scroll(ScrollSpec::default())
        .child(body)
}
