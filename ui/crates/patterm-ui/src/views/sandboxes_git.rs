//! Deliberate Git & Publish modal for Git-backed Sprites sandboxes:
//! - Surfaces assigned host branch, committed vs separate uncommitted changes,
//!   and optional review-only agent publish requests (never auto-applied).
//! - Provides explicit, owner-confirmed Import, Push, and GitHub/Gitea PR
//!   creation with editable title/body/base and exact target verification
//!   (host, repo/remote, branch, full revision SHA, and target fingerprint).

use patterm_protocol::sandboxes::{SandboxGitProvider, SandboxGitStatus};
use rune::{El, ScrollSpec, TextStyle, col, icon, row, text};
use rune_kit::{Badge, BadgeVariant, Kit, TextArea, TextInput};

use crate::components::{self, forms};
use crate::ds::{self, icons, r, ty};
use crate::state::AppState;
use crate::state::routines::now_secs;
use crate::state::sandboxes_git::{
    GitConfirmStep, GitDiffTab, SandboxGitModal, git_provider_label, short_sha,
};
use crate::state::usage::ago_label;

pub fn mount_git_modal(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(modal) = s.sandboxes.git_modal.as_ref() else {
        return;
    };
    let status = s.sandboxes.git_statuses.get(&modal.sandbox_id);
    let loading = s.sandboxes.git_loading.contains(&modal.sandbox_id);
    let (title, subtitle, body, footer) = match modal.confirm_step.as_ref() {
        Some(step) => confirm_view(s, modal, status, step, k, mobile),
        None => overview_view(s, modal, status, loading, k, mobile),
    };
    components::modal_dialog(
        "sandbox-git-dialog",
        title,
        subtitle,
        if mobile { 366.0 } else { 680.0 },
        body,
        Some(footer),
        |st: &mut AppState| {
            if st
                .sandboxes
                .git_modal
                .as_ref()
                .is_some_and(|m| m.busy.is_none())
            {
                st.sandbox_close_git_modal();
            }
        },
        k,
        layer,
    );
}

fn overview_view(
    s: &AppState,
    modal: &SandboxGitModal,
    status: Option<&SandboxGitStatus>,
    loading: bool,
    k: &Kit,
    mobile: bool,
) -> (String, Option<String>, El, El) {
    let c = ds::c();
    let sandbox_id = modal.sandbox_id.clone();
    let host = modal.host.clone();
    let busy = modal.busy.is_some();

    let mut content = col()
        .key("sandbox-git-overview")
        .w_full()
        .min_w(0.0)
        .gap(12.0);

    if let Some(note) = &modal.notice {
        content = content.child(
            row()
                .key("sandbox-git-notice")
                .role("status")
                .w_full()
                .padding(10.0)
                .radius(r::MD)
                .fill(c.success.alpha(0.12))
                .border(1.0, c.success.alpha(0.35))
                .child(
                    text(note.clone())
                        .font(ty::caption())
                        .color(c.primary)
                        .wrap()
                        .selectable(true),
                ),
        );
    }
    if let Some(err) = &modal.error {
        content = content.child(
            row()
                .key("sandbox-git-error")
                .role("alert")
                .w_full()
                .padding(10.0)
                .radius(r::MD)
                .fill(c.danger.alpha(0.12))
                .border(1.0, c.danger.alpha(0.40))
                .child(text(err.clone()).font(ty::caption()).color(c.danger).wrap()),
        );
    }

    let Some(st) = status else {
        content = content.child(
            text(if loading {
                "Checking host Git status and preflight…"
            } else {
                "Git status is not available for this sandbox yet."
            })
            .role("status")
            .font(ty::caption())
            .color(c.text_muted)
            .wrap(),
        );
        let refresh_id = sandbox_id.clone();
        let refresh_host = host.clone();
        let footer = row()
            .gap(8.0)
            .center_y()
            .child(forms::secondary_button(
                "Refresh",
                loading,
                move |app: &mut AppState| app.sandbox_git_fetch(&refresh_id, refresh_host.as_deref()),
                k,
            ))
            .child(forms::primary_button(
                "Done",
                false,
                |app: &mut AppState| app.sandbox_close_git_modal(),
                k,
            ));
        return (
            format!("Git & publish · {}", modal.sprite_name),
            modal.host.as_ref().map(|h| format!("Host: {h}")),
            content,
            footer,
        );
    };

    // 1. Host, repo, assigned branch & provider strip
    let provider_badge = match st.pr_provider {
        SandboxGitProvider::Github | SandboxGitProvider::Gitea => Badge::new(format!(
            "{}{}",
            git_provider_label(st.pr_provider),
            st.pr_cli
                .as_deref()
                .map(|cli| format!(" ({cli})"))
                .unwrap_or_default()
        ))
        .variant(if st.pr_cli_available {
            BadgeVariant::Success
        } else {
            BadgeVariant::Warning
        })
        .build(k),
        SandboxGitProvider::Unsupported => Badge::new("PR unsupported")
            .variant(BadgeVariant::Subtle)
            .build(k),
    };

    let mut meta_box = col()
        .key("sandbox-git-meta")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.30))
        .border(1.0, c.border_subtle)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .child(icon(&icons::GIT_BRANCH, 13.0).color(c.primary))
                .child(
                    text(st.assigned_branch.clone())
                        .key("sandbox-git-branch")
                        .font(ty::mono_xs())
                        .color(c.primary)
                        .selectable(true),
                )
                .child(Badge::new(format!("Host: {}", st.host_name)).variant(BadgeVariant::Subtle).build(k))
                .child(provider_badge),
        )
        .child(
            text(format!("Repo: {}", st.repo_path))
                .font(ty::mono_xs())
                .color(c.text_muted)
                .wrap_anywhere()
                .selectable(true),
        );
    if let Some(origin) = st.origin_push_url.as_deref().or(st.origin_url.as_deref()) {
        meta_box = meta_box.child(
            text(format!("Origin: {origin}"))
                .font(ty::mono_xs())
                .color(c.text_muted)
                .wrap_anywhere()
                .selectable(true),
        );
    }
    if let Some(err) = st
        .repo_error
        .as_deref()
        .or(st.origin_error.as_deref())
    {
        meta_box = meta_box.child(
            text(err.to_owned())
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    if st.local_branch_diverged {
        meta_box = meta_box.child(
            text("The host's assigned branch has diverged from the last imported commit. Importing is blocked until resolved on the host.")
                .role("alert")
                .font(ty::caption())
                .color(c.warning)
                .wrap(),
        );
    }
    if let Some(why) = &st.pr_unavailable_reason {
        meta_box = meta_box.child(
            text(format!("PR unavailable: {why}"))
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    content = content.child(meta_box);

    // 2. Optional agent publish request (strictly review-only)
    if let Some(req) = st.publish_request.as_ref().filter(|r| !r.dismissed) {
        let mut req_box = col()
            .key("sandbox-git-publish-request")
            .w_full()
            .min_w(0.0)
            .padding(10.0)
            .gap(6.0)
            .radius(r::LG)
            .fill(c.warning.alpha(0.10))
            .border(1.0, c.warning.alpha(0.35))
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .flex_wrap()
                    .child(
                        text("Agent publish request")
                            .font(ty::tool_row_medium())
                            .color(c.primary)
                            .single_line(),
                    )
                    .child(
                        Badge::new("Review only")
                            .variant(BadgeVariant::Warning)
                            .build(k),
                    )
                    .children(req.action.as_deref().map(|act| {
                        Badge::new(if act == "open-pr" {
                            "Suggested: Open PR"
                        } else if act == "push-branch" {
                            "Suggested: Push branch"
                        } else {
                            act
                        })
                        .variant(BadgeVariant::Subtle)
                        .build(k)
                    }))
                    .children(req.draft.then(|| {
                        Badge::new("Draft")
                            .variant(BadgeVariant::Subtle)
                            .build(k)
                    })),
            );
        if let Some(title) = req.title.as_deref().filter(|t| !t.trim().is_empty()) {
            req_box = req_box.child(
                text(title.to_owned())
                    .font(ty::ui_row())
                    .color(c.primary)
                    .wrap(),
            );
        }
        if let Some(summary) = req.summary.as_deref().filter(|t| !t.trim().is_empty()) {
            req_box = req_box.child(
                text(summary.to_owned())
                    .font(ty::caption())
                    .color(c.text_soft)
                    .wrap(),
            );
        }
        if !req.matches_retrieval_head {
            req_box = req_box.child(
                text("Warning: the agent's requested commit does not match the latest retrieved HEAD. Review the commits below before proceeding.")
                    .role("alert")
                    .font(ty::caption())
                    .color(c.warning)
                    .wrap(),
            );
        }
        let dismiss_id = sandbox_id.clone();
        let mut req_actions = row().gap(6.0).center_y().flex_wrap();
        if st.open_pr_preflight.allowed {
            req_actions = req_actions.child(
                forms::xs_primary_button(
                    "Review PR draft…",
                    busy,
                    |app: &mut AppState| app.sandbox_git_begin_pr(),
                    k,
                )
                .key("sandbox-git-req-open-pr"),
            );
        } else if st.push_preflight.allowed {
            req_actions = req_actions.child(
                forms::xs_primary_button(
                    "Review push…",
                    busy,
                    |app: &mut AppState| app.sandbox_git_begin_push(),
                    k,
                )
                .key("sandbox-git-req-push"),
            );
        } else if st.import_preflight.allowed {
            req_actions = req_actions.child(
                forms::xs_primary_button(
                    "Review import…",
                    busy,
                    |app: &mut AppState| app.sandbox_git_begin_import(),
                    k,
                )
                .key("sandbox-git-req-import"),
            );
        }
        req_actions = req_actions.child(
            forms::xs_ghost_button(
                "Dismiss",
                move |app: &mut AppState| app.sandbox_git_dismiss_publish_request(&dismiss_id),
                k,
            )
            .key("sandbox-git-req-dismiss"),
        );
        req_box = req_box.child(req_actions);
        content = content.child(req_box);
    }

    // 3. Committed vs Uncommitted summary
    let committed_card = col()
        .key("sandbox-git-committed-summary")
        .grow(1.0)
        .min_w(0.0)
        .padding(10.0)
        .gap(4.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.22))
        .border(1.0, c.border_subtle)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text("Committed")
                        .font(ty::tool_row_medium())
                        .color(c.primary)
                        .single_line(),
                )
                .child(
                    Badge::new(if st.commit_count == 1 {
                        "1 commit".to_owned()
                    } else {
                        format!("{} commits", st.commit_count)
                    })
                    .variant(if st.commit_count > 0 {
                        BadgeVariant::Success
                    } else {
                        BadgeVariant::Subtle
                    })
                    .build(k),
                ),
        )
        .child(
            text(match st.retrieved_head.as_deref() {
                Some(head) if st.commit_count > 0 => format!(
                    "HEAD {} · {} file(s) · Eligible for host branch import",
                    short_sha(head),
                    st.committed_files.len()
                ),
                Some(_) => "No new commits beyond base commit.".into(),
                None => "Retrieve changes from the sandbox to inspect commits.".into(),
            })
            .font(ty::caption())
            .color(c.text_muted)
            .wrap(),
        );

    let uncommitted_card = col()
        .key("sandbox-git-dirty-summary")
        .grow(1.0)
        .min_w(0.0)
        .padding(10.0)
        .gap(4.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.22))
        .border(1.0, c.border_subtle)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text("Uncommitted")
                        .font(ty::tool_row_medium())
                        .color(c.primary)
                        .single_line(),
                )
                .child(
                    Badge::new(if st.has_dirty_patch {
                        format!("{} file(s)", st.dirty_files.len().max(1))
                    } else {
                        "Clean".into()
                    })
                    .variant(if st.has_dirty_patch {
                        BadgeVariant::Warning
                    } else {
                        BadgeVariant::Subtle
                    })
                    .build(k),
                ),
        )
        .child(
            text(if st.has_dirty_patch {
                format!(
                    "{} B separate dirty patch · Kept out of branch import and push",
                    st.dirty_patch_bytes
                )
            } else {
                "No uncommitted working-tree changes in the latest retrieval.".into()
            })
            .font(ty::caption())
            .color(c.text_muted)
            .wrap(),
        );

    content = content.child(if mobile {
        col().w_full().gap(8.0).child(committed_card).child(uncommitted_card)
    } else {
        row().w_full().gap(8.0).child(committed_card).child(uncommitted_card)
    });

    // Commit list (up to 6 visible)
    if !st.commits.is_empty() {
        let mut commits_col = col()
            .key("sandbox-git-commits")
            .w_full()
            .min_w(0.0)
            .padding(8.0)
            .gap(4.0)
            .radius(r::MD)
            .fill(c.muted.alpha(0.18));
        for commit in st.commits.iter().take(6) {
            commits_col = commits_col.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(commit.short_sha.clone())
                            .font(ty::mono_xs())
                            .color(c.primary)
                            .single_line(),
                    )
                    .child(
                        text(commit.subject.clone())
                            .font(ty::caption())
                            .color(c.text_soft)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .children((!mobile).then(|| {
                        text(commit.author_name.clone())
                            .font(ty::caption())
                            .color(c.text_muted)
                            .single_line()
                    })),
            );
        }
        if st.commits.len() > 6 {
            commits_col = commits_col.child(
                text(format!("+{} more commit(s)", st.commits.len() - 6))
                    .font(ty::caption())
                    .color(c.text_muted),
            );
        }
        content = content.child(commits_col);
    }

    // 4. Explicit owner-controlled Git workflow steps
    let import_status = match st.imported_commit.as_deref() {
        Some(sha) => format!("Imported {} to {}", short_sha(sha), st.assigned_branch),
        None => st
            .import_preflight
            .reason
            .clone()
            .unwrap_or_else(|| format!("Ready to import into refs/heads/{} (working tree untouched).", st.assigned_branch)),
    };
    let push_status = match st.pushed_commit.as_deref() {
        Some(sha) => format!("Pushed {} to origin/{}", short_sha(sha), st.assigned_branch),
        None => st
            .push_preflight
            .reason
            .clone()
            .unwrap_or_else(|| format!("Ready for non-force push to origin/{}.", st.assigned_branch)),
    };
    let pr_status = match &st.pull_request {
        Some(pr) => format!(
            "{}{} · {} ← {} ({})",
            pr.number
                .as_deref()
                .map(|n| format!("#{n} "))
                .unwrap_or_default(),
            pr.title,
            pr.base_branch,
            pr.head_branch,
            pr.url
        ),
        None => st
            .open_pr_preflight
            .reason
            .clone()
            .or_else(|| st.pr_unavailable_reason.clone())
            .unwrap_or_else(|| {
                format!(
                    "Ready to create {} pull request via {}.",
                    git_provider_label(st.pr_provider),
                    st.pr_cli.as_deref().unwrap_or("host CLI")
                )
            }),
    };

    let steps = col()
        .key("sandbox-git-actions")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(action_row(
            "sandbox-git-step-import",
            "1. Import commits to host branch",
            import_status,
            "Import commits…",
            !st.import_preflight.allowed || busy,
            |app: &mut AppState| app.sandbox_git_begin_import(),
            k,
            mobile,
        ))
        .child(action_row(
            "sandbox-git-step-push",
            "2. Push reviewed commit to origin",
            push_status,
            "Push branch…",
            !st.push_preflight.allowed || busy,
            |app: &mut AppState| app.sandbox_git_begin_push(),
            k,
            mobile,
        ))
        .child(action_row(
            "sandbox-git-step-pr",
            "3. Create pull request via host",
            pr_status,
            "Create PR…",
            !st.open_pr_preflight.allowed || busy,
            |app: &mut AppState| app.sandbox_git_begin_pr(),
            k,
            mobile,
        ));
    content = content.child(steps);

    // 5. Separate diff preview tabs (Committed vs Uncommitted)
    if st.latest_retrieval_id.is_some() && (st.commit_count > 0 || st.has_dirty_patch) {
        let tab_idx = match modal.diff_tab {
            GitDiffTab::Committed => 0,
            GitDiffTab::Uncommitted => 1,
        };
        let diff_tabs = forms::segmented_tabs(
            &["Committed diff", "Uncommitted patch"],
            Some(tab_idx),
            "Diff preview",
            |app: &mut AppState, i, _| {
                app.sandbox_git_select_diff_tab(if i == 0 {
                    GitDiffTab::Committed
                } else {
                    GitDiffTab::Uncommitted
                });
            },
        )
        .key("sandbox-git-diff-tabs");

        let diff_body = match modal.diff_tab {
            GitDiffTab::Committed => {
                if st.commit_count == 0 {
                    text("No committed changes beyond base commit.")
                        .font(ty::caption())
                        .color(c.text_muted)
                } else if modal.committed_patch_loading {
                    text("Loading committed diff…")
                        .role("status")
                        .font(ty::caption())
                        .color(c.text_muted)
                } else if let Some(err) = &modal.committed_patch_error {
                    text(err.clone())
                        .role("alert")
                        .font(ty::caption())
                        .color(c.danger)
                        .wrap()
                } else if let Some(patch) = modal.committed_patch.as_deref() {
                    patch_scroller("sandbox-git-committed-patch", patch, modal.committed_patch_truncated, mobile)
                } else {
                    forms::xs_secondary_button(
                        "Load committed diff",
                        false,
                        |app: &mut AppState| app.sandbox_git_load_active_diff(),
                        k,
                    )
                }
            }
            GitDiffTab::Uncommitted => {
                if !st.has_dirty_patch {
                    text("No uncommitted dirty patch in this retrieval.")
                        .font(ty::caption())
                        .color(c.text_muted)
                } else if modal.dirty_patch_loading {
                    text("Loading uncommitted patch…")
                        .role("status")
                        .font(ty::caption())
                        .color(c.text_muted)
                } else if let Some(err) = &modal.dirty_patch_error {
                    text(err.clone())
                        .role("alert")
                        .font(ty::caption())
                        .color(c.danger)
                        .wrap()
                } else if let Some(patch) = modal.dirty_patch.as_deref() {
                    patch_scroller("sandbox-git-dirty-patch", patch, modal.dirty_patch_truncated, mobile)
                } else {
                    forms::xs_secondary_button(
                        "Load uncommitted patch",
                        false,
                        |app: &mut AppState| app.sandbox_git_load_active_diff(),
                        k,
                    )
                }
            }
        };

        content = content.child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(row().w_full().center_y().child(diff_tabs))
                .child(diff_body),
        );
    }

    let scroll = col()
        .key("sandbox-git-scroll")
        .w_full()
        .min_w(0.0)
        .max_h(if mobile { 520.0 } else { 560.0 })
        .scroll(ScrollSpec::default())
        .child(content);

    let refresh_id = sandbox_id.clone();
    let refresh_host = host.clone();
    let retrieve_id = sandbox_id.clone();
    let can_retrieve = s
        .sandboxes
        .workspaces
        .get(&sandbox_id)
        .is_some_and(|w| w.can_retrieve);

    let mut footer = row().gap(8.0).center_y().flex_wrap();
    if can_retrieve {
        footer = footer.child(forms::secondary_button(
            "Retrieve latest",
            busy || s.sandboxes.pending_actions.contains_key(&sandbox_id),
            move |app: &mut AppState| {
                app.sandbox_close_git_modal();
                app.sandbox_retrieve(&retrieve_id);
            },
            k,
        ));
    }
    footer = footer
        .child(forms::secondary_button(
            if loading { "Refreshing…" } else { "Refresh" },
            loading || busy,
            move |app: &mut AppState| app.sandbox_git_fetch(&refresh_id, refresh_host.as_deref()),
            k,
        ))
        .child(forms::primary_button(
            "Done",
            busy,
            |app: &mut AppState| app.sandbox_close_git_modal(),
            k,
        ));

    let subtitle = st
        .latest_retrieved_at
        .as_deref()
        .map(|at| format!("Latest retrieval {}", ago_label(at, now_secs())))
        .or_else(|| Some("No retrieval captured yet".into()));

    (
        format!("Git & publish · {}", modal.sprite_name),
        subtitle,
        scroll,
        footer,
    )
}

fn confirm_view(
    s: &AppState,
    modal: &SandboxGitModal,
    status: Option<&SandboxGitStatus>,
    step: &GitConfirmStep,
    k: &Kit,
    mobile: bool,
) -> (String, Option<String>, El, El) {
    let c = ds::c();
    let busy = modal.busy.is_some();
    let drift_err = s.sandbox_git_confirm_drift_error();

    let mut content = col()
        .key("sandbox-git-confirm")
        .w_full()
        .min_w(0.0)
        .gap(12.0);

    if let Some(err) = drift_err.as_ref().or(modal.error.as_ref()) {
        content = content.child(
            row()
                .key("sandbox-git-confirm-error")
                .role("alert")
                .w_full()
                .padding(10.0)
                .radius(r::MD)
                .fill(c.danger.alpha(0.12))
                .border(1.0, c.danger.alpha(0.40))
                .child(text(err.clone()).font(ty::caption()).color(c.danger).wrap()),
        );
    }

    match step {
        GitConfirmStep::Import {
            expected_commit,
            host_name,
            repo_path,
            branch,
            commit_count,
            dirty_preserved,
            ..
        } => {
            let targets = target_table(
                "sandbox-git-confirm-targets",
                vec![
                    ("Host", host_name.clone()),
                    ("Repository", repo_path.clone()),
                    ("Branch", format!("refs/heads/{branch}")),
                    ("Revision", expected_commit.clone()),
                    (
                        "Commits",
                        if *commit_count == 1 {
                            "1 commit".into()
                        } else {
                            format!("{commit_count} commits")
                        },
                    ),
                ],
                mobile,
            );
            content = content
                .child(
                    text("Import the reviewed commits into this host branch. Your current checkout, HEAD, and index will not be modified.")
                        .font(ty::ui_row())
                        .color(c.text_soft)
                        .wrap(),
                )
                .child(targets);
            if *dirty_preserved {
                content = content.child(
                    text("Uncommitted changes remain in the separate dirty patch and are not imported into the branch.")
                        .font(ty::caption())
                        .color(c.warning)
                        .wrap(),
                );
            }
            let footer = confirm_footer(
                busy,
                drift_err.is_some(),
                if busy { "Importing…" } else { "Confirm import" },
                k,
            );
            (
                "Confirm host branch import".into(),
                Some(format!("Host: {host_name} · {branch}")),
                content,
                footer,
            )
        }
        GitConfirmStep::Push {
            expected_commit,
            expected_target_fingerprint,
            host_name,
            repo_path,
            origin_target,
            branch,
            dirty_preserved,
            ..
        } => {
            let targets = target_table(
                "sandbox-git-confirm-targets",
                vec![
                    ("Host", host_name.clone()),
                    ("Repository", repo_path.clone()),
                    ("Origin remote", origin_target.clone()),
                    ("Branch", branch.clone()),
                    ("Revision", expected_commit.clone()),
                    (
                        "Fingerprint",
                        format!(
                            "{}… (verified on host)",
                            short_fingerprint(expected_target_fingerprint)
                        ),
                    ),
                ],
                mobile,
            );
            content = content
                .child(
                    text("Explicitly push this reviewed commit to the project's origin remote on its assigned branch (strictly non-force). Refused automatically if the remote destination or commit changed.")
                        .font(ty::ui_row())
                        .color(c.text_soft)
                        .wrap(),
                )
                .child(targets);
            if *dirty_preserved {
                content = content.child(
                    text("Uncommitted changes are kept in the separate dirty patch and will not be pushed.")
                        .font(ty::caption())
                        .color(c.warning)
                        .wrap(),
                );
            }
            let footer = confirm_footer(
                busy,
                drift_err.is_some(),
                if busy { "Pushing…" } else { "Confirm push" },
                k,
            );
            (
                "Confirm push to origin".into(),
                Some(format!("Host: {host_name} · origin/{branch}")),
                content,
                footer,
            )
        }
        GitConfirmStep::OpenPr {
            expected_commit,
            expected_target_fingerprint,
            host_name,
            repo_path,
            provider,
            cli_name,
            repo_target,
            head_branch,
            base_branch,
            title,
            body,
            draft,
            prefilled_from_request,
            request_head_mismatch,
            dirty_preserved,
            ..
        } => {
            if *prefilled_from_request {
                content = content.child(
                    text(if *request_head_mismatch {
                        "Prefilled from the agent's publish request (note: its requested commit differed from the latest retrieved HEAD). Review and edit every field before confirming."
                    } else {
                        "Prefilled from the agent's publish request. Review and edit every field before confirming."
                    })
                    .font(ty::caption())
                    .color(if *request_head_mismatch {
                        c.warning
                    } else {
                        c.text_muted
                    })
                    .wrap(),
                );
            }
            let targets = target_table(
                "sandbox-git-confirm-targets",
                vec![
                    ("Host", host_name.clone()),
                    ("Repository", repo_path.clone()),
                    (
                        "PR target",
                        format!("{} ({cli_name}) · {repo_target}", git_provider_label(*provider)),
                    ),
                    (
                        "Branch",
                        format!("{} → {}", head_branch, base_branch.text.trim()),
                    ),
                    ("Revision", expected_commit.clone()),
                    (
                        "Fingerprint",
                        format!(
                            "{}… (verified on host)",
                            short_fingerprint(expected_target_fingerprint)
                        ),
                    ),
                ],
                mobile,
            );
            content = content.child(targets);

            let candidates = status
                .map(|st| st.base_branch_candidates.clone())
                .unwrap_or_default();
            let mut base_col = col()
                .w_full()
                .gap(6.0)
                .child(forms::field_label("Base branch"))
                .child(
                    TextInput::new(base_branch.as_ref())
                        .placeholder("main")
                        .label("Base branch")
                        .width(None)
                        .height(32.0)
                        .disabled(busy)
                        .on_edit(|app: &mut AppState| match app
                            .sandboxes
                            .git_modal
                            .as_mut()
                            .and_then(|m| m.confirm_step.as_mut())
                        {
                            Some(GitConfirmStep::OpenPr { base_branch, .. }) => {
                                base_branch.as_mut()
                            }
                            _ => unreachable!("OpenPr confirm step active"),
                        })
                        .build(k)
                        .key("sandbox-git-pr-base"),
                );
            if !candidates.is_empty() {
                base_col = base_col.child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .flex_wrap()
                        .children(candidates.into_iter().map(|cand| {
                            let pick = cand.clone();
                            forms::xs_ghost_button(
                                cand,
                                move |app: &mut AppState| app.sandbox_git_pick_base_branch(&pick),
                                k,
                            )
                        })),
                );
            }

            let form = col()
                .w_full()
                .gap(10.0)
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(forms::field_label("Pull request title"))
                        .child(
                            TextInput::new(title.as_ref())
                                .placeholder("Short summary of the changes")
                                .label("Pull request title")
                                .width(None)
                                .height(32.0)
                                .autofocus()
                                .disabled(busy)
                                .on_edit(|app: &mut AppState| match app
                                    .sandboxes
                                    .git_modal
                                    .as_mut()
                                    .and_then(|m| m.confirm_step.as_mut())
                                {
                                    Some(GitConfirmStep::OpenPr { title, .. }) => title.as_mut(),
                                    _ => unreachable!("OpenPr confirm step active"),
                                })
                                .build(k)
                                .key("sandbox-git-pr-title"),
                        ),
                )
                .child(base_col)
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(forms::field_label("Description"))
                        .child(
                            TextArea::new(body.as_ref())
                                .placeholder("Describe what changed and how it was verified…")
                                .label("Pull request description")
                                .width(None)
                                .auto_grow(3, 8)
                                .on_edit(|app: &mut AppState| match app
                                    .sandboxes
                                    .git_modal
                                    .as_mut()
                                    .and_then(|m| m.confirm_step.as_mut())
                                {
                                    Some(GitConfirmStep::OpenPr { body, .. }) => body.as_mut(),
                                    _ => unreachable!("OpenPr confirm step active"),
                                })
                                .build(k)
                                .key("sandbox-git-pr-body"),
                        ),
                )
                .child(forms::checkbox(
                    *draft,
                    "Create as draft pull request",
                    None,
                    |app: &mut AppState| app.sandbox_git_toggle_pr_draft(),
                    k,
                ));

            content = content.child(form);
            if *dirty_preserved {
                content = content.child(
                    text("Uncommitted changes are kept separately and are not included in this PR.")
                        .font(ty::caption())
                        .color(c.warning)
                        .wrap(),
                );
            }

            let scroll = col()
                .key("sandbox-git-pr-scroll")
                .w_full()
                .min_w(0.0)
                .max_h(if mobile { 520.0 } else { 560.0 })
                .scroll(ScrollSpec::default())
                .child(content);

            let invalid = title.text.trim().is_empty() || base_branch.text.trim().is_empty();
            let footer = confirm_footer(
                busy,
                drift_err.is_some() || invalid,
                if busy {
                    "Creating PR…"
                } else {
                    "Confirm create PR"
                },
                k,
            );
            (
                format!("Create {} pull request", git_provider_label(*provider)),
                Some(format!("Host: {host_name} · {repo_target}")),
                scroll,
                footer,
            )
        }
    }
}

fn confirm_footer(busy: bool, disabled: bool, submit_label: &str, k: &Kit) -> El {
    row()
        .gap(8.0)
        .center_y()
        .child(forms::secondary_button(
            "Back",
            busy,
            |app: &mut AppState| app.sandbox_git_cancel_confirm(),
            k,
        ))
        .child(
            forms::primary_button(
                submit_label,
                busy || disabled,
                |app: &mut AppState| app.sandbox_git_submit_confirm(),
                k,
            )
            .key("sandbox-git-confirm-submit"),
        )
}

fn short_fingerprint(fp: &str) -> &str {
    fp.get(..12).unwrap_or(fp)
}

fn target_table(key: &'static str, rows: Vec<(&'static str, String)>, mobile: bool) -> El {
    let c = ds::c();
    let label_w = if mobile { 90.0 } else { 116.0 };
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(r::LG)
        .fill(c.muted.alpha(0.32))
        .border(1.0, c.border_subtle)
        .children(rows.into_iter().map(|(label, value)| {
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .items_start()
                .child(
                    text(label)
                        .w(label_w)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(
                    text(value)
                        .font(ty::mono_xs())
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere()
                        .selectable(true),
                )
        }))
}

fn action_row(
    key: &'static str,
    title: &'static str,
    detail: String,
    button_label: &'static str,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
    k: &Kit,
    mobile: bool,
) -> El {
    let c = ds::c();
    let info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title)
                .font(ty::tool_row_medium())
                .color(c.primary)
                .wrap(),
        )
        .child(
            text(detail)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap()
                .selectable(true),
        );
    let btn = forms::xs_secondary_button(button_label, disabled, on_press, k)
        .key(format!("{key}-btn"));
    let inner = if mobile {
        col().w_full().min_w(0.0).gap(8.0).child(info).child(row().child(btn))
    } else {
        row()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .center_y()
            .child(info)
            .child(btn)
    };
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .radius(r::LG)
        .border(1.0, c.border_subtle)
        .child(inner)
}

fn patch_scroller(key: &'static str, patch: &str, truncated: bool, mobile: bool) -> El {
    let c = ds::c();
    let mut wrap = col().w_full().min_w(0.0).gap(6.0).child(
        col()
            .key(key)
            .w_full()
            .max_h(if mobile { 180.0 } else { 240.0 })
            .radius(r::LG)
            .fill(c.muted.alpha(0.40))
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(8.0)
                    .children(patch.split('\n').map(|line| {
                        let color = if line.starts_with("+++") || line.starts_with("---") {
                            c.text_muted
                        } else if line.starts_with("@@") {
                            c.primary
                        } else if line.starts_with('+') {
                            c.success
                        } else if line.starts_with('-') {
                            c.diff_remove
                        } else {
                            c.text_soft
                        };
                        text(if line.is_empty() {
                            " ".to_owned()
                        } else {
                            line.to_owned()
                        })
                        .font(TextStyle::new(11.5, 400.0).mono().lh(17.0))
                        .color(color)
                        .wrap_anywhere()
                        .selectable(true)
                    })),
            ),
    );
    if truncated {
        wrap = wrap.child(
            text("Diff preview truncated. Inspect the saved retrieval artifact on the host for the complete patch.")
                .font(ty::caption())
                .color(c.warning)
                .wrap(),
        );
    }
    wrap
}
