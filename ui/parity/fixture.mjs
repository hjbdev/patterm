const NOW = "2026-12-10T12:00:00.000Z";
const EARLIER = "2026-12-10T11:42:00.000Z";
const YESTERDAY = "2026-12-09T16:15:00.000Z";
const EPOCH = "parity-epoch-001";

const defaultCapabilities = {
  hostKind: "supervised-socket",
  input: { images: true, files: true, mentions: true, steering: true, queue: true },
  interactions: { permissions: true, questions: true, forms: true },
  features: {
    goals: true,
    compact: true,
    slashCommands: true,
    voice: false,
    statelessGenerate: true,
    serviceTier: false,
    olderMessages: false,
    taskOutput: false,
  },
  selectors: { model: true, reasoning: true, mode: true },
};

const harnesses = [
  {
    id: "harness_claude",
    harness: "claude",
    executablePath: "/usr/bin/claude",
    version: "2.4.1",
    status: "available",
    discoveredAt: YESTERDAY,
    lastCheckedAt: NOW,
  },
  {
    id: "harness_codex",
    harness: "codex",
    executablePath: "/usr/bin/codex",
    version: "0.41.0",
    status: "available",
    discoveredAt: YESTERDAY,
    lastCheckedAt: NOW,
  },
  {
    id: "harness_opencode",
    harness: "opencode",
    executablePath: "/usr/bin/opencode",
    version: "1.2.0",
    status: "available",
    discoveredAt: YESTERDAY,
    lastCheckedAt: NOW,
  },
];

const worktrees = [
  {
    id: "wt_rune",
    repoPath: "/srv/repos/patterm-desktop",
    worktreePath: "/srv/repos/patterm-desktop/.worktrees/rune-ui-spike",
    branch: "patterm/rune-ui-spike",
  },
  {
    id: "wt_auth",
    repoPath: "/srv/repos/patterm-desktop",
    worktreePath: "/srv/repos/patterm-desktop/.worktrees/auth-fix",
    branch: "patterm/auth-fix",
  },
];

const sessionsP1 = [
  {
    id: "sess_main",
    parentId: null,
    parentProcessId: null,
    processId: "proc_main",
    processStatus: "running",
    worktreeId: "wt_rune",
    harness: "claude",
    sessionRole: "agent",
    botId: null,
    ownerBotId: null,
    resumeStatus: "active",
    activity: "working",
    backgroundTasks: 1,
    goalStatus: "active",
    activityAt: NOW,
    asking: null,
    statusLabel: {
      id: "label_review",
      name: "Waiting for review",
      color: "amber",
      setBy: "user",
      setAt: EARLIER,
    },
    lastTitle: "Rune Frontend Rewrite",
    displayName: "Rune Frontend Rewrite",
    title: "Rune Frontend Rewrite",
    model: "claude-opus-5-5",
    reasoning: "high",
    startedAt: EARLIER,
    exitedAt: null,
    summary: null,
    closeRequest: null,
    snooze: null,
  },
  {
    id: "sess_sub1",
    parentId: "sess_main",
    parentProcessId: "proc_main",
    processId: "proc_sub1",
    processStatus: "running",
    worktreeId: "wt_rune",
    harness: "claude",
    sessionRole: "agent",
    botId: null,
    ownerBotId: null,
    resumeStatus: "active",
    activity: "idle",
    backgroundTasks: 0,
    goalStatus: null,
    activityAt: EARLIER,
    asking: null,
    statusLabel: null,
    lastTitle: "Penpot Design System Audit",
    displayName: "Penpot Design System Audit",
    title: "Penpot Design System Audit",
    model: "claude-opus-5-5",
    reasoning: "high",
    startedAt: EARLIER,
    exitedAt: null,
    summary: null,
    closeRequest: null,
    snooze: null,
  },
  {
    id: "sess_sub2",
    parentId: "sess_main",
    parentProcessId: "proc_main",
    processId: "proc_sub2",
    processStatus: "running",
    worktreeId: "wt_rune",
    harness: "claude",
    sessionRole: "agent",
    botId: null,
    ownerBotId: null,
    resumeStatus: "active",
    activity: "working",
    backgroundTasks: 0,
    goalStatus: null,
    activityAt: NOW,
    asking: null,
    statusLabel: null,
    lastTitle: "Settings & Routines Review",
    displayName: "Settings & Routines Review",
    title: "Settings & Routines Review",
    model: "claude-opus-5-5",
    reasoning: "medium",
    startedAt: EARLIER,
    exitedAt: null,
    summary: null,
    closeRequest: null,
    snooze: null,
  },
  {
    id: "sess_waiting",
    parentId: null,
    parentProcessId: null,
    processId: "proc_waiting",
    processStatus: "running",
    worktreeId: "wt_auth",
    harness: "codex",
    sessionRole: "agent",
    botId: null,
    ownerBotId: null,
    resumeStatus: "active",
    activity: "question",
    backgroundTasks: 0,
    goalStatus: null,
    activityAt: NOW,
    asking: "Choose token rotation window?",
    statusLabel: {
      id: "label_input",
      name: "Needs your input",
      color: "red",
      setBy: "agent",
      setAt: NOW,
    },
    lastTitle: "Auth Token Migration",
    displayName: "Auth Token Migration",
    title: "Auth Token Migration",
    model: "gpt-6.2-sol",
    reasoning: "high",
    startedAt: EARLIER,
    exitedAt: null,
    summary: null,
    closeRequest: null,
    snooze: null,
  },
  {
    id: "sess_idle",
    parentId: null,
    parentProcessId: null,
    processId: "proc_idle",
    processStatus: "running",
    worktreeId: null,
    harness: "opencode",
    sessionRole: "agent",
    botId: null,
    ownerBotId: null,
    resumeStatus: "active",
    activity: "idle",
    backgroundTasks: 0,
    goalStatus: null,
    activityAt: YESTERDAY,
    asking: null,
    statusLabel: null,
    lastTitle: "Terminal WebGL Fallback",
    displayName: "Terminal WebGL Fallback",
    title: "Terminal WebGL Fallback",
    model: "claude-sonnet-4-5",
    reasoning: "default",
    startedAt: YESTERDAY,
    exitedAt: null,
    summary: null,
    closeRequest: null,
    snooze: null,
  },
];

const processesP1 = [
  {
    id: "cmd_vite",
    parentProcessId: "proc_main",
    kind: "command",
    name: "vite-dev",
    command: "pnpm dev --port 5173",
    cwd: "/srv/repos/patterm-desktop",
    argv: ["pnpm", "dev", "--port", "5173"],
    status: "running",
    activity: "idle",
    ptyProcessId: "pty_vite",
    worktreeId: "wt_rune",
    autoRestart: false,
    exitedAt: null,
    exitCode: null,
  },
  {
    id: "cmd_shell",
    parentProcessId: null,
    kind: "command",
    name: "terminal",
    command: "",
    cwd: "/srv/repos/patterm-desktop",
    argv: [],
    status: "running",
    activity: "idle",
    ptyProcessId: "pty_shell",
    worktreeId: null,
    autoRestart: false,
    exitedAt: null,
    exitCode: null,
  },
];

const workbenchSnapshot = {
  epoch: EPOCH,
  version: 1,
  projects: [
    {
      project: {
        id: "proj_patterm",
        name: "patterm-desktop",
        path: "/srv/repos/patterm-desktop",
        logo:
          "data:image/svg+xml;base64," +
          Buffer.from(
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="7" fill="#18181b"/><path d="M9 23V9h8.5a5.5 5.5 0 0 1 0 11H13v3H9zm4-6.5h4.2a2 2 0 1 0 0-4H13v4z" fill="#fafafa"/><circle cx="23" cy="22" r="2.5" fill="#fbbf24"/></svg>',
          ).toString("base64"),
        kind: "workspace",
        snoozedUntil: null,
        contextRevision: 3,
      },
      projectSessions: sessionsP1,
      processes: processesP1,
      worktrees,
      timers: [],
    },
    {
      project: {
        id: "proj_popdog",
        name: "popdog-web",
        path: "/srv/repos/popdog-web",
        logo:
          "data:image/svg+xml;base64," +
          Buffer.from(
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="7" fill="#1e1b4b"/><circle cx="16" cy="16" r="8" fill="#38bdf8"/><circle cx="16" cy="16" r="3.5" fill="#0f172a"/></svg>',
          ).toString("base64"),
        kind: "workspace",
        snoozedUntil: null,
        contextRevision: 1,
      },
      projectSessions: [
        {
          id: "sess_popdog",
          parentId: null,
          parentProcessId: null,
          processId: "proc_popdog",
          processStatus: "running",
          worktreeId: null,
          harness: "claude",
          sessionRole: "agent",
          botId: null,
          ownerBotId: null,
          resumeStatus: "active",
          activity: "idle",
          backgroundTasks: 0,
          goalStatus: null,
          activityAt: YESTERDAY,
          asking: null,
          statusLabel: null,
          lastTitle: "Creator Summary Pipeline",
          displayName: "Creator Summary Pipeline",
          title: "Creator Summary Pipeline",
          model: "claude-opus-5-5",
          reasoning: "high",
          startedAt: YESTERDAY,
          exitedAt: null,
          summary: null,
          closeRequest: null,
          snooze: null,
        },
      ],
      processes: [],
      worktrees: [],
      timers: [],
    },
    {
      project: {
        id: "proj_assistant",
        name: "Assistant",
        path: "/srv/repos/patterm-desktop",
        logo: null,
        kind: "assistant",
        snoozedUntil: null,
        contextRevision: 1,
      },
      projectSessions: [
        {
          id: "sess_assistant",
          parentId: null,
          parentProcessId: null,
          processId: "proc_assistant",
          processStatus: "running",
          worktreeId: null,
          harness: "claude",
          sessionRole: "assistant",
          botId: "assistant",
          ownerBotId: null,
          resumeStatus: "active",
          activity: "idle",
          backgroundTasks: 0,
          goalStatus: null,
          activityAt: NOW,
          asking: null,
          statusLabel: null,
          lastTitle: "Assistant",
          displayName: "Assistant",
          title: "Assistant",
          model: "claude-opus-5-5",
          reasoning: "high",
          startedAt: EARLIER,
          exitedAt: null,
          summary: null,
          closeRequest: null,
          snooze: null,
        },
      ],
      processes: [],
      worktrees: [],
      timers: [],
    },
  ],
  harnesses,
  sidebarState: {
    projects: ["proj_patterm"],
    sections: ["open"],
    knownProjects: ["proj_patterm", "proj_popdog"],
    knownSections: ["open"],
  },
  terminalAvailable: true,
};

const conversationByProcess = {
  proc_assistant: {
    processId: "proc_assistant",
    epoch: EPOCH,
    harness: "claude",
    snapshot: {
      revision: 4,
      status: "idle",
      messages: [
        {
          id: "bm_u1",
          role: "user",
          kind: "text",
          text: "Summarize what changed in Wave 2.",
          createdAt: EARLIER,
        },
        {
          id: "bm_b1",
          role: "assistant",
          kind: "text",
          text: "Wave 2 aligned Diff Review, Project Pages, Bots, Hero Launcher, and 390×844 mobile parity with Vue.",
          createdAt: "2026-12-10T11:42:30.000Z",
        },
        {
          id: "bm_b2",
          role: "assistant",
          kind: "text",
          text: "All 166 unit and headless layout tests are passing with zero warnings.",
          createdAt: "2026-12-10T11:43:00.000Z",
        },
        {
          id: "bm_u2",
          role: "user",
          kind: "text",
          text: "Nice — check the visual pairs next.",
          createdAt: NOW,
        },
      ],
      permissions: [],
      questions: [],
      forms: [],
      queue: [],
      tasks: [],
      goal: null,
      closeRequest: null,
      controls: { selectors: [], commands: [] },
    },
  },
  proc_main: {
    processId: "proc_main",
    epoch: EPOCH,
    harness: "claude",
    snapshot: {
      revision: 12,
      status: "idle",
      messages: [
        {
          id: "m1",
          role: "user",
          kind: "text",
          text: "Align the Rune sidebar hover and main workspace card radius with Vue.",
          createdAt: EARLIER,
          completedAt: EARLIER,
        },
        {
          id: "m2",
          role: "assistant",
          kind: "tool",
          text: "",
          title: "Read",
          tool: {
            name: "Read",
            input: { file_path: "ui/crates/patterm-ui/src/views/mod.rs" },
            state: "completed",
            result:
              "1: pub fn workspace_card(mobile: bool) -> El {\n2:     col()\n3:         .radius(r::XL)\n4:         .fill(c.surface)\n5: }",
          },
          createdAt: EARLIER,
          completedAt: EARLIER,
        },
        {
          id: "m2b",
          role: "assistant",
          kind: "tool",
          text: "",
          title: "Edit",
          tool: {
            name: "Edit",
            input: {
              file_path: "ui/crates/patterm-ui/src/views/mod.rs",
              old_string:
                "    col()\n        .radius(r::XL)\n        .continuous_corners()\n        .fill(c.surface)",
              new_string:
                "    col()\n        .radius(r::XL)\n        .clip_corners([r::XL; 4])\n        .fill(c.surface)",
            },
            state: "completed",
            result:
              "@@ -1,4 +1,4 @@\n     col()\n         .radius(r::XL)\n-        .continuous_corners()\n+        .clip_corners([r::XL; 4])\n         .fill(c.surface)",
          },
          createdAt: EARLIER,
          completedAt: EARLIER,
        },
        {
          id: "m3",
          role: "assistant",
          kind: "tool",
          text: "test result: ok. 62 passed; 0 failed",
          title: "Bash",
          tool: {
            name: "Bash",
            input: { command: "mbx test --manifest-path ui/Cargo.toml" },
            state: "completed",
          },
          createdAt: EARLIER,
          completedAt: EARLIER,
        },
        {
          id: "m4",
          role: "assistant",
          kind: "text",
          text: "Found the mismatch: `WorkbenchLayout.vue` uses a 3-mode rail (`Threads`, `Bots`, `Projects`) and circular `rounded-xl` on `#workbench-main`, whereas Rune still uses 6 rail tabs and `.continuous_corners()`. Ready to update `views/mod.rs` and `views/sidebar.rs`.",
          createdAt: NOW,
          completedAt: NOW,
        },
      ],
      permissions: [],
      questions: [],
      forms: [],
      usage: {
        contextTokens: 84200,
        contextWindow: 200000,
        inputTokens: 64200,
        outputTokens: 20000,
        costUsd: 0.42,
      },
      tasks: Array.from({ length: 5 }, (_, i) => ({
        id: "task_" + i,
        kind: "local_bash",
        label: "Command " + i + " start" + ("\necho long multiline command " + i).repeat(44),
        status: i === 4 ? "running" : "completed",
        stoppable: i === 4,
      })),
      queue: [],
      goal: {
        objective: "Match Vue workbench shell, radii, and interaction polish in Rune",
        status: "active",
        rounds: 3,
        maxRounds: 10,
      },
      controls: {
        selectors: [
          {
            id: "model",
            label: "Model",
            value: "claude-opus-5-5",
            options: [
              { value: "claude-opus-5-5", label: "Claude Opus 5.5", description: "Most capable" },
              {
                value: "claude-sonnet-4-5",
                label: "Claude Sonnet 4.5",
                description: "Fast & balanced",
              },
            ],
          },
          {
            id: "reasoning",
            label: "Reasoning",
            value: "high",
            options: [
              { value: "low", label: "Low" },
              { value: "medium", label: "Medium" },
              { value: "high", label: "High" },
              { value: "max", label: "Max" },
            ],
          },
          {
            id: "mode",
            label: "Mode",
            value: "default",
            options: [
              { value: "default", label: "Default" },
              { value: "plan", label: "Plan" },
            ],
          },
        ],
        commands: [
          { name: "compact", description: "Compact conversation context" },
          { name: "clear", description: "Start a fresh turn" },
        ],
      },
    },
  },
};

const botsList = [
  {
    id: "assistant",
    name: "Assistant",
    harness: "claude",
    model: "claude-opus-5-5",
    reasoning: "high",
    serviceTier: null,
    avatar: {
      kind: "face",
      look: {
        color: "violet",
        accent: "violet",
        shape: "squircle",
        eyes: "sparkle",
        mouth: "smile",
        hat: "none",
        marking: "none",
        finish: "soft",
        idle: "blink",
      },
      emoji: null,
      picture: null,
    },
    purview: { kind: "all" },
    instructions: "Workspace assistant",
    enabled: true,
    memory: true,
    memoryBudgetTokens: 4000,
    voice: { enabled: false, voice: null, profile: "balanced", acknowledgements: "default" },
    digests: true,
    focus: true,
    requests: true,
    discord: { enabled: false, allowedUserIds: [] },
    pinned: true,
  },
  {
    id: "bot_scout",
    name: "Scout",
    harness: "claude",
    model: "claude-sonnet-4-5",
    reasoning: "medium",
    serviceTier: null,
    avatar: {
      kind: "face",
      look: {
        color: "teal",
        accent: "teal",
        shape: "circle",
        eyes: "dots",
        mouth: "grin",
        hat: "none",
        marking: "none",
        finish: "soft",
        idle: "still",
      },
      emoji: null,
      picture: null,
    },
    purview: { kind: "projects", projectIds: ["proj_patterm"] },
    instructions: "Repo watcher",
    enabled: true,
    memory: true,
    memoryBudgetTokens: 2000,
    voice: { enabled: false, voice: null, profile: "balanced", acknowledgements: "default" },
    digests: false,
    focus: false,
    requests: false,
    discord: { enabled: false, allowedUserIds: [] },
    pinned: false,
  },
];

const appearanceSettings = {
  uiFont: { preset: "inter", customFamily: "" },
  terminalFont: { preset: "jetbrains-nerd", customFamily: "" },
  terminalFontSizePx: 13,
  mobileTerminalFontSizePx: 12,
  terminalContainer: true,
  conversationFontSizePx: 14,
  mobileConversationFontSizePx: 14,
  conversationWidth: "default",
  conversationBreakout: "wider",
  conversationToolNames: true,
  historyImportToasts: true,
  diffViewer: "drawer",
  personalProject: true,
};

const statusLabels = [
  {
    id: "label_review",
    name: "Waiting for review",
    color: "amber",
    description: "Review is running",
    createdBy: "user",
  },
  {
    id: "label_ci",
    name: "Waiting for CI",
    color: "green",
    description: "Checks in flight",
    createdBy: "user",
  },
  {
    id: "label_input",
    name: "Needs your input",
    color: "red",
    description: "Blocked on decision",
    createdBy: "agent",
  },
];

const notificationSettings = {
  sources: {
    agent_requests: "all",
    process_terminal: "in_app",
    integrated_permission: "all",
    integrated_turn_finished: "in_app",
    agent_failures: "all",
    process_failures: "all",
    process_bells: "in_app",
  },
  minimumUrgency: "normal",
  toasts: true,
  subagentNotifications: false,
  quietRoutineTurns: true,
  workdayStart: "09:00",
};

const notifications = [
  {
    id: "notif_1",
    project_id: "proj_patterm",
    process_id: "proc_waiting",
    session_id: "sess_waiting",
    source: "integrated",
    kind: "attention",
    urgency: "high",
    delivery: "all",
    held: false,
    audience: "user",
    routed_to_process_id: null,
    title: "Auth Token Migration asked a question",
    body: "Choose token rotation window?",
    occurrences: 1,
    created_at: NOW,
    updated_at: NOW,
    read_at: null,
    resolved_at: null,
    url: "/projects/proj_patterm/agents/sess_waiting",
    project_name: "patterm-desktop",
    process_name: "Auth Token Migration",
  },
];

const todos = [
  {
    id: "todo_1",
    project_id: "proj_patterm",
    title: "Align 3-mode sidebar rail with Vue",
    notes: "",
    status: "in_progress",
    priority: "high",
    revision: 1,
    created_at: EARLIER,
    updated_at: NOW,
    completed_at: null,
    assignments: ["sess_main"],
    blockers: [],
    lease: null,
    blocked: false,
  },
  {
    id: "todo_2",
    project_id: "proj_patterm",
    title: "Remove continuous_corners from workspace card",
    notes: "",
    status: "open",
    priority: "medium",
    revision: 1,
    created_at: EARLIER,
    updated_at: NOW,
    completed_at: null,
    assignments: [],
    blockers: [],
    lease: null,
    blocked: false,
  },
  {
    id: "todo_3",
    project_id: "proj_patterm",
    title: "Add monotonic hover luminance probe",
    notes: "",
    status: "completed",
    priority: "low",
    revision: 1,
    created_at: YESTERDAY,
    updated_at: EARLIER,
    completed_at: EARLIER,
    assignments: [],
    blockers: [],
    lease: null,
    blocked: false,
  },
];

const scratchpads = [
  {
    id: "pad_1",
    project_id: "proj_patterm",
    title: "Parity Audit Notes",
    body: "# Vue vs Rune Parity\n\n- 3-mode rail\n- Circular 12px main card radius",
    status: "active",
    revision: 1,
    created_at: EARLIER,
    updated_at: NOW,
  },
];

const references = [
  {
    id: "ref_1",
    project_id: "proj_patterm",
    url: "https://example.test/fixture/pull/320",
    provider: "github",
    resource_type: "pull_request",
    external_id: "320",
    identifier: "#320",
    title: "Rune UI Wave 2",
    revision: 1,
    created_at: EARLIER,
    updated_at: NOW,
  },
];

const sessionWorktrees = worktrees.map((w, idx) => ({
  id: w.id,
  branch: w.branch,
  worktree_path: w.worktreePath,
  repo_path: w.repoPath,
  linked_at: idx === 0 ? null : EARLIER,
  own: idx === 0,
}));

const json = (data, status = 200) => ({ status, json: data });

let running;
function runningProcesses() {
  if (running) return running;
  running = new Set();
  const walk = (v) => {
    if (Array.isArray(v)) return v.forEach(walk);
    if (!v || typeof v !== "object") return;
    if (v.processStatus === "running" && typeof v.processId === "string") running.add(v.processId);
    Object.values(v).forEach(walk);
  };
  walk(workbenchSnapshot);
  return running;
}

export function api(req) {
  const u = new URL(req.url || "/", "http://127.0.0.1");
  const p = u.pathname;

  if (p === "/api/notifications/read") return json({ ok: true });
  if (p.endsWith("/media")) return json({ items: [], total: 0 });
  if (p.endsWith("/secrets")) return json({ secrets: [], keyring_protected: false });
  if (p.startsWith("/api/browser/") && p.endsWith("/state")) {
    // Like http/browser.rs session_for: an agent without a live session is refused.
    if (!runningProcesses().has(decodeURIComponent(p.split("/")[3])))
      return json({ message: "That agent is not running" }, 422);
    return json({
      running: false,
      headed: false,
      version: null,
      install: { status: "absent" },
      tabs: [],
      activeTargetId: null,
      help: null,
    });
  }
  if (p === "/health") return json({ ok: true });
  if (p === "/api/settings/figures") return json({ enabled: true });
  if (p === "/api/settings/native-figure-templates") return json({ versions: [] });
  if (p === "/api/settings/usage-plans")
    return json({
      currency: "USD", usd_rate: 1, plans: {}, runaway_alerts: false,
    });
  if (p === "/api/feed") return json({ posts: [], has_more: false, seen_at: null });
  if (p === "/api/session") return json({ password_set: false, signed_in: true, tailnet: false });
  if (p === "/api/workbench") {
    if (u.searchParams.get("epoch") === EPOCH && Number(u.searchParams.get("version")) === 1) {
      return json({ epoch: EPOCH, version: 1, current: true });
    }
    return json(workbenchSnapshot);
  }
  if (p === "/api/notifications")
    return json({ items: notifications, total: notifications.length, next_cursor: null });
  if (p === "/api/notifications/state") {
    return json({
      unread: [
        {
          process_id: "proc_waiting",
          project_id: "proj_patterm",
          count: 1,
          urgency: "high",
          snoozed: false,
          preview: "Choose token rotation window?",
        },
      ],
    });
  }
  if (p === "/api/notifications/counts")
    return json({
      total: 1,
      unread: 1,
      high: 1,
      byProcess: { proc_waiting: { unread: 1, high: 1 } },
    });
  if (p === "/api/settings/telemetry") return json({ enabled: false });
  if (p === "/api/settings/onboarding" || p === "/api/onboarding") {
    return json({
      show: false,
      dismissed: true,
      completed: true,
      steps: { install: true, signIn: true, project: true, start: true },
      harnesses: [],
    });
  }
  if (p === "/api/settings/updates" || p === "/api/updates")
    return json({ status: "idle", current: "0.1.0", latest: null });
  if (p === "/api/access/remote" || p === "/api/settings/remote")
    return json({ enabled: false, url: null, passwordSet: false });
  if (p === "/api/harnesses") return json({ harnesses });
  if (p === "/api/harnesses/models")
    return json({ providers: { claude: null, codex: null, opencode: null, agy: null } });
  if (p === "/api/settings/appearance") return json(appearanceSettings);
  if (p === "/api/settings/status-labels") return json({ labels: statusLabels });
  if (p === "/api/settings/bots") {
    const states = botsList.map((b) => ({
      bot_id: b.id,
      process_id: b.id === "assistant" ? "proc_assistant" : null,
      session_id: b.id === "assistant" ? "sess_assistant" : null,
    }));
    return json({
      bots: botsList,
      userName: "Test user",
      revision: "rev_1",
      states,
      voices: [],
      remote: [],
    });
  }
  if (p === "/api/settings/harness-presets")
    return json({
      presets: [],
      defaultPresetIdByHarness: { claude: null, codex: null, opencode: null, agy: null },
    });
  if (p === "/api/settings/notifications") return json(notificationSettings);
  if (p === "/api/settings/auto-summaries")
    return json({ enabled: true, harness: "claude", model: null });
  if (p === "/api/settings/idle-compaction")
    return json({
      settings: { claude: true, codex: true, opencode: true },
      afterMinutes: { claude: 4, codex: 4, opencode: 4 },
    });
  if (p === "/api/settings/sidebar") return json(workbenchSnapshot.sidebarState);
  if (p === "/api/mcp-servers") return json({ servers: [] });
  if (p === "/api/hosts")
    return json({
      self: { hostId: "local", name: "workstation", fingerprint: "sha256:parity" },
      peers: [],
      links: [],
    });
  if (p === "/api/commands") return json({ commands: [] });
  if (p === "/api/bots/state") {
    return json({
      bots: botsList.map((b) => ({
        bot_id: b.id,
        enabled: b.enabled,
        process_id: b.id === "assistant" ? "proc_assistant" : null,
        voice: { available: false, active: false },
        focus: { enabled: false, since: null, pending: 0, allowed: b.focus },
      })),
      presences: [],
    });
  }
  if (p.match(/^\/api\/bots\/[^/]+\/state$/)) {
    const botId = p.split("/")[3];
    return json({
      bot_id: botId,
      enabled: true,
      process_id: botId === "assistant" ? "proc_assistant" : null,
      voice: { available: false, active: false },
      focus: { enabled: false, since: null, pending: 0, allowed: true },
    });
  }
  if (p === "/api/bots") {
    return json({
      bots: botsList.map((b) => ({
        bot: b,
        session: null,
        activity: "idle",
        responding: false,
        waitingHelper: false,
        unread: 0,
        lastMessage: {
          id: "bm1",
          botId: b.id,
          role: "bot",
          channel: "patterm",
          text: "Ready to help with the parity pass.",
          metadata: {},
          createdAt: EARLIER,
        },
      })),
    });
  }
  if (p.match(/^\/api\/bots\/[^/]+\/messages$/)) {
    const botId = p.split("/")[3];
    return json({
      messages: [
        {
          id: "bm_u1",
          botId,
          role: "user",
          channel: "patterm",
          text: "Summarize what changed in Wave 2.",
          metadata: {},
          createdAt: EARLIER,
        },
        {
          id: "bm_b1",
          botId,
          role: "bot",
          channel: "patterm",
          text: "Wave 2 landed palette, hero launcher, settings, routines, usage, and diff tree — now running side-by-side parity checks.",
          metadata: {},
          createdAt: NOW,
        },
      ],
      hasMore: false,
    });
  }
  if (p.match(/^\/api\/bots\/[^/]+\/focus$/))
    return json({ enabled: false, since: null, pending: 0, allowed: true });

  const convMatch = p.match(/^\/api\/agents\/([^/]+)\/(?:conversation|preview)$/);
  if (convMatch) {
    const procId = decodeURIComponent(convMatch[1]);
    return json(
      conversationByProcess[procId] || { ...conversationByProcess.proc_main, processId: procId },
    );
  }

  const ctxOpMatch = p.match(/^\/api\/projects\/[^/]+\/context\/([^/]+)$/);
  if (ctxOpMatch) {
    const op = ctxOpMatch[1];
    if (op === "todo_list") return json({ items: todos, total: todos.length });
    if (op === "scratchpad_list") return json({ items: scratchpads, total: scratchpads.length });
    if (op === "reference_list") return json({ items: references, total: references.length });
    if (op === "session_context") {
      return json({
        session_id: req.body?.session_id ?? "sess_main",
        todos: { items: todos.slice(0, 2), total: 2 },
        scratchpads: { items: scratchpads, total: scratchpads.length },
        references: { items: references, total: references.length },
        worktrees: { items: sessionWorktrees, total: sessionWorktrees.length },
      });
    }
    return json({ error: "unknown context operation" }, 404);
  }
  if (p.match(/^\/api\/projects\/[^/]+\/context$/)) {
    return json({ todos, scratchpads, references, worktrees, revision: 3 });
  }
  if (p.match(/^\/api\/sessions\/[^/]+\/context$/)) {
    return json({
      session_id: p.split("/")[3],
      todos: { items: todos.slice(0, 2), total: 2 },
      scratchpads: { items: scratchpads, total: scratchpads.length },
      references: { items: references, total: references.length },
      worktrees: { items: sessionWorktrees, total: sessionWorktrees.length },
    });
  }
  if (p.includes("/history")) return json({ items: [], total: 0, nextCursor: null });
  if (p.includes("/todos")) return json({ items: todos, todos });
  if (p.includes("/scratchpads")) return json({ items: scratchpads, scratchpads });
  if (p.includes("/references")) return json({ items: references, references });
  if (p.includes("/worktrees")) return json({ worktrees });

  return json({ error: "unhandled fixture request" }, 404);
}

export function conversation(id) {
  return structuredClone(
    conversationByProcess[id] ?? { ...conversationByProcess.proc_main, processId: id },
  );
}
