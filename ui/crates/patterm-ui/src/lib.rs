//! Shared Rune UI crate targeting Linux, Android and WebAssembly browsers.

#[cfg(target_os = "android")]
mod android;
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
mod desktop;

pub mod activity;
pub mod attach;
#[cfg(target_arch = "wasm32")]
mod bot_faces;
pub mod comet;
pub mod components;
pub mod ds;
pub mod fonts;
pub mod history;
pub mod mcp_app_android;
pub mod mcp_app_desktop;
pub mod mcp_app_web;
pub mod motion;
pub mod net;
pub mod state;
pub mod terminal;
pub mod views;
pub mod voice;

use patterm_kit_imports::*;
mod patterm_kit_imports {
    pub use rune::{App, AppSpec, Key, KeyEvent, Tx, Waker};
    pub use rune_kit::diff::DiffMode;
}

use crate::net::{NetClient, default_server_url};
use crate::state::context::ProjectPageKind;
use crate::state::conversation::ConversationUiState;
use crate::state::settings::SettingsSection;
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
use crate::state::settings::notifications::desktop as notifications;
use crate::state::{AppState, MobileScreen, MobileSection, Tab};
use crate::terminal::TerminalCompositor;
use patterm_protocol::conversation::DeliveryStatus;
use patterm_protocol::snooze::AgentSnooze;
use patterm_protocol::workbench::CloseRequestDto;

const SCENES: &[(&str, fn(&mut AppState))] = &[
    ("desktop", |s| {
        s.tab = Tab::Conversation;
        s.drawer_open = false;
    }),
    ("mobile-home", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Home;
        s.shell.mobile_section = MobileSection::Threads;
        s.drawer_open = false;
        s.project_menu_open = false;
    }),
    ("get-started", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Home;
        s.shell.mobile_section = MobileSection::Threads;
        s.drawer_open = false;
        s.demo_get_started();
    }),
    ("navigation", |s| {
        s.tab = Tab::Conversation;
        s.nav.navigating = true;
    }),
    ("mobile", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.shell.mobile_section = MobileSection::Threads;
        s.drawer_open = false;
        s.project_menu_open = false;
    }),
    ("tiling", |s| {
        use crate::state::tiling::{PinKind, Workspace};
        // The first frame measures it again.
        s.pins.area.set(Workspace {
            x: 360.0,
            y: 8.0,
            w: 1232.0,
            h: 884.0,
        });
        s.pin(PinKind::Terminal("pty_1".into()));
        *s.terminal_mut(Some("pty_2")) = crate::terminal::TerminalGrid::sample_demo().into();
        s.pin(PinKind::Terminal("pty_2".into()));
        s.pin(PinKind::Scratchpads);
        s.pin_as_tab(PinKind::Todos);
        s.pins.flash = None;
    }),
    ("terminal", |s| {
        s.tab = Tab::Terminal;
        s.mobile_screen = MobileScreen::Detail;
        s.shell.mobile_section = MobileSection::Terminals;
    }),
    ("diff", |s| {
        s.tab = Tab::Diff;
        s.mobile_screen = MobileScreen::Detail;
        s.shell.mobile_section = MobileSection::Diff;
        s.toggle_diff_mode(DiffMode::Split);
    }),
    ("mobile-bots", |s| {
        s.mobile_screen = MobileScreen::Detail;
        s.shell.mobile_section = MobileSection::Bots;
    }),
    ("mobile-context", |s| {
        s.mobile_screen = MobileScreen::Home;
        s.shell.mobile_section = MobileSection::Context;
    }),
    ("mobile-picker", |s| {
        s.mobile_screen = MobileScreen::Detail;
        s.shell.mobile_section = MobileSection::Bots;
        s.shell.bot_picker_open = true;
    }),
    ("launch-agent", |s| {
        s.open_new_agent();
    }),
    ("new-project", |s| {
        s.open_new_project();
    }),
    ("notifications", |s| {
        s.shell.notification_tray_open = true;
    }),
    ("confirm-close", |s| {
        s.ask_close_session("sess_rune_spike");
    }),
    // Interactive conversation surfaces, verified entirely offline.
    ("conv-cards", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.conversation = ConversationUiState::demo_prompts();
        s.conversation_status = DeliveryStatus::Permission;
        for row in &mut s.messages {
            row.streaming = false;
        }
        if let Some(session) = s.sessions.iter_mut().find(|s| s.id == "sess_rune_spike") {
            session.activity = "permission".into();
        }
    }),
    ("conv-shell", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.conversation = ConversationUiState::demo_shell();
        s.conversation_status = DeliveryStatus::Idle;
        for row in &mut s.messages {
            row.streaming = false;
        }
        if let Some(session) = s.sessions.iter_mut().find(|s| s.id == "sess_rune_spike") {
            session.activity = "idle".into();
            session.close_request = Some(CloseRequestDto {
                summary: "Wave 1 conversation parity is implemented: permission, question and form cards, the queue shelf, usage meter and optimistic retry. Tests and both checks pass.".into(),
                requested_at: "2026-12-08T17:06:00Z".into(),
            });
            session.snooze = Some(AgentSnooze {
                snoozed_at: Some("2026-12-08T16:40:00Z".into()),
                reminder: Some("Re-run the wasm check before reporting.".into()),
            });
        }
    }),
    ("conv-form", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.conversation = ConversationUiState::demo_form();
        s.conversation_status = DeliveryStatus::Question;
        for row in &mut s.messages {
            row.streaming = false;
        }
    }),
    ("conv-working", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.conversation = ConversationUiState::demo_working();
        s.conversation_status = DeliveryStatus::Working;
        s.demo_failed_send();
    }),
    // Wave 2 Slice B: composer menus and attachments, notify cards, phone drawer, diff tree.
    ("slash-menu", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.conversation = ConversationUiState::demo_shell();
        if let Some(snapshot) = s.conversation.snapshot.as_mut() {
            snapshot.queue.clear();
            snapshot.tasks.clear();
            snapshot.goal = None;
        }
        s.conversation.attachments = ConversationUiState::demo_attachments();
        s.conversation_status = DeliveryStatus::Idle;
        s.composer = rune::TextEdit::new("/co");
        s.composer.anchor = 3;
        s.composer.focus = 3;
        s.on_composer_changed();
        for row in &mut s.messages {
            row.streaming = false;
        }
    }),
    ("notify-card", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.conversation = ConversationUiState::demo_notify();
        s.conversation_status = DeliveryStatus::Idle;
        s.composer = rune::TextEdit::new("");
        for row in &mut s.messages {
            row.streaming = false;
        }
    }),
    ("control-drawer", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.conversation = ConversationUiState::demo_drawer();
        s.conversation_status = DeliveryStatus::Idle;
        s.composer = rune::TextEdit::new("");
        for row in &mut s.messages {
            row.streaming = false;
        }
    }),
    ("diff-tree", |s| {
        s.tab = Tab::Diff;
        s.mobile_screen = MobileScreen::Detail;
        s.shell.mobile_section = MobileSection::Diff;
        s.toggle_diff_mode(DiffMode::Unified);
        s.diff_review.exclude_docs = true;
        s.diff_review.exclude_tests = true;
        s.diff_review.sheet_open = true;
    }),
    ("composer-models", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.composer = rune::TextEdit::new("");
        s.conversation = ConversationUiState::demo_shell();
        if let Some(snap) = s.conversation.snapshot.as_mut()
            && let Some(sel) = snap.controls.selectors.iter_mut().find(|x| x.id == "model")
        {
            sel.value = "claude-haiku-5.5".into();
            sel.options = (0..50)
                .map(|i| {
                    let (val, label, prov) = match i {
                        0 => ("muse-ember-1.1".into(), "Muse Ember 1.1 Free".into(), "OpenCode"),
                        1 => {
                            ("subq-savant-1.4".into(), "SubQ Savant 1.4 Free".into(), "OpenCode Go")
                        }
                        2 => ("gpt-6.2-astra".into(), "GPT-6.2 Astra".into(), "OpenAI"),
                        3 => ("claude-haiku-5.5".into(), "Claude Haiku 5.5".into(), "OpenCode Go"),
                        4 => ("grok-4.7".into(), "Grok 4.7".into(), "OpenCode Go"),
                        _ => (
                            format!("model-{i:02}"),
                            format!("Model Variant {i:02}"),
                            if i % 2 == 0 { "OpenCode Go" } else { "OpenAI" },
                        ),
                    };
                    patterm_protocol::conversation::ControlOption {
                        value: val,
                        label,
                        description: Some(prov.into()),
                    }
                })
                .collect();
        }
        s.conversation.combo_mut("model").step(rune_kit::ComboboxEvent::Toggle {
            current: Some("claude-haiku-5.5"),
        });
    }),
    ("bots", |s| {
        s.tab = Tab::Bots;
        s.mobile_screen = MobileScreen::Detail;
        s.bots.selected_bot_id = Some("assistant".into());
        s.bots.picker_open = false;
    }),
    ("context", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = true;
        s.context.mobile_sheet_open = false;
        s.ensure_context_loaded();
        s.ensure_session_context_loaded();
    }),
    ("mobile-context", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Home;
        s.context.sidebar_open = false;
        s.context.mobile_sheet_open = true;
        s.ensure_context_loaded();
        s.ensure_session_context_loaded();
    }),
    ("todos", |s| {
        s.tab = Tab::ProjectPages;
        s.mobile_screen = MobileScreen::Detail;
        s.context.page = ProjectPageKind::Todos;
        s.context.selected_todo = None;
        s.context.sidebar_open = false;
        s.ensure_context_loaded();
    }),
    ("todo", |s| {
        s.tab = Tab::ProjectPages;
        s.mobile_screen = MobileScreen::Detail;
        s.context.page = ProjectPageKind::Todos;
        s.context.selected_todo = Some("todo_ctx_sidebar".into());
        s.context.sidebar_open = false;
        s.ensure_context_loaded();
        s.context_reload_edits();
    }),
    ("scratchpad", |s| {
        s.tab = Tab::ProjectPages;
        s.mobile_screen = MobileScreen::Detail;
        s.context.page = ProjectPageKind::Scratchpads;
        s.context.scratch_open = true;
        s.context.selected_scratchpad = Some("pad_design".into());
        s.context.sidebar_open = false;
        s.ensure_context_loaded();
        s.context_reload_edits();
    }),
    ("scratchpads", |s| {
        s.tab = Tab::ProjectPages;
        s.mobile_screen = MobileScreen::Detail;
        s.context.page = ProjectPageKind::Scratchpads;
        s.context.scratch_open = false;
        s.context.sidebar_open = false;
        s.ensure_context_loaded();
    }),
    ("worktrees", |s| {
        s.tab = Tab::ProjectPages;
        s.mobile_screen = MobileScreen::Detail;
        s.context.page = ProjectPageKind::Worktrees;
        s.context.sidebar_open = false;
        s.ensure_context_loaded();
    }),
    // Wave 2 Slice A: command palette, hero launcher, ContextHeader popovers, sidebar views.
    ("palette", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.open_palette();
    }),
    ("hero-launch", |s| {
        s.drawer_open = false;
        s.composer = rune::TextEdit::new("");
        s.open_new_conversation();
        s.mobile_screen = MobileScreen::Detail;
    }),
    ("context-popover", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.ensure_context_loaded();
        s.ensure_session_context_loaded();
        s.nav.popover = Some(crate::state::palette::ContextPopover::Worktrees);
    }),
    ("context-popover-todos", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        s.ensure_context_loaded();
        s.ensure_session_context_loaded();
        s.nav.popover = Some(crate::state::palette::ContextPopover::Todos);
    }),
    ("context-popover-secrets", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        seed_secrets(s);
        s.nav.popover = Some(crate::state::palette::ContextPopover::Secrets);
    }),
    ("secret-form", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        seed_secrets(s);
        s.open_secret_form(Some("secret_stripe"));
        s.secrets.form.value = rune::TextEdit::new("sk_test_example");
    }),
    ("sidebar-all-agents", |s| {
        s.tab = Tab::Conversation;
        s.nav.sidebar.all_agents = true;
    }),
    ("sidebar-needs-you", |s| {
        s.tab = Tab::Conversation;
        s.nav.sidebar.only_waiting = true;
    }),
    ("settings-look", |s| {
        s.tab = Tab::Settings;
        s.mobile_screen = MobileScreen::Detail;
        s.settings.section = SettingsSection::LookAndFeel;
        s.settings.mobile_list_open = false;
    }),
    ("settings-sandboxes", |s| {
        s.tab = Tab::Settings;
        s.mobile_screen = MobileScreen::Detail;
        s.settings.section = SettingsSection::Sandboxes;
        s.settings.mobile_list_open = false;
    }),
    ("launch-sandbox", |s| {
        s.drawer_open = false;
        s.composer = rune::TextEdit::new("");
        s.sandboxes.local_settings =
            Some(crate::state::sandboxes::demo_settings_view(true, true, 1, 1));
        s.open_new_conversation();
        s.choose_launch_harness(patterm_protocol::harnesses::HarnessId::Codex);
        s.mobile_screen = MobileScreen::Detail;
    }),
    ("conv-sandbox", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        let mut ws = crate::state::sandboxes::demo_sandbox_workspace();
        ws.state = patterm_protocol::sandboxes::SandboxState::Provisioning;
        ws.phase = patterm_protocol::sandboxes::SandboxPhase::SyncingSource;
        ws.status_message = Some("Syncing committed Git bundle into /workspace…".into());
        ws.can_cancel = true;
        ws.can_retrieve = false;
        ws.can_resume = false;
        s.adopt_sandbox_workspace(ws.clone());
        s.sandbox_open_session(&ws.id);
    }),
    ("conv-sandbox-git", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        let ws = crate::state::sandboxes::demo_sandbox_workspace();
        s.adopt_sandbox_workspace(ws.clone());
        s.sandbox_open_session(&ws.id);
    }),
    ("conv-sandbox-failed", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        let mut ws = crate::state::sandboxes::demo_sandbox_workspace();
        ws.state = patterm_protocol::sandboxes::SandboxState::Failed;
        ws.phase = patterm_protocol::sandboxes::SandboxPhase::Failed;
        ws.status_message = Some("Provisioning failed while bootstrapping Sprite".into());
        ws.error = Some("Sprites API returned 503 while starting sandbox container.".into());
        ws.can_cancel = false;
        ws.can_retrieve = false;
        ws.can_resume = false;
        ws.has_publish_request = None;
        ws.last_retrieval = None;
        ws.unsent_prompts = vec![
            "Implement the Git bring-forward confirmation guard and check WASM builds.".into(),
            "Run clippy and verify desktop + mobile layout snapshots.".into(),
        ];
        s.sandboxes.git_statuses.remove(&ws.id);
        s.adopt_sandbox_workspace(ws.clone());
        s.sandbox_open_session(&ws.id);
    }),
    ("conv-sandbox-destroyed-prompts", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        let mut ws = crate::state::sandboxes::demo_sandbox_workspace();
        ws.state = patterm_protocol::sandboxes::SandboxState::Destroyed;
        ws.phase = patterm_protocol::sandboxes::SandboxPhase::Destroyed;
        ws.status_message = Some("Sprite destroyed and verified deleted".into());
        ws.cleanup_verified = true;
        ws.can_cancel = false;
        ws.can_retrieve = false;
        ws.can_resume = false;
        ws.can_destroy = false;
        ws.has_publish_request = None;
        ws.last_retrieval = None;
        ws.unsent_prompts = vec![
            "Follow up with clippy --all-targets after the first task finishes.".into(),
            "Verify mobile viewport layout at 390x844.".into(),
        ];
        ws.unconfirmed_prompts = vec!["Run the database migration dry-run before pushing.".into()];
        s.sandboxes.git_statuses.remove(&ws.id);
        s.adopt_sandbox_workspace(ws.clone());
        s.sandbox_open_session(&ws.id);
    }),
    ("sandbox-git-modal", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        let ws = crate::state::sandboxes::demo_sandbox_workspace();
        s.adopt_sandbox_workspace(ws.clone());
        s.sandbox_open_session(&ws.id);
        s.sandbox_open_git_modal(&ws.id);
    }),
    ("sandbox-pr-confirm", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        let ws = crate::state::sandboxes::demo_sandbox_workspace();
        s.adopt_sandbox_workspace(ws.clone());
        s.sandbox_open_session(&ws.id);
        if let Some(st) = s.sandboxes.git_statuses.get_mut(&ws.id) {
            let head = st.retrieved_head.clone();
            st.local_branch_head = head.clone();
            st.imported_commit = head.clone();
            st.pushed_commit = head;
            st.import_preflight = patterm_protocol::sandboxes::SandboxGitActionPreflight {
                allowed: false,
                reason: Some("Already imported.".into()),
            };
            st.push_preflight = patterm_protocol::sandboxes::SandboxGitActionPreflight {
                allowed: false,
                reason: Some("Already pushed to origin.".into()),
            };
            st.open_pr_preflight = patterm_protocol::sandboxes::SandboxGitActionPreflight {
                allowed: true,
                reason: None,
            };
        }
        s.sandbox_open_git_modal(&ws.id);
        s.sandbox_git_begin_pr();
    }),
    ("settings-labels", |s| {
        s.tab = Tab::Settings;
        s.mobile_screen = MobileScreen::Detail;
        s.settings.section = SettingsSection::StatusLabels;
        s.settings.mobile_list_open = false;
        s.settings_edit_label("label_review");
    }),
    ("settings-label-list", |s| {
        s.tab = Tab::Settings;
        s.mobile_screen = MobileScreen::Detail;
        s.settings.section = SettingsSection::StatusLabels;
        s.settings.mobile_list_open = false;
    }),
    ("settings-bots", |s| {
        s.tab = Tab::Settings;
        s.mobile_screen = MobileScreen::Detail;
        s.settings.section = SettingsSection::Bots;
        s.settings.mobile_list_open = false;
    }),
    ("routines", |s| {
        s.tab = Tab::Routines;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
        s.open_routines_list();
    }),
    ("routine-report", |s| {
        s.tab = Tab::Routines;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
        s.open_routine("routine_roundup");
    }),
    ("routine-new", |s| {
        s.tab = Tab::Routines;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
        s.open_new_routine();
    }),
    ("routine-edit", |s| {
        s.tab = Tab::Routines;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
        s.open_edit_routine("routine_roundup");
        s.routines.draft.advanced = true;
    }),
    ("routine-script", |s| {
        s.tab = Tab::Routines;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
        s.open_edit_routine("routine_audit");
        s.routines.draft.advanced = true;
    }),
    ("feed", |s| {
        s.tab = Tab::Feed;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
    }),
    ("usage", |s| {
        s.tab = Tab::Usage;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
        s.ensure_usage_loaded();
    }),
    ("sandboxes-dashboard", |s| {
        s.tab = Tab::Sandboxes;
        s.mobile_screen = MobileScreen::Detail;
        s.context.sidebar_open = false;
        s.ensure_sandboxes_dashboard_loaded();
    }),
    ("history", |s| {
        s.tab = Tab::ProjectPages;
        s.mobile_screen = MobileScreen::Detail;
        s.context.page = ProjectPageKind::History;
        s.context.sidebar_open = false;
        s.ensure_context_loaded();
    }),
    ("handoff-modal", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        for row in &mut s.messages {
            row.streaming = false;
        }
        s.open_handoff_active();
    }),
    ("handoff-divider", |s| {
        s.tab = Tab::Conversation;
        s.mobile_screen = MobileScreen::Detail;
        s.drawer_open = false;
        for row in &mut s.messages {
            row.streaming = false;
        }
        let info = patterm_protocol::conversation::HandoffInfo {
            from_provider: "claude".into(),
            from_model: Some("claude-opus-4-6".into()),
            to_provider: "codex".into(),
            to_model: Some("gpt-5.4".into()),
            from_conversation_id: Some("conv_demo_01".into()),
            from_session_id: Some("sess_demo_01".into()),
            turns_seeded: 5,
            total_source_messages: 42,
            recap_included: true,
            handed_off_at: "2026-12-31T19:45:00Z".into(),
            seed_preview: Some(
                "[Conversation handoff — continued from Claude Code (claude-opus-4-6) to Codex (gpt-5.4).]\n\nEarlier transcript ID: conv_demo_01\nUse `history_outline`, `history_grep`, and `history_get` whenever you need earlier turns."
                    .into(),
            ),
        };
        let divider = crate::state::chat_row::from_message(
            patterm_protocol::conversation::Message::handoff_divider("handoff_divider:demo", info),
            false,
        );
        let idx = s.messages.len().min(2);
        s.messages.insert(idx, divider);
    }),
];

/// Two secrets for the open agent, one still wanted, as the server lists them.
fn seed_secrets(s: &mut AppState) {
    let secret = |id: &str, name: &str, purpose: &str, status: &str, until: Option<&str>| {
        serde_json::json!({
            "id": id, "project_id": "p", "session_id": "s", "name": name, "kind": "api_key",
            "purpose": purpose, "status": status, "allowed_hosts": ["api.stripe.com"],
            "uses": ["proxy"], "injection": null, "expires_at": until,
            "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z",
        })
    };
    s.secrets_follow();
    s.secrets_on_net_reply(
        "secrets:list:1",
        true,
        Some(serde_json::json!({
            "keyring_protected": false,
            "secrets": [
                secret("secret_stripe", "stripe_test", "Run the checkout tests against Stripe", "requested", None),
                secret("secret_sentry", "sentry_token", "", "ready", Some("2026-12-31T09:00:00.000Z")),
            ],
        })),
        None,
    );
}

fn app_spec(init: fn() -> AppState) -> AppSpec<AppState> {
    AppSpec {
        title: "Patterm",
        size: (1280.0, 800.0),
        min_size: Some((360.0, 480.0)),
        init,
        view: views::view,
        scenes: SCENES,
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        setup: Some(|s: &mut AppState, waker: Waker| {
            s.images = rune::ImageCache::new(waker.clone());
            crate::state::attachment_preview::set_waker(waker.clone());
            crate::state::settings::notifications::set_waker(waker.clone());
            s.figures.set_waker(waker.clone());
            crate::mcp_app_desktop::set_waker(waker.clone());
            crate::mcp_app_android::set_waker(waker);
        }),
        poll: Some(|s: &mut AppState, now: f64, tx: &mut Tx| s.poll(now, tx)),
        on_key: Some(app_on_key),
    }
}

/// Counts shortcuts for opt-in usage telemetry, then takes the app's own before the focused
/// control sees them.
pub(crate) fn app_on_key_capture(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    crate::state::telemetry::observe_key(s, ev);
    s.shortcut_key(ev, tx)
}

fn app_on_focus(s: &mut AppState, focused: bool, tx: &mut Tx) {
    s.notifications_on_focus(focused, tx);
    s.onboarding_on_focus(focused);
    if !focused {
        s.nav.navigating = false;
    }
}

/// Window keys unhandled by the focused control: moving between pinned panels, and the palette
/// (`Cmd+K`, and its keys while open), first, then Escape dismissal of shell overlays, then diff review keys.
pub(crate) fn app_on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // Nothing behind this page may act. Android's Back still leaves the app.
    if s.quit != crate::state::Quit::No {
        return !(cfg!(target_os = "android") && ev.key == Key::Escape);
    }
    if s.waiting() && (!s.startup.ready || s.startup.licences) {
        if s.startup.licences && ev.key == Key::Escape {
            s.startup.licences = false;
            return true;
        }
        if ev.key == Key::Escape && s.startup.opened.is_some() {
            s.startup.close_saved();
            return true;
        }
        // An unreachable server must not trap Android users on the retry screen.
        return !(cfg!(target_os = "android") && !s.startup.ready && ev.key == Key::Escape);
    }
    if s.pins_key(ev, tx) || views::palette::handle_key(s, ev, tx) {
        return true;
    }
    if ev.key == Key::Escape && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo {
        if s.shell.project_action.is_some() {
            s.close_project_action();
            return true;
        }
        if s.shell.confirm.is_some() {
            s.cancel_confirm();
            return true;
        }
        if s.handoff.open {
            s.close_handoff_modal();
            return true;
        }
        if s.shell.new_agent_open {
            s.close_new_agent();
            return true;
        }
        if s.shell.new_project_open {
            s.close_new_project();
            return true;
        }
        if s.shell.notification_tray_open {
            s.shell.notification_tray_open = false;
            return true;
        }
        if s.shell.bot_picker_open {
            s.shell.bot_picker_open = false;
            return true;
        }
        if s.project_menu_open {
            s.project_menu_open = false;
            return true;
        }
        if s.nav.agent_menu_open {
            s.nav.agent_menu_open = false;
            return true;
        }
        if s.nav.popover.is_some() {
            s.close_context_popover();
            return true;
        }
        if s.context.mobile_sheet_open {
            s.context.mobile_sheet_open = false;
            return true;
        }
        if !s.has_blocking_modal() && s.mcp_app_close_fullscreen() {
            return true;
        }
        if !s.has_blocking_modal() && s.gallery.selected.take().is_some() {
            return true;
        }
        if s.close_bot_work_log() {
            return true;
        }
        // An open list in the automation form or sandboxes dashboard closes itself first.
        if !s.has_blocking_modal() {
            if s.tab == Tab::Routines && s.routines_picker_open() {
                return false;
            }
            if s.tab == Tab::Sandboxes
                && (s.sandboxes.dashboard.project_combo.is_open()
                    || s.sandboxes.dashboard.host.picker.is_open())
            {
                return false;
            }
            if s.routines_step_back() {
                return true;
            }
        }
        // Escape closes a feed reply before it leaves the feed.
        if !s.has_blocking_modal() && s.tab == Tab::Feed && s.feed.replying.take().is_some() {
            tx.instant();
            return true;
        }
        // Escape leaves a desktop standalone page (Settings, Usage, Automations) for the
        // workbench it opened from.
        if !s.has_blocking_modal()
            && s.tab.is_standalone()
            && s.mobile_screen == MobileScreen::Detail
            && s.shell.mobile_section == MobileSection::Context
        {
            s.open_mobile_home();
            return true;
        }
        if !s.has_blocking_modal() && s.leave_standalone_page() {
            tx.instant();
            return true;
        }
    }
    if s.tab == Tab::Diff {
        s.diff_state.key(ev, tx)
    } else {
        false
    }
}

fn wire_live_network(handle: rune::AppHandle<AppState>) {
    let url = default_server_url();
    let event_handle = handle.clone();
    handle.update(move |st, _tx| {
        let h = event_handle.clone();
        let feeds = st.terminal_feeds.clone();
        let net = NetClient::connect(
            url,
            std::sync::Arc::new(move |ev| {
                // Terminal output goes to its screen, and the compositor draws that.
                if let crate::net::NetEvent::TerminalFrame(bytes) = &ev {
                    if feeds.apply(bytes) {
                        h.wake();
                    }
                    return;
                }
                h.update(move |st, tx| {
                    // Agent lists slide only when a workbench sync reorders them. Other
                    // events (streamed text, frames, replies) never compute the order.
                    use crate::net::NetEvent;
                    let reorders = match &ev {
                        NetEvent::RpcReply { id, .. } => id.starts_with("workbench:"),
                        NetEvent::ServerPush { kind, .. } => kind == "workbench-patch",
                        _ => false,
                    };
                    let before = reorders.then(|| crate::views::sidebar::agent_list_order(st));
                    st.on_net_event(ev, tx);
                    if let Some(before) = before {
                        crate::views::sidebar::animate_agent_reorder(&before, st, tx);
                    }
                });
            }),
        );
        st.attach_net(net);
    });
}

rune::android_main!(run_native);

#[cfg(not(target_arch = "wasm32"))]
pub fn run_native() {
    #[cfg(not(target_os = "android"))]
    if desktop::print_info() {
        return;
    }
    #[cfg(target_os = "android")]
    let demo_mode = false;
    #[cfg(not(target_os = "android"))]
    let demo_mode =
        std::env::args().any(|arg| matches!(arg.as_str(), "--snap" | "--snap-all" | "--demo"));
    #[cfg(not(target_os = "android"))]
    {
        // Demo and snapshot runs never read the person's settings, sign-in or running window.
        if !demo_mode && !rune::is_headless() && !desktop::prepare() {
            return;
        }
        if !demo_mode && !rune::is_headless() {
            notifications::register(desktop::shares_window());
        }
        desktop::name_window();
    }
    let init: fn() -> AppState = if demo_mode {
        AppState::demo
    } else {
        || {
            #[cfg(not(target_os = "android"))]
            if !rune::is_headless() {
                let mut state = AppState::live();
                state.load_prefetch_choice();
                state.load_sidebar_width();
                state.load_drawer_height();
                return state;
            }
            AppState::live()
        }
    };
    let app = App::new(app_spec(init))
        .compositor(TerminalCompositor::new())
        .on_focus(app_on_focus)
        .on_ime(views::terminal::on_ime)
        .on_key_capture(app_on_key_capture);
    // On desktop Linux a touchpad follows the fingers without Rune's synthesized coast or edge
    // rubber-band. Touchscreens keep their momentum. Wheel notches keep Rune's glide, since a
    // 120 pt notch landing in one frame reads as stutter, but ease out only: the default
    // ease-in holds the first visible movement back by several frames on a fast display.
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    ))]
    let app = app
        .trackpad_momentum(false)
        .wheel_curve(rune::WheelCurve::CubicBezier(0.0, 0.0, 0.58, 1.0));
    #[cfg(not(target_os = "android"))]
    let app = app.on_window(notifications::window_opened);
    #[cfg(windows)]
    let app = app.on_open_url(notifications::open_url);
    let handle = app.handle();
    // Before the window opens, so a click that started the app on macOS arrives too.
    #[cfg(not(target_os = "android"))]
    if !demo_mode {
        notifications::listen(handle.clone());
    }
    #[cfg(target_os = "android")]
    android::start_reader(handle.clone());
    let started = std::sync::Once::new();
    // `on_ready` is skipped by headless `--snap` runs, keeping snapshots 100% deterministic.
    app.on_ready(move |_| {
        if demo_mode {
            return;
        }
        let h = handle.clone();
        started.call_once(move || {
            wire_live_network(h);
        });
    })
    .run();
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    let app = App::new(app_spec(AppState::live))
        .compositor(TerminalCompositor::new())
        .on_focus(app_on_focus)
        .on_ime(views::terminal::on_ime)
        .on_key_capture(app_on_key_capture)
        .full_viewport();
    let handle = app.handle();
    let pop_handle = handle.clone();
    history::install(move || {
        pop_handle.update(|st, tx| {
            tx.instant();
            st.handle_browser_popstate();
        });
    });
    let link_handle = handle.clone();
    history::on_link(move |url| {
        link_handle.update(move |st, tx| {
            tx.instant();
            st.open_link(&url);
        });
    });
    let paste_handle = handle.clone();
    history::on_paste(move || {
        paste_handle.update(|st, _| st.paste_begins());
    });
    let app_size_handle = handle.clone();
    let app_mode_handle = handle.clone();
    let app_msg_handle = handle.clone();
    mcp_app_web::install(
        move |key, height| {
            app_size_handle.update(move |st, _| {
                st.mcp_app_set_height(&key, height);
            });
        },
        move |key, fullscreen| {
            app_mode_handle.update(move |st, _| {
                st.mcp_app_set_fullscreen(&key, fullscreen);
            });
        },
        move |key, text, web_token| {
            app_msg_handle.update(move |st, _| {
                if !st.mcp_app_stage_message(&key, text, Some(web_token)) {
                    mcp_app_web::resolve_message(web_token, false);
                }
            });
        },
    );
    wire_live_network(handle);
    app.run();
}
