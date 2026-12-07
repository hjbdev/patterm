//! Workbench sidebar listing projects, agent sessions, terminal processes, and worktrees.

use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::{AppState, ConnState};

pub fn view(s: &AppState, k: &Kit, is_drawer: bool) -> El {
    let active_proj = s.selected_project_id.as_deref();
    let active_sess = s.selected_session_id.as_deref();
    let active_pty = s.selected_pty_id.as_deref();
    let active_wt = s.selected_worktree_id.as_deref();

    let projects_list = col()
        .key("sb-projects")
        .gap(3.0)
        .child(section_label("PROJECTS", k))
        .children(s.projects.iter().map(|p| {
            let selected = active_proj == Some(p.id.as_str());
            let id = p.id.clone();
            let mut r = row()
                .key(format!("proj-{}", p.id))
                .role("button")
                .label(p.name.clone())
                .w_full()
                .px(8.0)
                .py(6.0)
                .radius(6.0)
                .gap(6.0)
                .center_y()
                .fill(if selected { k.c.layer_02 } else { k.c.bg_base })
                .on_press(move |st: &mut AppState| st.select_project(&id))
                .child(
                    text(p.name.clone())
                        .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                        .color(if selected { k.c.text_base } else { k.c.text_weak })
                        .grow(1.0)
                        .truncate(),
                );
            if let Some(host) = &p.host {
                r = r.child(
                    text(host.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .single_line(),
                );
            }
            r
        }));

    let proj_sessions: Vec<_> = s
        .sessions
        .iter()
        .filter(|sess| active_proj.is_none_or(|pid| sess.project_id == pid))
        .collect();

    let sessions_list = col()
        .key("sb-sessions")
        .gap(3.0)
        .child(section_label("AGENTS", k))
        .children(proj_sessions.into_iter().map(|sess| {
            let selected = active_sess == Some(sess.id.as_str());
            let id = sess.id.clone();
            let dot_color = match sess.activity.as_str() {
                "working" | "thinking" => k.c.success.icon,
                "permission" | "question" => k.c.warning.icon,
                "error" => k.c.danger.icon,
                _ => k.c.text_muted,
            };
            let mut item = col()
                .key(format!("sess-{}", sess.id))
                .role("button")
                .label(sess.title.clone())
                .w_full()
                .px(8.0)
                .py(6.0)
                .radius(6.0)
                .gap(2.0)
                .fill(if selected { k.c.layer_02 } else { k.c.bg_base })
                .on_press(move |st: &mut AppState| st.select_session(&id))
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(el().w(6.0).h(6.0).radius(3.0).fill(dot_color))
                        .child(
                            text(sess.title.clone())
                                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                                .color(if selected { k.c.text_base } else { k.c.text_weak })
                                .grow(1.0)
                                .truncate(),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .pl(12.0)
                        .child(
                            text(sess.harness.clone())
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .single_line(),
                        )
                        .children(sess.host.as_ref().map(|h| {
                            text(format!("@{h}"))
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .single_line()
                        }))
                        .children(
                            (sess.status == "running")
                                .then(|| Badge::new(&sess.activity).variant(BadgeVariant::Subtle).build(k)),
                        ),
                );
            if selected {
                item = item.border(1.0, k.c.border_weak);
            }
            item
        }));

    let proj_ptys: Vec<_> = s
        .processes
        .iter()
        .filter(|p| active_proj.is_none_or(|pid| p.project_id == pid))
        .collect();

    let terminals_list = col()
        .key("sb-terminals")
        .gap(3.0)
        .child(section_label("TERMINALS", k))
        .children(proj_ptys.into_iter().map(|p| {
            let selected = active_pty == Some(p.pty_process_id.as_str());
            let pty_id = p.pty_process_id.clone();
            row()
                .key(format!("proc-{}", p.id))
                .role("button")
                .label(p.name.clone())
                .w_full()
                .px(8.0)
                .py(5.0)
                .radius(6.0)
                .gap(6.0)
                .center_y()
                .fill(if selected { k.c.layer_02 } else { k.c.bg_base })
                .on_press(move |st: &mut AppState| st.select_pty(&pty_id))
                .child(text(">_").font(k.ty.mono).color(k.c.text_muted).single_line())
                .child(
                    text(p.name.clone())
                        .font(k.ty.small)
                        .color(if selected { k.c.text_base } else { k.c.text_weak })
                        .grow(1.0)
                        .truncate(),
                )
                .children(p.host.as_ref().map(|h| {
                    text(h.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .single_line()
                }))
        }));

    let proj_worktrees: Vec<_> = s
        .worktrees
        .iter()
        .filter(|w| active_proj.is_none_or(|pid| w.project_id == pid))
        .collect();

    let worktrees_list = col()
        .key("sb-worktrees")
        .gap(3.0)
        .child(section_label("WORKTREES", k))
        .children(proj_worktrees.into_iter().map(|w| {
            let selected = active_wt == Some(w.id.as_str());
            let wt_id = w.id.clone();
            row()
                .key(format!("wt-{}", w.id))
                .role("button")
                .label(w.branch.clone())
                .w_full()
                .px(8.0)
                .py(5.0)
                .radius(6.0)
                .gap(6.0)
                .center_y()
                .fill(if selected { k.c.layer_02 } else { k.c.bg_base })
                .on_press(move |st: &mut AppState| {
                    st.select_worktree(&wt_id);
                    st.tab = crate::state::Tab::Diff;
                })
                .child(
                    text(w.branch.clone())
                        .font(k.ty.small)
                        .color(if selected { k.c.text_base } else { k.c.text_weak })
                        .grow(1.0)
                        .truncate(),
                )
        }));

    let footer = col()
        .key("sb-footer")
        .pt(8.0)
        .gap(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak)
        .child(
            text(s.conn_detail.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
        .child(
            row()
                .gap(6.0)
                .child(
                    Button::new("Reconnect")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.reconnect())
                        .build(k),
                )
                .children((s.conn != ConnState::Demo).then(|| {
                    Button::new("Demo")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .on_press(|st: &mut AppState| st.load_demo_data())
                        .build(k)
                })),
        );

    let scroll_body = col()
        .key("sb-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .gap(14.0)
        .scroll(ScrollSpec::default())
        .child(projects_list)
        .child(sessions_list)
        .child(terminals_list)
        .child(worktrees_list);

    col()
        .key("sidebar-panel")
        .w(if is_drawer { 276.0 } else { 256.0 })
        .h_full()
        .min_h(0.0)
        .padding(12.0)
        .gap(10.0)
        .fill(k.c.layer_01)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_weak)
        .child(scroll_body)
        .child(footer)
}

fn section_label(label: &str, k: &Kit) -> El {
    text(label)
        .px(8.0)
        .font(k.ty.small_medium)
        .color(k.c.text_muted)
        .single_line()
}
