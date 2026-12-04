//! Writes the client API's TypeScript bindings to `resources/js/api/generated/`.
//!
//! One test exports every type, rather than ts-rs's `#[ts(export)]` test per
//! type, so the files can be finished before they're written: ts-rs leaves a
//! trailing space before each doc comment. A test run then rewrites the
//! bindings only when a type has changed.

use std::path::Path;

use ts_rs::{Config, TS};

use crate::*;

/// Exports `$type` and the types it uses into `config`'s directory.
macro_rules! export {
    ($config:expr, [$($type:ty,)+]) => {
        $(<$type as TS>::export_all($config).expect(stringify!($type));)+
    };
}

#[test]
fn export_bindings() {
    let staging = tempfile::tempdir().expect("staging directory");
    let config = Config::new().with_out_dir(staging.path());
    // Every type the client imports. A type left out still exports when a
    // listed one uses it; one nothing uses has no binding, and the client's
    // typecheck says so.
    export!(
        &config,
        [
            browser::BrowserState,
            browser::BrowserFrame,
            browser::BrowserFrameQuery,
            browser::BrowserInputRequest,
            browser::BrowserNavigate,
            browser::BrowserNavigated,
            browser::BrowserSelectTab,
            browser::BrowserHelpReply,
            changes::ChangeTopic,
            remote::RemoteAccessMode,
            remote::RemoteAccess,
            remote::RunningAccess,
            remote::TailscaleView,
            remote::RemoteAccessView,
            remote::RemoteAccessSaved,
            updates::UpdateSettingsChange,
            updates::UpdateState,
            updates::UpdateApply,
            updates::UpdateApplied,
            conversation::Snapshot,
            conversation::OlderPage,
            conversation::TaskOutput,
            conversation::Event,
            directories::DirectoryQuery,
            directories::DirectoryListing,
            directories::DirectoryEntry,
            error::ApiError,
            palette::CommandContext,
            palette::CommandList,
            palette::CommandGroup,
            palette::CommandKind,
            palette::Command,
            palette::CommandInput,
            palette::CommandTarget,
            palette::CommandResult,
            palette::Navigate,
            palette::RendererAction,
            palette::RunCommand,
            processes::ProcessKind,
            processes::ProcessStatus,
            processes::Activity,
            processes::Process,
            processes::CreateProcess,
            processes::CreatedProcess,
            processes::UpdateProcess,
            processes::UpdatedProcess,
            processes::RenameProcess,
            processes::StoppedProcess,
            processes::ClosedProcesses,
            projects::Project,
            projects::ProjectKind,
            projects::NewProject,
            projects::CreatedProject,
            projects::ProjectRename,
            projects::ProjectLogo,
            projects::LogoCandidates,
            projects::LogoCandidate,
            session::ServerSession,
            session::SignIn,
            session::SignedIn,
            session::PasswordChange,
            session::PasswordState,
            settings::AppearanceSettings,
            settings::UiFont,
            settings::UiFontPreset,
            settings::TerminalFont,
            settings::TerminalFontPreset,
            settings::ConversationWidth,
            settings::ConversationBreakout,
            settings::DiffViewer,
            settings::WorkspaceLayout,
            settings::SidebarState,
            search::SearchQuery,
            search::SearchResponse,
            search::SearchResult,
            search::SearchTarget,
            secrets::SecretKind,
            secrets::SecretUse,
            secrets::SecretStatus,
            secrets::InjectionPlace,
            secrets::SecretInjection,
            secrets::SessionSecret,
            secrets::SessionSecrets,
            secrets::SecretValues,
            secrets::SaveSecret,
            secrets::SavedSecret,
            secrets::RemoveSecret,
            secrets::RemovedSecret,
            socket::SocketRequest,
            socket::SocketReply,
            socket::ServerEvent,
            socket::ControlChange,
            socket::TerminalMouseMode,
            socket::MouseReporting,
            socket::TerminalClipboard,
            mcp_servers::McpServerList,
            mcp_servers::SaveMcpServer,
            mcp_servers::McpServerDeleted,
            mcp_servers::McpImportResult,
            mcp_servers::McpTestResult,
            mcp_servers::StartMcpSignIn,
            mcp_servers::McpSignInStart,
            mcp_servers::McpCallbackUrl,
            mcp_servers::McpSignedIn,
            mcp_servers::McpCallbackPaste,
            mcp_servers::McpToolPermissions,
            mcp_servers::SetMcpToolPermission,
            status_labels::StatusLabelColor,
            status_labels::StatusLabelCreator,
            status_labels::StatusLabel,
            status_labels::StatusLabelSettings,
            status_labels::SaveStatusLabel,
            status_labels::SetStatusLabel,
            status_labels::PinnedStatusLabel,
            status_labels::StatusLabelBadge,
            tab_layouts::TabFolder,
            tab_layouts::StoredTabLayout,
            tab_layouts::SaveTabLayout,
            terminals::TerminalSubscribe,
            terminals::TerminalSize,
            terminals::TerminalSubscribed,
            terminals::TerminalResize,
            terminals::TerminalConfigure,
            terminals::TerminalRequest,
            workbench::WorkbenchSnapshot,
            workbench::ProjectWorkbench,
            workbench::WorkbenchProject,
            workbench::WorkbenchSince,
            workbench::WorkbenchRead,
            workbench::WorkbenchPatch,
            workbench::WorkbenchChanges,
            workbench::ProjectsPatch,
            workbench::ProjectPatch,
            workbench::KeyedPatch,
            workbench::Placed,
            workbench::WorkbenchRecordQuery,
            workbench::WorkbenchRecord,
            worktrees::Worktree,
            worktrees::CreateWorktree,
            worktrees::LinkWorktree,
            worktrees::CreatedWorktree,
            worktrees::WorktreeList,
            worktrees::AbandonedWorktree,
            diffs::DiffScope,
            diffs::DiffFileStatus,
            diffs::DiffQuery,
            diffs::DiffFileQuery,
            diffs::DiffFile,
            diffs::DiffBase,
            diffs::DiffTotals,
            diffs::DiffSummary,
            diffs::DiffFileContents,
            timers::TimerKind,
            timers::TimerStatus,
            timers::Timer,
            timers::SetTimer,
            uploads::UploadQuery,
            uploads::Uploaded,
            context::Page<context::Todo>,
            context::TodoStatus,
            context::TodoPriority,
            context::Todo,
            context::TodoBlocker,
            context::TodoLease,
            context::LeaseGrant,
            context::ScratchpadStatus,
            context::Scratchpad,
            context::Reference,
            context::Decision,
            context::StoredDecision,
            context::SessionWorktree,
            context::SessionContext,
            figures::FigureSettings,
            figures::FigurePage,
            figures::FigureTemplateRef,
            figures::StoredFigure,
            figures::TemplatePageQuery,
            figures::TemplatePage,
            figures::TemplatePublisher,
            figures::TemplateVersion,
            figures::TemplateHistory,
        ]
    );

    let generated = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/js/api/generated");
    for entry in std::fs::read_dir(staging.path()).expect("staged bindings") {
        let staged = entry.expect("staged binding").path();
        let exported = std::fs::read_to_string(&staged).expect("binding");
        let finished: String = exported
            .lines()
            .map(|line| format!("{}\n", line.trim_end()))
            .collect();
        let target = generated.join(staged.file_name().expect("file name"));
        if std::fs::read_to_string(&target).ok().as_deref() != Some(finished.as_str()) {
            std::fs::write(&target, finished).expect("write binding");
        }
    }
}
