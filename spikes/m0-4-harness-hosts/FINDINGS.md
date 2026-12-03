# M0.4 Harness hosts: findings

## 1. Verdict

**PASS.** A plain tokio Rust host drove `claude -p` stream-json (33/33 checks) and `agy acp` (18/18 checks) live. That covered everything Patterm's TS adapters rely on, including permissions, every control_request subtype the TS code handles, interrupts and cancels, resume and load, the agy steer confirmed from the session inbox, and an agy subagent. Nothing needed a Node shim.

## 2. Question

> Harness hosts: drive from Rust (a) `claude -p` stream-json with permission prompts, `control_request` subtypes and resume, and (b) `agy acp` with its subagent and prompt-receipt handling.

## 3. What was built and how to rerun it

A standalone Cargo project (`spikes/m0-4-harness-hosts`):

| File | Lines | What |
|---|---|---|
| `src/lib.rs` | 128 | NDJSON child plumbing: spawn, line reader into mpsc, writer, capture log with redaction |
| `src/bin/claude_driver.rs` | 367 | Claude scenario. `classify_control_request` ports `receiveControlRequest` |
| `src/bin/acp_driver.rs` | 419 | ACP scenario: raw JSON-RPC, typed checks through `agent-client-protocol-schema`, a Rust port of the inbox receipt (protobuf decode) |
| `elicit_mcp.py` | 36 | Tiny stdio MCP server whose one tool calls `elicitation/create`, used to trigger Claude's `elicitation` control request |
| `fixtures/claude_control_requests.jsonl` | 6 | Frames for subtypes that can't be triggered cheaply (shapes taken from the claude 2.1.329 bundle) |
| `captures/*.jsonl` | | Every frame in and out of the last runs, redacted (no emails or tokens; checked) |

```sh
cd spikes/m0-4-harness-hosts
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
mbx run -q --bin claude_driver                # full Claude scenario, ~3 min, haiku
mbx run -q --bin claude_driver -- --fixtures  # parsing-only checks, no harness
mbx run -q --bin claude_driver -- --only perm,cancel   # steps: perm settings plan question elicit cancel interrupt task
mbx run -q --bin acp_driver                   # full agy scenario, ~4 min, gemini-4-hydrogen / low
mbx run -q --bin acp_driver -- --only steer   # steps: perm elicit steer cancel subagent
```

Harnesses ran in `/tmp/m04-claude-scratch` and `/tmp/m04-agy-scratch`. Claude got its MCP config per launch (`fixtures/empty-mcp.json` or `fixtures/elicit-mcp.json`). agy got `mcpServers: []`. No harness configuration was edited.

**Deviations from Patterm's real launch:**
- Claude ran with `--strict-mcp-config`, which keeps the user's own MCP servers out of the spike. Patterm omits it.
- Claude ran in `--permission-mode default` rather than `auto`, so that tools prompt.
- Both used the cheapest model available. For agy, `gemini-4-hydrogen` is a guess: the current list has no "flash" model.

## 4. Evidence

Versions: `claude` 2.1.329, `agy` 1.5.23 (ACP `protocolVersion: 1`), rustc via mbx, `agent-client-protocol-schema` 1.22.0.

### 4a. Claude: what the TS code uses (step 1 inventory)

**Launch** (`ClaudeIntegratedHost.ts:startClaude`):
```
claude -p --verbose --input-format stream-json --output-format stream-json --include-partial-messages
  --replay-user-messages --permission-prompts host --mcp-config <key>-mcp.json
  --permission-prompt-tool stdio
  --append-system-prompt <ctx> | --append-system-prompt-file <key>-context.md   (file when ctx has a handoff, or on Windows)
  [--settings <key>-settings.json]   (memory UserPromptSubmit hook for the assistant and bots)
  --permission-mode <mode, default auto>  [--model m]  [--effort e]
  --session-id <uuid>  |  --resume <uuid>
env: CLAUDE_CODE_ARTIFACT=1, CLAUDE_CODE_ARTIFACT_AUTO_OPEN=0, CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS=1
```
`--permission-prompts host` is a real, documented flag in 2.1.329 (values `host` or `none`). `--permission-prompt-tool stdio` is needed to get AskUserQuestion, EnterPlanMode and ExitPlanMode in headless mode.

**Outbound (host → claude):**
- `user`, with a `uuid` that makes retries idempotent. Content can be text, `image` (base64) or `document` (base64 PDF or text).
- `control_request` subtypes:
  - `initialize` (id `patterm_initialize`)
  - `get_settings` (id `patterm_settings`)
  - `set_model`
  - `apply_flag_settings {effortLevel}`
  - `set_permission_mode`
  - `interrupt`
  - `stop_task {task_id}`
  - `generate_session_title {description, persist}`
- `control_response` (`success` or `error`), answering Claude's requests.

**Inbound subtypes handled:**
- `assistant` (with `user_message_uuid`, `parent_tool_use_id`, `local_command_run`)
- `user` (replay echo `isReplay`, tool results with structured `tool_use_result`)
- `stream_event`: `message_start`, `content_block_start`, `content_block_delta` (`text_delta`, `thinking_delta`, `input_json_delta`), `content_block_stop`, `message_stop`
- `control_response`: initialize (models, commands, current_permission_mode), get_settings (`applied.effort`), title
- `control_request`: see below
- `control_cancel_request`
- `rate_limit_event`
- `command_lifecycle`: queued, started, completed, cancelled (also discarded and refused per the comments)
- `result` (`success`, `error_during_execution`; `is_error` decides)
- `system`:
  - `init`
  - `task_started`, `task_progress`, `task_updated`, `task_notification`
  - `session_state_changed`
  - `background_tasks_changed`
  - `api_retry`
  - `status`: compacting, compact_result
  - `compact_boundary`
  - `local_command_output`
  - `notification`
  - `permissionMode` on any system frame
- Anything else is counted into `diagnostics.unhandled`.

**Inbound `control_request` subtypes, and what Patterm does with each:**

| Subtype | TS handling | Spike |
|---|---|---|
| `can_use_tool` (generic) | Permission card; reply allow with `updatedInput` (plus `updatedPermissions: permission_suggestions` for "always"), or deny with `message, interrupt:false` | **Live:** Bash allowed once, then denied once (3 suggestions offered) |
| `can_use_tool` AskUserQuestion | Question card; allow with `updatedInput.answers{questionText: "a, b"}` | **Live:** answered "Blue"; the model echoed Blue |
| `can_use_tool` ExitPlanMode | Plan card; allow with `updatedPermissions:[{type:setMode,...}]` or deny "Keep planning" | **Live:** denied with "Keep planning" in plan mode |
| `elicitation` | Form; reply `{action, content}` | **Live:** through `elicit_mcp.py`; accept `{colour: blue}` reached the MCP server |
| `request_user_dialog` | Reply `success {behavior: cancelled}` | Fixture (shape from bundle: `dialog_kind, payload, tool_use_id`) |
| `hook_callback`, `mcp_message`, anything else | Reply `error "Patterm does not handle X"` | Fixtures |

Turn-end clean-up (`closeMainPrompts`) denies or cancels prompts the main turn left unanswered. In the spike the same reply shapes were exercised live.

**Resume:** a new process with `--resume <session uuid>` (the id Patterm minted with `--session-id`). Goals and task output come from files: `~/.claude/projects/<cwd-slug>/<session>.jsonl`, `…/<session>/subagents/agent-<task>.jsonl`, `…/workflows/<runId>.json`, and `<tmp>/claude-<uid>/…/tasks/<task>.output`. These are plain file tails with no protocol involved, and the transcript files were present after the run.

### 4b. Claude: live results (measured)

All 33 checks passed. In order:

1. `initialize` returned 14 models, 95 commands and `current_permission_mode` default.
2. `get_settings.applied.effort` was medium, then low after `apply_flag_settings`.
3. Replay ack came back with `isReplay:true` and the same uuid.
4. `generate_session_title` returned "Codeword memory".
5. `set_model` and `set_permission_mode` (plan, then default) both succeeded.
6. Interrupting with a permission pending gave `control_cancel_request` for that id, then `result/error_during_execution`.
7. Interrupting mid-stream gave `error_during_execution` with `is_error:true`.
8. A background Bash run gave `system/task_started` (`local_bash`); `stop_task` then gave `task_notification status=stopped`.
9. Closing stdin gave exit 0.
10. The resumed process recalled the codeword "PAPAYA".

Frame types seen in one full run, first process:

| Count | Frame type |
|---:|---|
| 102 | `stream_event/content_block_delta` |
| 33 | `system/session_state_changed` |
| 19 | `assistant` |
| 19 | `system/status` |
| 19 each | `stream_event/content_block_start`, `stream_event/content_block_stop` |
| 18 | `control_response/success` |
| 17 each | `stream_event/message_start`, `stream_event/message_delta`, `stream_event/message_stop` |
| 12 | `user` |
| 8 | `user(replay)` |
| 8 | `system/init` (one per turn) |
| 8 each | `command_lifecycle/queued`, `command_lifecycle/started` |
| 7 | `control_request/can_use_tool` |
| 6 | `command_lifecycle/completed` |
| 6 | `result/success` |
| 2 | `command_lifecycle/cancelled` |
| 2 | `result/error_during_execution` |
| 2 | `rate_limit_event` |
| 2 | `system/background_tasks_changed` |
| 2 | `system/thinking_tokens` |
| 1 | `control_request/elicitation` |
| 1 | `control_cancel_request` |
| 1 each | `system/task_started`, `system/task_updated`, `system/task_notification` |

Not in Patterm's handled list: `system/init`, `system/thinking_tokens` and `stream_event/message_delta`. TS counts these as unhandled; they are harmless.

### 4c. Antigravity: what the TS code uses (step 3 inventory)

**Launch:** `agy acp`, with cwd set to the project and no flags. The env is inherited.

**Client → agent requests:**
- `initialize` `{protocolVersion:1, clientCapabilities:{elicitation:{form:{},url:{}}}, clientInfo}`. Patterm advertises no fs or terminal capability.
- `session/new` or `session/load` `{cwd, mcpServers:[{name,command,args,env:[{name,value}]}], sessionId?, _meta:{antigravity:{systemPrompt:{append: ctx}}}}`.
- `session/set_config_option {configId: model|thought_level|mode, value}`; `session/set_model` is the fallback.
- `session/prompt`. Prompt parts can be `text`, `image`, `resource_link` (references) and `resource` (text attachments).
- `session/close`, sent when the agent advertises `sessionCapabilities.close`.

**Client → agent notification:** `session/cancel`. This is also the only way to stop a background task: it stops them all.

**Agent → client:**
- `session/update`, with these update kinds: `agent_message_chunk`, `agent_thought_chunk`, `user_message_chunk`, `tool_call`, `tool_call_update`, `available_commands_update`, `config_option_update`, `current_mode_update`, `session_info_update`, `usage_update`.
- `session/request_permission`: the reply is `{outcome:{outcome:selected, optionId}}` or `cancelled`. MCP tools are auto-approved when the policy is `allow`.
- `elicitation/create`: the reply is `{action, content}`. agy's `ask_question` uses this.
- Any other method with an id gets JSON-RPC error -32601.

**Antigravity extensions Patterm relies on, none of them in the ACP spec:**
1. `initialize.agentCapabilities._meta.antigravity.systemPrompt.append`, and the matching `_meta` on new and load. Patterm refuses to start without it.
2. Tool `rawInput` field names, which Patterm uses for previews: `CommandLine`, `Path`, `Reason`, `ServerName`, `ToolName`, `WaitMsBeforeAsync`, `toolSummary`. Tool names: `invoke_subagent`, `run_workflow`, `swarm`, `manage_subagents`, `send_message`.
3. **Prompt receipt (undocumented on-disk state).** agy sends no `user_message_chunk` for a live prompt. Patterm confirms delivery by tailing `~/.gemini/antigravity-cli/brain/<session>/.system_generated/logs/transcript.jsonl` for a `USER_EXPLICIT/USER_INPUT` row that wraps the text in `<USER_REQUEST>`, with `media` MIME types matched. Commit 325b1258 accepts PNG recorded as JPEG.
4. **Steer receipt (6abe7b8f).** A prompt sent mid-turn lands within milliseconds in `.system_generated/messages/<uuid>.json` as `{sender:user, recipient:<session>, timestamp, stepPayload: base64 protobuf}`. In the protobuf, field 1=14 (user input), field 4=3 (explicit), and field 19 holds a message whose field 2 is the text. The transcript row can lag by minutes.
5. **Steer semantics.** A `session/prompt` sent while a turn is open makes the earlier prompt's RPC resolve `end_turn` while work carries on. agy refuses a steer that races a pending approval.
6. **Subagents and workflows (undocumented on-disk state):**
   - `brain/<session>/.system_generated/subagents/<childId>.json` holds `{conversationId, subagentDescriptor{typeName, role}, state, spawnStepIndex, …}`.
   - The child has its own `brain/<childId>/…/logs/transcript.jsonl`.
   - Parent transcript `GENERIC/MODEL` rows after `invoke_subagent` carry the child id.
   - `SYSTEM_MESSAGE` rows carry `[Message] sender=<id> content=…` and `task-<step>` workflow results.
   - `tasks/task-<step>.log`, `steps/<step>/output.txt` and `swarm/{swarm.json,members.json,board.jsonl}` are also used.
7. **`session/load` restores the transcript but not the controls.** Measured: after loading, the model was back to `gemini-4-neon/high`. That is why `AcpSessionSettings` keeps model, reasoning, mode and MCP policy per session (sha256 of the id) and re-applies them.

### 4d. Antigravity: live results (measured)

All 18 checks passed.

1. **initialize:** `loadSession`, `sessionCapabilities{resume, close, load, list, additionalDirectories, fork}` and `_meta.antigravity.{tier, systemPrompt.append}`. Note that agy sends both camelCase and snake_case capability keys, and the TS checks both.
2. **Config:** `set_config_option` set model, thought_level and mode, each confirmed by `currentValue`.
3. **Permissions:** two `request_permission` requests, both with kind `execute` and options `[allow_once, reject_once]`. There is no `allow_always` for commands in default mode. Allowing once created `alpha.txt`; rejecting left `beta.txt` uncreated.
4. **Elicitation:** `elicitation/create` came from `ask_question`, with `mode: form` and a `oneOf` schema plus a `q1_other` free-text field (the TS `pairOtherFields`). Accepting `{q1: "2"}` made the model answer "blue".
5. **Steer:** a prompt sent while `sleep 20` ran had its inbox file decoded by the Rust protobuf port to the exact text **3 ms after dispatch**. The first prompt resolved `end_turn` before the steered one. The final reply included BANANA.
6. **Cancel:** `session/cancel` produced `stopReason: cancelled` 32 ms later.
7. **Subagent:** a `tool_call` for `invoke_subagent` was observed. The parent transcript had 2 `invoke_subagent` rows, `subagents/<child>.json` existed (`SUBAGENT_STATE_ALIVE`, role "KIWI Responder"), and the child brain directory had `logs`, `messages` and `steps`. The reply relayed KIWI.
8. **Close and load:** `session/close` returned `{}` and the process exited 0. A new process ran `session/load` and replayed 19 updates, including 7 `user_message_chunk`. The loaded session then answered "MANGO".
9. **Typed parsing:** every `session/update`, `request_permission`, `initialize` result and `session/new` result deserialised into `agent_client_protocol_schema::v1` types with **0 failures**. Unknown `_meta` and extra fields are tolerated.

## 5. Surprises and gaps

- **Claude emits stray results on resume (measured).** A resumed session whose last process left a background task running first emits `system/task_notification status=stopped`. It then emits a zero-turn `result/success` (`num_turns: 0`, no `user_message_uuid`) before the new prompt's result. A host that settles "the next result" breaks. The TS host already copes: it settles by `user_message_uuid`, and `command_lifecycle` drives prompt state. The Rust port must keep that rule.
- **`can_use_tool` only fires for commands that aren't read-only.** `echo` ran without a prompt in default mode, and so would anything allowed by the user's settings. Test prompts must use writes.
- **The Claude bundle knows ~100 control and system subtypes**, among them `ui_*`, `side_question`, `end_session`, `get_context_usage`, `reload_plugins`, `rename_session` and `remote_tool_call`. Patterm uses eight outbound subtypes and four inbound ones. The catch-all error reply is what keeps new inbound ones safe. Keep it, and keep counting unhandled types.
- **Claude's `initialize` reply is large** (95 commands, skills included) and contains the user's environment (skills, plugins). Treat it as private, as TS does by keeping it out of snapshots.
- **None of agy's receipt, steer and subagent machinery is protocol.** It reads agy's private files: protobuf payloads, transcript row shapes, and free-text `SYSTEM_MESSAGE` regexes. It works and ports cleanly, but it is the most brittle part of either adapter. An agy upgrade can break it silently, which is the 8-second "delivery uncertain" warning path.
- **`agent-client-protocol` crate (5.6.1, Apache-2.0):** not a good fit for the transport. Its `Client` trait owns the connection loop and request ids, and it uses `async-io`/`blocking` rather than tokio. Patterm needs steers (two in-flight `session/prompt`s, one resolving early), refusals of methods that aren't offered, and raw `_meta` access. The schema crate `agent-client-protocol-schema` (1.22.0, Apache-2.0) is the useful part: typed frames over our own 100-line JSON-RPC loop, with `serde_json::Value` for `_meta` and `rawInput`.
- **Model choice:** agy no longer lists the "Flash" model that shared memory names. `gemini-4-hydrogen` with thought level low was used as the presumed cheap option; this is inferred, and its price was not checked.

**1:1 mapping.** Everything is a direct port. No behaviour needs a Node runtime:
- Both protocols are NDJSON over stdio.
- The state machines (turn, prompts map, pending prompts, quiet turns, the `busy()`/`updateStatus` derivation) are plain data.
- The file tails (goals, task output, agy transcripts and inbox) are `std::fs` plus offsets.
- The Claude host's per-agent Unix socket API (`conversation`, `controls`, `subscribe`, `configure`, `title`, `delivery`, `prompt`, `memory`, `interrupt`, `permission`, `question`, `stopTask`, `taskState`, `form`, `stop`) and the ACP host's (`conversation`, `older`, `controls`, `hasTask`, `taskMeta`, `toolOutput`, `delivery`, `prompt`, `interrupt`, `stopTask`, `permission`, `form`, `configure`, `stop`) are local JSON-RPC and port 1:1.

## 6. Recommended plan changes (PLAN.md)

- **M4, `patterm-host` harness role:** one shared `ndjson_child` module (spawn, line reader, bounded writer, capture-on-debug) under both adapters. For ACP, use `agent-client-protocol-schema` types over a custom JSON-RPC loop, not the `agent-client-protocol` SDK.
- **M4, Claude adapter:** add explicit rules:
  - A result settles only the prompt its `user_message_uuid` names.
  - A uuid-less result (resume or background wake) never ends a user's prompt.
  - Unknown control requests get an error reply.
  - `request_user_dialog` gets `cancelled`.
- **M4, Antigravity adapter:** list the private agy files it depends on (`brain/<id>/.system_generated/{logs/transcript.jsonl, messages/*.json, subagents/*.json, tasks/, steps/, swarm/}`). Add a startup self-check that logs when the layout is missing, so an agy upgrade fails loudly rather than reaching the 8-second warning.
- **M4 contract fixtures:** commit trimmed captures from this spike (redacted) as replay fixtures for both adapters. Then the state machines can be checked without live harnesses, which matters given ~100 Claude subtypes.
- **Size estimates for M4 scheduling** (inferred from TS line counts and the drivers' density):

| Adapter | TS today | Estimated Rust |
|---|---|---|
| Claude: host, stream service, goal reader, task output, quiet replies | ~3,000 lines | **~3,500–4,000 lines** |
| Antigravity: host, receipt, subagent tracker, provider service, settings, task output | ~3,370 lines | **~3,800–4,300 lines** |

Shared pieces such as elicitation forms (218 TS lines) and transcript images are counted once, elsewhere.

## 7. Licences

| Crate | Licence |
|---|---|
| tokio, serde, serde_json, uuid, anyhow, base64 | MIT or Apache-2.0 |
| agent-client-protocol-schema 1.22.0 | Apache-2.0 |
| agent-client-protocol 5.6.1 (evaluated, not used) | Apache-2.0 |

110 packages in total: all MIT, Apache, Unlicense, Zlib or Unicode-3.0. `r-efi` is `MIT OR Apache-2.0 OR LGPL-2.1-or-later`; take MIT. No GPL or AGPL.

## 8. Unknowns left

1. **Live triggering of four inbound subtypes:**
   - `request_user_dialog`, `hook_callback` and `mcp_message` need SDK hooks or SDK MCP servers registered in `initialize`, which Patterm never does. They were checked against bundle-derived fixtures only.
   - `system/api_retry`, `compact_boundary` and `local_command_output` were not triggered.
   - To close: run `/compact` and `/cost` prompts in M4 contract captures.
2. **Claude `auto` mode,** Patterm's default, was not exercised. Run once with `--permission-mode auto` and confirm what still prompts.
3. **agy:**
   - Not exercised: `run_workflow`, `swarm`, image prompts (transcript receipt with media), MCP servers passed in `session/new` with the MCP auto-approve path, and `current_mode_update`.
   - Each of these is file or JSON handling already understood from the TS. Capture them in M4 fixtures.
4. **The agy model price** for `gemini-4-hydrogen` is unverified.
