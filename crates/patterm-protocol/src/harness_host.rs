//! The harness host's socket protocol, shared by `patterm-host harness` and
//! the server's client for it.
//!
//! The framing is every `patterm-host` role's: JSON-line requests
//! `{id, method, params}` in; length-prefixed frames out (`u32` LE length,
//! a type byte, the payload), control responses as [`FRAME_CONTROL`].
//!
//! | method | params | result |
//! |---|---|---|
//! | `host.handshake` | — | [`Handshake`] |
//! | `harness.list` | — | [`Sessions`] |
//! | `harness.start` | [`Start`] | [`SessionInfo`] |
//! | `harness.subscribe` | [`SessionRef`] | [`Subscribed`] |
//! | `harness.unsubscribe` | [`SessionRef`] | `{}` |
//! | `harness.snapshot` | [`SessionRef`] with optional `known` receipt | [`Subscribed`] with optional `receipt`, or matching `unchanged` |
//! | `harness.older` | [`OlderRequest`] | [`OlderPage`](crate::conversation::OlderPage) |
//! | `harness.command` | [`CommandRequest`] | the command's result |
//! | `harness.stop` | [`SessionRef`] | `{}` |
//! | `harness.drain` | — | `{}`; the host exits once its last session ends |
//! | `harness.opencode_restart` | [`OpenCodeRestart`] | [`OpenCodeRestarted`] |
//! | `harness.opencode_session_directory` | [`OpenCodeSessionDirectory`] | [`OpenCodeSessionLocated`] |
//!
//! A subscribed session's events arrive as [`FRAME_EVENTS`] frames holding
//! [`EventBatch`]. Revisions count up by one within an epoch; a reader that
//! sees a gap or a new epoch takes a fresh snapshot instead of buffering. A
//! controller that can't keep up is disconnected; it reconnects, lists the
//! sessions and subscribes again.
//!
//! A [`FRAME_SESSION`] frame holds a [`SessionInfo`] whenever a session ends
//! or fails on its own, subscribed or not, so the server never has to poll.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::conversation::{DeliveryStatus, Event, Snapshot};

pub const PROTOCOL_VERSION: u32 = 1;
pub const ROLE: &str = "harness";
pub const FRAME_CONTROL: u8 = 0x01;
pub const FRAME_EVENTS: u8 = 0x20;
pub const FRAME_SESSION: u8 = 0x21;
/// A `thread/realtime/*` notification for one subscribed session.
pub const FRAME_REALTIME: u8 = 0x22;

/// A native voice notification, passed through as Codex sent it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealtimeEvent {
    pub session_id: String,
    pub method: String,
    pub params: Map<String, Value>,
}

/// Optional `thread/realtime/start` parameters a voice profile sets.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RealtimeVoiceOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegation_ack_filler: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_reasoning_status: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub realtime_start_instructions: Option<String>,
}

/// Context the voice model starts with. Realtime v3 only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealtimeInitialItem {
    pub role: String,
    pub text: String,
}

/// How the host reaches the realtime session. WebRTC browsers carry audio
/// themselves; the desktop shell sends PCM over Patterm's own socket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RealtimeTransport {
    Websocket,
    Webrtc { sdp: String },
}

/// A realtime session the host starts on the Codex thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealtimeStart {
    pub transport: RealtimeTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<RealtimeVoiceOptions>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub initial_items: Vec<RealtimeInitialItem>,
}

/// One PCM chunk, as Codex's `thread/realtime/appendAudio` and output
/// notifications carry it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeAudioChunk {
    /// Base64 PCM16.
    pub data: String,
    pub sample_rate: u32,
    pub num_channels: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples_per_channel: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
}

/// A `harness.start` refusal whose cause the server needs to tell apart:
/// the resumed Codex thread was never saved, so it can only start fresh.
pub const REFUSED_UNMATERIALISED_CODEX_THREAD: &str = "codex_thread_unmaterialised";

/// A sandboxed `harness.start` refusal when the remote sandbox endpoint is
/// disconnected or unreachable.
pub const REFUSED_SANDBOX_DISCONNECTED: &str = "sandbox_disconnected";

/// A sandboxed `harness.start` refusal when a launch violates fail-closed
/// sandbox isolation policy (for example, local MCP servers, host tools,
/// or disallowed host credentials/settings).
pub const REFUSED_SANDBOX_POLICY: &str = "sandbox_policy";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handshake {
    pub protocol_version: u32,
    pub role: String,
    pub host_id: String,
    pub incarnation: String,
    pub pid: u32,
}

pub use crate::harnesses::HarnessId as Harness;

/// Restarts the machine's shared OpenCode server with `executable`, such
/// as after a CLI update left it on an older version. Every running
/// OpenCode turn on it is interrupted, Patterm's or not, so only the user
/// asks for this. Live sessions reconnect on their own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCodeRestart {
    pub executable: PathBuf,
    /// How to reach the server when the host has no OpenCode session to
    /// borrow its client from: what a launch would send.
    pub daemon: OpenCodeDaemon,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCodeRestarted {
    /// The version the server runs now, which matches the CLI's.
    pub version: String,
}

/// Reads the directory an OpenCode session records now. `session_move`
/// changes it, so a restart resumes there. The session need not be
/// attached: an ended agent's is read too.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCodeSessionDirectory {
    pub executable: PathBuf,
    /// Where the CLI stands in for the server, if it has to.
    pub cwd: PathBuf,
    /// OpenCode's session ID.
    pub session_id: String,
    /// As for [`OpenCodeRestart::daemon`].
    pub daemon: OpenCodeDaemon,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCodeSessionLocated {
    /// None when the session records no directory.
    pub directory: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRef {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Start {
    /// The server's ID for the session; one host holds it at most once.
    pub session_id: String,
    /// Where transcript images are stored and served from by hash.
    pub images: Option<PathBuf>,
    pub launch: Launch,
}

/// What to run, as the server assembled it. Everything private travels
/// here, over the host's private socket, never in a process's arguments.
///
/// MCP servers arrive already in each harness's form: the server applies
/// each one's delivery (code mode or direct) and credentials stay behind
/// Patterm's shims. The host writes the context file
/// itself, owner-only, in the session's private directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "harness", rename_all = "lowercase")]
pub enum Launch {
    Claude(ClaudeLaunch),
    Codex(CodexLaunch),
    #[serde(rename = "opencode")]
    OpenCode(OpenCodeLaunch),
    Agy(AgyLaunch),
}

impl Launch {
    pub fn harness(&self) -> Harness {
        match self {
            Self::Claude(_) => Harness::Claude,
            Self::Codex(_) => Harness::Codex,
            Self::OpenCode(_) => Harness::OpenCode,
            Self::Agy(_) => Harness::Agy,
        }
    }
}

/// A remote Sprites sandbox MCP stdio shim endpoint for Claude Code.
/// When set, the host enforces strict remote-only MCP, disables all host
/// built-in tools, and retains normal interactive permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeRemote {
    /// MCP server name exposed to Claude (e.g. `"remote_ws"`).
    pub server_name: String,
    /// Path to the stdio MCP shim binary (`patterm-sandbox-mcp`).
    pub mcp_command: PathBuf,
    /// Arguments passed to `mcp_command` (e.g. `["--socket", socket_path]`).
    #[serde(default)]
    pub mcp_args: Vec<String>,
    /// Remote workspace directory inside the Sprite.
    pub remote_cwd: String,
    /// Private host Unix IPC socket for instant liveness checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
    /// When true, mutating and shell remote tools are disabled.
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeLaunch {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Claude's session ID: new, or the one to resume.
    pub native_id: String,
    pub resume: bool,
    #[serde(default)]
    pub mcp_config: PathBuf,
    pub context: String,
    pub settings: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// When true, Patterm centrally owns permission approvals: force the
    /// harness into ask-Patterm mode and disable native auto-approvers.
    #[serde(default)]
    pub auto_approval_managed: bool,
    /// Remote Sprites sandbox configuration. When set, the session runs in
    /// fail-closed remote-only MCP mode with no host built-in tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<ClaudeRemote>,
}

/// A remote Sprites sandbox endpoint for Codex (`app-server` + remote
/// `exec-server`). Travels only over the private `harness_host` socket,
/// never in process arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexRemote {
    pub environment_id: String,
    pub exec_server_url: String,
    pub auth_bearer_token: String,
    pub remote_cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_timeout_ms: Option<u64>,
}

/// One HTTP MCP server's header helper, before the host names the identity
/// file in it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexHeadersHelper {
    /// The server's `-c` key, such as `mcp_servers.docs`.
    pub key: String,
    /// The helper's argv: Patterm's shim, its mode, the server's ID and the
    /// socket. Paths and IDs only, since it reaches `ps`.
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexLaunch {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    /// Patterm's launch metadata only; see `codex::CodexLaunch::config`.
    pub env: Vec<(String, String)>,
    pub config: Vec<String>,
    /// Header helpers for HTTP MCP servers. Codex runs a helper with only
    /// `HOME` and `PATH`, so it can't read the identity file's path from
    /// app-server's environment; the host, which picks that path, appends
    /// `--identity-file <path>` to each command and sets it as
    /// `<key>.http_headers_helper`.
    #[serde(default)]
    pub headers_helpers: Vec<CodexHeadersHelper>,
    pub identity: Option<String>,
    pub resume_id: Option<String>,
    pub context: String,
    /// Bot and assistant instructions, tracked across resumes of this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<CodexInstructions>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
    /// The tier was picked in Patterm, so every turn sends it.
    #[serde(default)]
    pub service_tier_explicit: bool,
    /// Plan mode, as last configured.
    #[serde(default)]
    pub plan_mode: bool,
    /// The plan whose approval was last answered, so it isn't asked again.
    #[serde(default)]
    pub answered_plan: Option<String>,
    /// When true, Patterm centrally owns permission approvals: force Codex
    /// to route approval requests to `user` instead of `auto_review`.
    #[serde(default)]
    pub auto_approval_managed: bool,
    /// Remote Sprites sandbox configuration. When set, Codex binds to this
    /// sole remote `exec-server` environment and fails closed if disconnected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<CodexRemote>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexInstructions {
    pub digest: String,
    /// The resumed thread needs a hidden developer update before accepting prompts.
    pub refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgyLaunch {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub resume_id: Option<String>,
    pub context: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub restore_saved_settings: bool,
    pub mcp_servers: Vec<Value>,
    pub settings_directory: PathBuf,
    pub brain: PathBuf,
    /// When true, Patterm centrally owns permission approvals: force ACP into
    /// default ask mode and disable the host MCP auto-approve short-circuit.
    #[serde(default)]
    pub auto_approval_managed: bool,
}

/// An OpenCode session. The first one a host starts also sets up its shared
/// daemon client; later ones must agree on `daemon`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenCodeLaunch {
    pub daemon: OpenCodeDaemon,
    pub executable: PathBuf,
    pub cwd: PathBuf,
    pub resume_id: Option<String>,
    pub name: Option<String>,
    pub context: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub reconnect_mcp: bool,
    /// The user's MCP servers as OpenCode configs, by name. Their
    /// credentials stay behind Patterm's shims.
    pub mcp_servers: Vec<(String, Value)>,
    /// Accepted prompts the transcript hadn't shown when last saved.
    #[serde(default)]
    pub tracked: Vec<TrackedPrompt>,
    /// When true, Patterm centrally owns permission approvals: apply a
    /// session-scoped `*: ask` ruleset without editing OpenCode's config.
    #[serde(default)]
    pub auto_approval_managed: bool,
}

/// An OpenCode prompt that was sent but not yet seen in the transcript.
/// The server saves these, so a restart still settles them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedPrompt {
    /// The native ID, `msg_…`.
    pub message_id: String,
    pub text: String,
    pub files: u32,
    pub state: TrackedState,
    /// ISO 8601.
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackedState {
    /// The send's reply was lost; only positive evidence settles it.
    Uncertain,
    Pending,
    /// It left the inbox without reaching the transcript.
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCodeDaemon {
    pub state_home: PathBuf,
    pub home: PathBuf,
    pub env: Vec<(String, String)>,
    /// Holds the persistent bridge token, `opencode-bridge-token`.
    pub token_directory: PathBuf,
    /// Patterm's MCP shim as a stdio command, and the socket it reaches
    /// Patterm on: the bridge every session in a directory shares.
    pub shim: Vec<String>,
    pub socket: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sessions {
    pub sessions: Vec<SessionInfo>,
    /// Session IDs whose start is still running on the host. `None` from
    /// older hosts, which did not track pending starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub harness: Harness,
    /// The harness's own session or thread ID, for resume.
    pub native_id: String,
    /// Changes whenever the session's revisions restart.
    pub epoch: String,
    pub status: DeliveryStatus,
    /// The agent exited; the session stays readable until it's stopped.
    pub ended: bool,
    /// Why the session stopped working, when it did.
    pub failure: Option<String>,
    /// Launch fields the session changed since it started, to save for its
    /// next launch, named as in its launch spec. A session that changes
    /// them sends its info again. Codex: `model`, `effort`, `service_tier`,
    /// `service_tier_explicit`, `plan_mode` and `answered_plan`. OpenCode:
    /// `tracked`, the [`TrackedPrompt`]s to hand back in its next launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<Value>,
    /// The bot instructions Codex accepted on this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_instructions: Option<String>,
}

/// A snapshot, and the epoch its revision belongs to. After
/// `harness.subscribe`, events with a higher revision follow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscribed {
    pub epoch: String,
    pub snapshot: Snapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OlderRequest {
    pub session_id: String,
    pub cursor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventBatch {
    pub session_id: String,
    pub epoch: String,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandRequest {
    pub session_id: String,
    pub command: Command,
}

/// One driver call. A command the session's harness lacks is refused.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    /// Returns a [`PromptOutcome`] once the harness took the prompt, or an
    /// error if it was refused before reaching the agent.
    Prompt(Prompt),
    /// A Patterm-authored prompt whose text must not be mirrored into
    /// Patterm's own durable prompt tables. OpenCode treats it as relayed:
    /// neither tracked nor reconciled. It is a distinct op so an older host
    /// fails to decode the command instead of ignoring a new field.
    FocusPrompt(Prompt),
    /// Whether a prompt reached the transcript: `accepted` or `unknown`.
    Delivery {
        client_message_id: String,
    },
    Interrupt,
    /// OpenCode: steer a queued prompt into the turn, or withdraw it.
    UpdateQueued {
        message_id: String,
        steer: bool,
    },
    Permission {
        request_id: String,
        reply: PermissionReply,
    },
    Question {
        request_id: String,
        answers: Vec<Vec<String>>,
    },
    Form {
        request_id: String,
        action: FormAction,
        content: Map<String, Value>,
    },
    /// A composer selector, as the client names it.
    Configure {
        selector: String,
        value: String,
    },
    StopTask {
        task_id: String,
    },
    /// A task's output: what's new `since` a previous read, or the page
    /// before `cursor`.
    TaskOutput {
        task_id: String,
        #[serde(default)]
        since: Option<String>,
        #[serde(default)]
        cursor: Option<String>,
    },
    Title {
        prompt: String,
    },
    Goal {
        action: GoalAction,
        objective: Option<String>,
    },
    /// Returns a [`PromptOutcome`], as `Command` and setting a goal do.
    Compact,
    /// A native slash command.
    Command {
        name: String,
        text: String,
    },
    /// Answers a WebRTC offer on the Codex thread and returns its SDP.
    RealtimeStart(RealtimeStart),
    /// Ends the Codex realtime call on this thread.
    RealtimeStop,
    /// PCM input for the shell's WebSocket voice transport.
    RealtimeAppendAudio(RealtimeAudioChunk),
    /// Text the voice model hears as context, such as a notification to
    /// announce.
    RealtimeAppendText {
        text: String,
    },
    /// Toggle Patterm Auto mode's forced ask-Patterm state on a live session.
    SetAutoApprovalManaged {
        enabled: bool,
    },
}

/// How a prompt, or a command that starts a turn, went. An error reply
/// instead means it was definitively refused, never admitted, so the
/// server frees its ID. Anything that fails after the native call may have
/// gone out is [`PromptOutcome::Uncertain`], never an error; the server
/// treats a lost connection or a timeout the same way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "delivery", rename_all = "snake_case")]
pub enum PromptOutcome {
    Accepted {
        /// The harness's ID for the message, where it has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        /// Waiting behind the running turn rather than starting one.
        #[serde(default)]
        queued: bool,
    },
    /// It may have reached the agent: record it, check with
    /// [`Command::Delivery`], never resend it blindly.
    Uncertain { error: String },
    /// A turn that takes no input is running, such as Codex compaction or
    /// an agy prompt turn: hold the prompt until that turn ends.
    Busy { turn_kind: String, error: String },
}

/// A prompt as the server resolved it: references and uploads already
/// checked against the session's worktree and the upload store. Each
/// harness turns them into its own content.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prompt {
    pub client_message_id: String,
    pub text: String,
    #[serde(default)]
    pub references: Vec<PromptReference>,
    #[serde(default)]
    pub attachments: Vec<PromptAttachment>,
}

/// A project file or directory the agent reads itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptReference {
    pub path: PathBuf,
    pub name: String,
    /// Relative to the worktree; ends in `/` for a directory.
    pub relative_path: String,
    #[serde(default)]
    pub directory: bool,
}

/// An upload. `data` holds the validated bytes, base64, for harnesses that
/// take content inline, so they send exactly what was checked.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptAttachment {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub data: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PermissionReply {
    Once,
    Always,
    Reject { message: Option<String> },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FormAction {
    Accept,
    Decline,
    Cancel,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoalAction {
    Set,
    Pause,
    Resume,
    Clear,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    /// The Focus op is a distinct tag, not an optional field. A host decoder
    /// from before the op fails the whole request, so it never falls back to
    /// a generic Prompt or mirrors the body.
    #[test]
    fn focus_prompt_fails_closed_on_an_old_decoder() {
        let request = json!({
            "session_id": "session",
            "command": {
                "op": "focus_prompt",
                "client_message_id": "00000000-0000-4000-8000-000000000000",
                "text": "scoped body",
            },
        });
        let decoded: CommandRequest =
            serde_json::from_value(request.clone()).expect("current command");
        assert!(matches!(decoded.command, Command::FocusPrompt(_)));

        #[derive(Deserialize)]
        struct OldRequest {
            #[allow(dead_code)]
            session_id: String,
            #[allow(dead_code)]
            command: OldCommand,
        }
        #[derive(Deserialize)]
        #[serde(tag = "op", rename_all = "snake_case")]
        enum OldCommand {
            #[allow(dead_code)]
            Prompt(Prompt),
        }
        assert!(
            serde_json::from_value::<OldRequest>(request).is_err(),
            "an old host must refuse the whole Focus command"
        );
    }

    #[test]
    fn remote_sandbox_launches_round_trip_and_stay_backward_compatible() {
        let local_claude = json!({
            "harness": "claude",
            "executable": "/usr/bin/claude",
            "cwd": "/tmp/ws",
            "env": [],
            "native_id": "00000000-0000-4000-8000-000000000000",
            "resume": false,
            "mcp_config": "/tmp/mcp.json",
            "context": "",
            "settings": null,
            "model": null,
            "effort": null
        });
        let decoded: Launch = serde_json::from_value(local_claude).expect("local claude");
        let Launch::Claude(claude) = decoded else {
            panic!("expected Claude launch");
        };
        assert!(claude.remote.is_none());

        let remote_claude = json!({
            "harness": "claude",
            "executable": "/usr/bin/claude",
            "cwd": "/tmp/host-cwd",
            "env": [],
            "native_id": "00000000-0000-4000-8000-000000000000",
            "resume": true,
            "context": "",
            "settings": null,
            "model": null,
            "effort": null,
            "remote": {
                "server_name": "remote_ws",
                "mcp_command": "/usr/local/bin/patterm-sandbox-mcp",
                "mcp_args": ["--socket", "/tmp/ws-daemon.sock"],
                "remote_cwd": "/workspace",
                "socket": "/tmp/ws-daemon.sock",
                "read_only": false
            }
        });
        let Launch::Claude(decoded_remote_claude) =
            serde_json::from_value::<Launch>(remote_claude).expect("remote claude")
        else {
            panic!("expected Claude launch");
        };
        assert_eq!(decoded_remote_claude.mcp_config, PathBuf::new());
        let remote = decoded_remote_claude.remote.expect("remote config");
        assert_eq!(remote.server_name, "remote_ws");
        assert_eq!(remote.remote_cwd, "/workspace");

        let remote_codex = json!({
            "harness": "codex",
            "executable": "/usr/bin/codex",
            "cwd": "/tmp/host-cwd",
            "env": [],
            "config": [],
            "identity": null,
            "resume_id": "thread-1",
            "context": "",
            "model": null,
            "effort": null,
            "service_tier": null,
            "remote": {
                "environment_id": "sprite-1",
                "exec_server_url": "ws://127.0.0.1:41234",
                "auth_bearer_token": "tok-123",
                "remote_cwd": "/workspace",
                "connect_timeout_ms": 20000
            }
        });
        let Launch::Codex(decoded_remote_codex) =
            serde_json::from_value::<Launch>(remote_codex).expect("remote codex")
        else {
            panic!("expected Codex launch");
        };
        let remote = decoded_remote_codex.remote.expect("remote codex config");
        assert_eq!(remote.environment_id, "sprite-1");
        assert_eq!(remote.remote_cwd, "/workspace");
        assert_eq!(remote.connect_timeout_ms, Some(20_000));
    }
}
