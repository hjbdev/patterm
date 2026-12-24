//! The feed: agents' updates and questions as one flat list, with replies
//! that go to the agent.

use patterm_protocol::feed::{FeedAuthor, FeedImage, FeedPost, FeedReply};
use patterm_protocol::projects::ProjectKind;
use rune::{El, ScrollSpec, TextStyle, col, icon, row, spacer, text};
use rune_kit::headless::Placement;
use rune_kit::{Kit, SelectOption, TextArea};

use crate::components::{self, forms, inline_select};
use crate::ds::{self, icons, r, ty};
use crate::state::feed::{ALL_PROJECTS, FeedFilter, FeedGroup, PostKey};
use crate::state::images::MediaItem;
use crate::state::usage::ago_label;
use crate::state::{AppState, ConnState, ProjectEntry};

const SCROLL: &str = "feed-scroll";
const COLUMN_W: f32 = 720.0;
const LOGO: f32 = 32.0;
const LOGO_GAP: f32 = 12.0;
/// The longest a line of a post runs.
const BODY_W: f32 = 580.0;
const IMAGE_H: f32 = 240.0;

fn body_font() -> TextStyle {
    TextStyle::new(14.5, 400.0).lh(22.0)
}

pub fn view(
    s: &AppState,
    k: &Kit,
    cx: &mut rune::Cx<AppState>,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    if let Some(viewer) = super::conversation::media_viewer(s, k, cx, mobile) {
        layer.push(viewer);
    }
    let c = ds::c();
    let feed = &s.feed;
    let mut content = col()
        .key("feed-content")
        .w_full()
        .min_w(0.0)
        .max_w(COLUMN_W)
        .gap(20.0)
        .px(if mobile { 16.0 } else { 24.0 })
        .pt(20.0)
        .pb(56.0);
    if let Some(error) = &feed.error {
        content = content.child(components::error_banner(error).key("feed-error"));
    }
    let empty = feed.projects().is_empty();
    if !empty {
        content = content.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .center_y()
                .child(filters(s).grow(1.0).w(0.0))
                .children((!mobile).then(|| project_picker(s, k, layer, false)).flatten()),
        );
    }
    for group in &feed.groups() {
        content = content.child(group_view(s, group, mobile));
    }
    if feed.count(feed.filter) == 0 {
        content = content.child(if empty && !feed.loaded() && s.conn == ConnState::Live {
            quiet("Loading…")
        } else if empty {
            components::empty_state(
                "feed-empty",
                "Nothing here yet",
                Some("Agents post here when they finish something you'd notice, or need an answer from you.".into()),
                false,
            )
        } else {
            quiet(match feed.filter {
                FeedFilter::Changes => "Nothing new.",
                FeedFilter::Fixes => "No fixes.",
                FeedFilter::Routine => "No routine work.",
                FeedFilter::Answered => "No answered questions.",
            })
        });
    }
    if feed.has_more() {
        content = content.child(
            row().w_full().center().child(
                forms::compact_outline_button(
                    "Show older posts",
                    false,
                    |st: &mut AppState| st.load_more_feed(),
                    k,
                )
                .key("feed-more"),
            ),
        );
    }
    col()
        .key("feed-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .children(mobile.then(|| mobile_header(project_picker(s, k, layer, true))))
        .child(
            col()
                .key(SCROLL)
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(col().key("feed-column").w_full().min_w(0.0).items_center().child(content)),
        )
}

fn quiet(label: &str) -> El {
    text(label.to_owned()).font(ty::ui_row()).color(ds::c().text_muted)
}

fn mobile_header(picker: Option<El>) -> El {
    let c = ds::c();
    row()
        .key("feed-header")
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(super::mobile_back_btn())
        .child(
            text("Feed")
                .font(ty::compact_125())
                .color(c.primary)
                .single_line()
                .grow(1.0)
                .min_w(0.0),
        )
        .children(picker)
}

/// Every project, or one; nothing to choose while they all come from one.
fn project_picker(s: &AppState, k: &Kit, layer: &mut Vec<El>, mobile: bool) -> Option<El> {
    let projects = s.feed.projects();
    if projects.len() < 2 && s.feed.project.is_none() {
        return None;
    }
    let mut options = vec![SelectOption::new(ALL_PROJECTS, "All projects")];
    options.extend(projects.iter().map(|&(id, name)| SelectOption::new(id, name)));
    Some(inline_select(
        "feed-project",
        &s.feed.project_picker,
        &options,
        |st: &mut AppState| &mut st.feed.project_picker,
        Some(s.feed.project.as_deref().unwrap_or(ALL_PROJECTS)),
        "Project",
        Placement::BottomEnd,
        |st: &mut AppState, value: &str, tx: &mut rune::Tx| {
            tx.instant();
            st.feed.project = (value != ALL_PROJECTS).then(|| value.to_owned());
        },
        k,
        layer,
        mobile.then(|| s.sheet_bottom_inset()),
    ))
}

fn filters(s: &AppState) -> El {
    let c = ds::c();
    row()
        .key("feed-filters")
        .role("group")
        .label("Show")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        // Room for the focus ring, which the scroller clips.
        .py(3.0)
        .scroll_x()
        .children(FeedFilter::ALL.into_iter().filter_map(|filter| {
            let count = s.feed.count(filter);
            let active = s.feed.filter == filter;
            if filter == FeedFilter::Answered && count == 0 && !active {
                return None;
            }
            let (fill, fg) = if active {
                (c.chip_bg, c.primary)
            } else {
                (c.surface, c.text_muted)
            };
            Some(
                row()
                    .key(format!("feed-filter-{filter:?}"))
                    .role("button")
                    .label(format!("{}, {count}", filter.label()))
                    .checked(active)
                    .focusable(true)
                    .h(32.0)
                    .px(13.0)
                    .gap(6.0)
                    .center_y()
                    .radius(r::FULL)
                    .fill(fill)
                    .hover_fill(c.chip_bg)
                    .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                        tx.instant();
                        st.feed.filter = filter;
                    })
                    .child(text(filter.label()).font(ty::ui_row()).color(fg).single_line())
                    .child(
                        text(count.to_string())
                            .font(ty::ui_row())
                            .color(fg.alpha(0.6))
                            .font_features([(*b"tnum", 1)])
                            .single_line(),
                    ),
            )
        }))
}

fn group_view(s: &AppState, group: &FeedGroup<'_>, mobile: bool) -> El {
    let c = ds::c();
    let mut heading = row().w_full().min_w(0.0).child(
        text(group.title.clone())
            .font(TextStyle::new(15.0, 600.0).lh(22.0))
            .color(c.primary)
            .single_line(),
    );
    if let Some(detail) = &group.detail {
        heading = heading.child(
            text(format!(", {detail}"))
                .font(TextStyle::new(15.0, 400.0).lh(22.0))
                .color(c.text_muted)
                .min_w(0.0)
                .truncate(),
        );
    }
    let mut list = col().w_full().min_w(0.0);
    for (key, post) in &group.posts {
        list = list.child(post_view(s, key, post, mobile));
    }
    col()
        .key(format!("feed-group-{}", group.title))
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(heading)
        .child(list)
}

fn post_view(s: &AppState, key: &PostKey, post: &FeedPost, mobile: bool) -> El {
    let id = format!("feed-{}-{}", key.host, key.id);
    let replying = post.process_id.is_some() && s.feed.replying.as_ref() == Some(key);
    let mut title = row()
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .gap(8.0)
        .center_y()
        .child(project_name(s, post, &id))
        .children(post.label.as_ref().map(|label| muted(label)))
        .children((!key.host.is_empty()).then(|| muted(&key.host)))
        .child(muted(&ago_label(&post.created_at, s.feed.now())))
        .child(spacer());
    if post.process_id.is_some() {
        let key = key.clone();
        let field = format!("{id}-input");
        title = title.child(action(&id, "Reply", &icons::REPLY).expanded(replying).on_press(
            move |st: &mut AppState, tx: &mut rune::Tx| {
                tx.instant();
                if st.feed.replying.as_ref() == Some(&key) {
                    st.feed.replying = None;
                } else {
                    st.feed.replying = Some(key.clone());
                    tx.focus(&field, true);
                }
            },
        ));
    }
    if post.waiting {
        let key = key.clone();
        title = title.child(
            action(&id, "Dismiss", &icons::CLOSE)
                .on_press(move |st: &mut AppState| st.dismiss_feed_question(&key)),
        );
    }
    let mut body = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .gap(4.0)
        .child(title)
        .child(paragraph(&post.body))
        .children(images(s, &id, &post.images, mobile));
    for reply in &post.replies {
        body = body.child(reply_view(s, &id, post, reply, mobile));
    }
    if replying {
        body = body.child(composer(s, key, post, &id));
    }
    body = body.children(s.feed.reply_error(key).map(|error| {
        text(error.to_owned())
            .key(format!("{id}-error"))
            .role("alert")
            .font(ty::compact())
            .color(ds::c().danger)
            .wrap()
    }));
    row()
        .key(id)
        .role("article")
        .w_full()
        .min_w(0.0)
        .gap(LOGO_GAP)
        .items_start()
        .py(12.0)
        .child(logo(s, post))
        .child(body)
}

/// The post's project, which opens its agent's conversation when that is
/// listed.
fn project_name(s: &AppState, post: &FeedPost, id: &str) -> El {
    let name = text(post.project_name.clone())
        .font(TextStyle::new(14.0, 600.0).lh(20.0))
        .color(ds::c().primary)
        .min_w(0.0)
        .truncate();
    let session = post
        .session_id
        .as_ref()
        .and_then(|id| s.sessions.iter().find(|session| session.id == *id));
    let Some(session) = session else {
        return name;
    };
    let open = format!("Open {}", session.title);
    let session = session.id.clone();
    row()
        .key(format!("{id}-open"))
        .role("link")
        .label(open.clone())
        .help(open)
        .focusable(true)
        .min_w(0.0)
        .shrink()
        .radius(r::SM)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_feed_session(&session);
        })
        .child(name)
}

/// A quiet icon button at the end of a post's first line.
fn action(id: &str, label: &'static str, glyph: &'static rune::Icon) -> El {
    let c = ds::c();
    row()
        .key(format!("{id}-{label}"))
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .w(28.0)
        .h(28.0)
        .center()
        .radius(r::MD)
        .hover_fill(c.chip_bg)
        .child(icon(glyph, 15.0).color(c.text_muted))
}

fn logo(s: &AppState, post: &FeedPost) -> El {
    if let Some(project) = s.projects.iter().find(|project| project.id == post.project_id) {
        return super::project_logo::project_logo(s, project, LOGO);
    }
    let project = ProjectEntry {
        id: post.project_id.clone(),
        name: post.project_name.clone(),
        path: String::new(),
        kind: ProjectKind::Workspace,
        host: None,
        host_id: None,
        remotes: Vec::new(),
        logo: None,
    };
    super::project_logo::project_logo(s, &project, LOGO)
}

fn muted(label: &str) -> El {
    text(label.to_owned())
        .font(ty::compact())
        .color(ds::c().text_muted)
        .single_line()
}

fn paragraph(body: &str) -> El {
    text(body.to_owned())
        .font(body_font())
        .color(ds::c().text_soft)
        .selectable(true)
        .max_w(BODY_W)
        .min_w(0.0)
        .wrap_anywhere()
}

fn images(s: &AppState, id: &str, images: &[FeedImage], mobile: bool) -> Option<El> {
    let items: Vec<MediaItem> = images
        .iter()
        .filter_map(|image| MediaItem::new(&image.sha256, None, None, None, None))
        .collect();
    if items.is_empty() {
        return None;
    }
    let bounds = if mobile {
        (300.0, 200.0)
    } else {
        (BODY_W, IMAGE_H)
    };
    let mut strip = row()
        .key(format!("{id}-images"))
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .pt(6.0)
        .scroll_x();
    for (i, item) in items.iter().enumerate() {
        strip = strip.child(super::transcript::media_tile_at(
            SCROLL,
            format!("{id}-image-{i}"),
            s,
            item,
            i,
            &items,
            mobile,
            Some(bounds),
        ));
    }
    Some(strip)
}

fn reply_view(s: &AppState, id: &str, post: &FeedPost, reply: &FeedReply, mobile: bool) -> El {
    let c = ds::c();
    let from = match reply.author {
        FeedAuthor::User => "You",
        FeedAuthor::Agent => post.author_name.as_str(),
    };
    let reply_id = format!("{id}-{}", reply.id);
    col()
        .key(reply_id.clone())
        .w_full()
        .min_w(0.0)
        .mt(8.0)
        .pl(12.0)
        .gap(2.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], c.border)
        .child(row().w_full().min_w(0.0).gap(8.0).child(
            text(from.to_owned()).font(ty::compact()).color(c.primary).min_w(0.0).truncate(),
        ))
        .child(paragraph(&reply.body))
        .children(images(s, &reply_id, &reply.images, mobile))
}

fn composer(s: &AppState, key: &PostKey, post: &FeedPost, id: &str) -> El {
    let c = ds::c();
    let draft = s.feed.draft(key);
    let sending = s.feed.is_sending(key);
    let can_send = !sending && !draft.text.trim().is_empty();
    let (edit, submit, send) = (key.clone(), key.clone(), key.clone());
    let editor = TextArea::new(&draft)
        .plain()
        .placeholder(format!("Reply to {}…", post.author_name))
        .label("Reply")
        .width(None)
        .auto_grow(1, 8)
        .input_budget(rune::InputBudget::utf16_user(4000))
        .on_edit(move |st: &mut AppState| st.feed.draft_mut(&edit))
        .on_submit(move |st: &mut AppState, _| st.send_feed_reply(&submit))
        .build(ds::kit::composer_kit())
        .key(format!("{id}-input"))
        .grow(1.0)
        .min_w(0.0)
        .min_h(36.0)
        .pl(12.0)
        .pr(8.0)
        .py(8.0);
    let mut button = row()
        .key(format!("{id}-send"))
        .role("button")
        .label(if sending { "Sending" } else { "Send reply" })
        .w(28.0)
        .h(28.0)
        .radius(r::FULL)
        .center()
        .fill(c.primary)
        .opacity(if can_send { 1.0 } else { 0.4 })
        .child(icon(&icons::ARROW_UP, 14.0).color(c.primary_fg));
    if can_send {
        button = button
            .focusable(true)
            .press_scale(0.96)
            .on_press(move |st: &mut AppState| st.send_feed_reply(&send));
    }
    row()
        .w_full()
        .min_w(0.0)
        .mt(8.0)
        .items_end()
        .fill(c.composer_bg)
        .border(1.0, c.border_subtle)
        .radius(r::LG)
        .child(editor)
        .child(row().padding(4.0).child(button))
}
