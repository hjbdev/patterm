import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import { inspect } from 'node:util';
import { McpHttpProxyService } from './Services/McpHttpProxyService';
import { BotRelay, type BotRelayEvent } from './Services/BotRelay';
import { MemoryPushService } from './Services/MemoryPushService';
import { AssistantMemoryService } from './Services/AssistantMemoryService';
import { ASSISTANT_BOT_ID } from './Bots/BotIdentity';
import { registerIdleCompactionTools } from './MCP/registerIdleCompactionTools';
import { registerOnboardingTools } from './MCP/registerOnboardingTools';
import { GetOnboardingStatusAction, UpdateOnboardingAction } from './Actions/OnboardingActions';
import { HarnessSignInService } from './Services/HarnessSignInService';
import { StatusLabelActions } from './Actions/StatusLabelActions';
import { registerBotTools } from './MCP/registerBotTools';
import { BotService } from './Services/BotService';
import { DiscordService } from './Services/Discord/DiscordService';
import { DiscordTokenStore } from './Services/Discord/DiscordTokenStore';
import { AgentAdapterRegistry } from './Agents/AgentAdapterRegistry';
import { serializeAgentCapabilities } from './Agents/AgentProtocol';
import type { AgentHistoryProvider } from './Services/AgentHistory/AgentHistoryTypes';
import { integratedActivityNotifications } from './Listeners/IntegratedActivityNotifications';
import { ParentRequestService } from './Services/ParentRequestService';
import { integratedHistoryCheckpoints } from './Listeners/IntegratedHistoryCheckpoints';
import { registerHostTools } from './MCP/registerHostTools';
import { registerProjectTools } from './MCP/registerProjectTools';
import { RemoveProjectAction } from './Actions/RemoveProjectAction';
import { RenameProjectAction } from './Actions/RenameProjectAction';
import { ProjectLaunchFence } from './Services/ProjectLaunchFence';
import { HostActions } from './Actions/HostActions';
import { HostService } from './Services/HostService';
import { PeerLinkService } from './Services/PeerLinkService';
import { TerminalSubscriptions } from './Services/TerminalSubscriptions';
import { UploadService } from './Http/UploadService';
import { RemoteClientService } from './Services/RemoteClientService';
import { ServerAccess } from './Http/ServerAccess';
import { BROWSER_TOOLS } from './Http/BrowserTools';
import { resolvePtyProcessId } from './Services/ProcessIdentity';
import { ProjectLinkService } from './Services/ProjectLinkService';
import { ProjectLinkActions } from './Actions/ProjectLinkActions';
import { CrossHostService, REMOTE_CONTEXT_READ_TOOLS } from './Services/CrossHostService';
import { AutoSummaryService } from './Services/AutoSummaryService';
import { AutoSummaryRunner } from './Services/AutoSummaryRunner';
import { AutoSummaryActions, registerAutoSummaryControl } from './Actions/AutoSummaryActions';
import { registerSemanticSearchTools, SemanticSearchActions } from './Actions/SemanticSearchActions';
import { registerTabLayoutTools, TabLayoutActions } from './Actions/TabLayoutActions';
import { BrowserActions, registerBrowserTools } from './Actions/BrowserActions';
import { BrowserService } from './Services/Browser/BrowserService';
import { SECRET_CONTROL_TOOLS, SecretActions, registerSecretTools } from './Actions/SecretActions';
import { SecretService } from './Services/Secrets/SecretService';
import { SecretVault, type SecretKeyWrapper } from './Services/Secrets/SecretVault';
import { SecretProxyService } from './Services/Secrets/SecretProxyService';
import { SecretRunner } from './Services/Secrets/SecretRunner';
import { SecretRedactor } from './Services/AgentHistory/SecretRedactor';
import { ChromeInstaller } from './Services/Browser/ChromeInstaller';
import { HybridHistorySearchService } from './Services/SemanticSearch/HybridHistorySearchService';
import { HistorySearchWorkerService } from './Services/AgentHistory/HistorySearchWorkerService';
import { SemanticSearchService } from './Services/SemanticSearch/SemanticSearchService';
import { acquireApplicationLock } from './Runtime/ApplicationLock';
import { launchNodeHistoryWorker } from './Runtime/NodeHistoryWorker';
import path from 'node:path';
import { DiscoverHarnessesAction } from './Actions/DiscoverHarnessesAction';
import { ReconcileRuntimeAction } from './Actions/ReconcileRuntimeAction';
import { QuitApplicationAction } from './Actions/QuitApplicationAction';
import { terminalInventory, type TerminalHostOptions } from './Services/TerminalHostService';
import { createRegistryActions } from './Actions/RegistryActions';
import { CloseRequestActions } from './Actions/CloseRequestActions';
import { SnoozeActions } from './Actions/SnoozeActions';
import { ProjectSnoozeActions } from './Actions/ProjectSnoozeActions';
import { GetUsageSummaryAction } from './Actions/UsageActions';
import { UsageService } from './Services/UsageService';
import { UsageAlertService } from './Services/UsageAlertService';
import { AntigravityQuotaService } from './Services/AntigravityQuotaService';
import { harnessProviders } from './Harness/providers';
import { AgentHistoryImportService } from './Services/AgentHistory/AgentHistoryImportService';
import { AgentHistoryImportQueueService } from './Services/AgentHistory/AgentHistoryImportQueueService';
import { AgentHistoryReadService } from './Services/AgentHistory/AgentHistoryReadService';
import { ConversationMediaService } from './Services/AgentHistory/ConversationMediaService';
import { AgentHistorySourceService } from './Services/AgentHistory/AgentHistorySourceService';
import { ResumeIdCaptureService } from './Services/AgentHistory/ResumeIdCaptureService';
import { AgentHistoryWatcherService } from './Services/AgentHistory/AgentHistoryWatcherService';
import { ProviderHistoryDiscoveryService } from './Services/AgentHistory/ProviderHistoryDiscoveryService';
import { DatabaseService } from './Services/DatabaseService';
import { backupBeforeMigrations } from './Services/DatabaseBackupService';
import { DebugLogService } from './Services/DebugLogService';
import { DiffService } from './Services/DiffService';
import { GitService } from './Services/GitService';
import { HarnessDiscoveryService } from './Services/HarnessDiscoveryService';
import { HarnessLauncher } from './Services/HarnessLauncher';
import { HarnessModelCatalogService } from './Services/HarnessModelCatalogService';
import { ModelPriceService } from './Services/ModelPriceService';
import { HarnessPresetService } from './Services/HarnessPresetService';
import { OpenCodeServerService } from './Services/OpenCodeServerService';
import { CodexAppServerService } from './Services/CodexAppServerService';
import { ClaudeStreamService } from './Services/ClaudeStreamService';
import { quietReplyDirectory } from './Services/ClaudeQuietReplies';
import { AcpProviderService } from './Services/AcpProviderService';
import { supervisedHostLauncher, systemdHostLauncher } from './Services/IntegratedHostLauncher';
import { IdleCompactionService } from './Services/IdleCompactionService';
import type { IdleCompactionSettings } from './Services/SettingsService';
import { IntegratedAgentService } from './Services/IntegratedAgentService';
import type { IntegratedConversationEvent } from './Services/IntegratedConversation';
import type { PagePreviewer } from './Actions/PreviewHtmlFigureAction';
import { FigureTemplateService } from './Services/FigureTemplateService';
import { RenderedFigureStore } from './Services/RenderedFigureStore';
import { FigureVideoStore } from './Services/FigureVideoStore';
import { TranscriptImageStore } from './Services/TranscriptImageStore';
import { WorktreeFileService } from './Services/WorktreeFileService';
import { HistoryDatabaseService } from './Services/HistoryDatabaseService';
import { ProcessLauncher } from './Services/ProcessLauncher';
import { RuntimeReconciler } from './Services/RuntimeReconciler';
import { SearchService } from './Services/SearchService';
import { SettingsService } from './Services/SettingsService';
import { ShellEnvironmentService } from './Services/ShellEnvironmentService';
import { TerminalService, type TerminalLifecycleFrame } from './Services/TerminalService';
import { TimerService } from './Services/TimerService';
import { RoutineService } from './Services/RoutineService';
import { TimelineService } from './Services/TimelineService';
import { WorktreeService } from './Services/WorktreeService';
import { WorkbenchRepository, type WorkbenchSnapshotDto } from './Repositories/WorkbenchRepository';
import { WorkbenchSyncService, type WorkbenchRead, type WorkbenchSince } from './Services/WorkbenchSyncService';
import type { WorkbenchPatch } from './Services/WorkbenchPatch';
import type { ChangeTopic } from './Services/ChangeTopics';
import { createMcpRegistry, type McpToolRegistry } from './MCP/createMcpRegistry';
import { McpSocketServer } from './MCP/McpSocketServer';
import { LaunchingMcpIdentities, McpHelperAccess } from './MCP/McpHelperAccess';
import { TerminalClientRequestService, type TerminalClientRequest } from './Services/TerminalClientRequestService';
import { NotificationService, type NotificationChange, type NotificationRecord, type NotificationUnread } from './Services/NotificationService';
import { NotificationDelivery } from './Services/NotificationDelivery';
import { NotificationTriage, TurnDigests } from './Services/NotificationTriage';
import { PresenceService } from './Services/PresenceService';
import { PushService, pushSubject } from './Services/PushService';
import { NotificationActions } from './Actions/NotificationActions';
import { sendAgentInput } from './Services/AgentInputService';
import { BotInbox } from './Services/BotInbox';
import { ensurePersonalProject } from './Services/PersonalProject';
import { McpServerRegistry } from './Services/McpServerRegistry';
import { McpHubService } from './Services/McpHubService';
import { McpPermissionGate } from './Services/McpPermissionGate';
import { McpCodeModeService } from './Services/McpCodeModeService';
import { codexMcpStartupNotice } from './Harness/McpDelivery';
import { McpOAuthService, resolveClientMetadataUrlFromEnv } from './Services/McpOAuthService';
import { McpServerImportService } from './Services/McpServerImportService';
import { McpServerActions } from './Actions/McpServerActions';
import { registerMcpServerTools } from './MCP/registerMcpServerTools';
import { registerUpdateTools } from './MCP/registerUpdateTools';
import { detectReleaseInstall, UpdateService } from './Services/UpdateService';
import { UpdateInstaller } from './Services/UpdateInstaller';
import { quitConfirmation } from './Commands/CommandPalette';
import { TelemetryService } from './Services/Telemetry/TelemetryService';
import { registerTelemetryTools } from './MCP/registerTelemetryTools';
import type { McpCallObserver } from './MCP/ToolRegistry';

export interface AppOptions {
  appDataPath: string;
  sidecarPath: string;
  // Path to the bundled MCP stdio shim (dist/mcp/patterm-mcp.js) that launched
  // harnesses run to reach the socket host.
  mcpShimPath: string;
  // Optional compiled native Rust patterm-mcp binary (used when present).
  nativeMcpPath?: string | null;
  runtime?: 'node' | 'electron';
  launchDiagnostics?: unknown;
  launchIdentity?: unknown;
  terminalHosts?: TerminalHostOptions;
  // HTTPS origin of the browser server, used as the Web Push contact.
  publicOrigin?: string;
  // The only Tailscale login the browser server accepts through its public
  // origin. A server reachable over the tailnet needs one before it pairs.
  ownerLogin?: string;
  // The server's password and Remote access setting; read before startup.
  serverAccess?: ServerAccess;
  // The runtime lock, when the caller already holds it; released on dispose.
  runtimeLock?: () => void;
  onQuitRequested?: () => void;
  // Draws agent pages off screen for html_preview; the desktop app passes one.
  pagePreviewer?: PagePreviewer;
  // The application's install directory. A release package there has a BUILD
  // file and signing key, and checks for updates; a source checkout does not.
  appRoot?: string;
  // The home directory whose agent CLI history imports. Defaults to the
  // user's; tests pass a temporary one so they never read real history.
  historyHomeDir?: string;
  // Replaces the release download endpoints, for tests.
  updates?: { fetch?: typeof fetch; releasesUrl?: string; apiUrl?: string };
  // Seals the agent secrets key with the system keyring. The desktop app
  // passes Electron's safeStorage; without it the key file is plain.
  secretKeyWrapper?: SecretKeyWrapper;
}

export interface BootstrapPayload {
  appName: string;
  sidecarAvailable: boolean;
}

export interface PattermApplication {
  database: DatabaseService;
  serverAccess: ServerAccess;
  debugLog: DebugLogService;
  terminal: TerminalService;
  timers: TimerService;
  settings: SettingsService;
  telemetry: TelemetryService;
  updates: UpdateService;
  harnessPresets: HarnessPresetService;
  modelCatalog: HarnessModelCatalogService;
  autoSummaries: AutoSummaryService;
  autoSummaryActions: AutoSummaryActions;
  timeline: TimelineService;
  mcp: McpToolRegistry;
  workbench: WorkbenchRepository;
  notifications: NotificationActions;
  hosts: HostActions;
  peers: PeerLinkService;
  terminalSubscriptions: TerminalSubscriptions;
  remote: RemoteClientService;
  // Local videos agents show in HTML figures, served to clients as bytes.
  figureVideos: Pick<FigureVideoStore, 'locate' | 'read'>;
  bootstrap(): BootstrapPayload;
  // Combined local + visible paired-host notification state, history, and updates.
  notificationsState(): { unread: NotificationUnread[] };
  notificationsList(raw: unknown): Promise<{ items: NotificationRecord[]; total: number; next_cursor: string | null }>;
  notificationsRead(raw: unknown): Promise<{ updated: number }>;
  notificationsResolve(raw: unknown): Promise<{ updated: number }>;
  // Notification records changed. Clients update badges and show toasts.
  onNotificationsChanged(handler: (change: NotificationChange) => void): () => void;
  // The user is away and a notification should reach the desktop.
  onDesktopNotification(handler: (notification: NotificationRecord) => void): () => void;
  // Bots' session, voice and Focus state, and voice call events, for every client.
  onAssistantEvent(handler: (event: BotRelayEvent) => void): () => void;
  // Marks client-visible data as changed. Workbench changes are published as
  // patches; other topics reach clients as coalesced refetch signals.
  notifyChanged(topics: readonly ChangeTopic[]): void;
  // A versioned workbench snapshot, or only what a client holding `since`
  // lacks. Pending changes are published first.
  readWorkbench(since?: WorkbenchSince | null): WorkbenchRead;
  // The workbench as last published, for server-side readers.
  currentWorkbench(): WorkbenchSnapshotDto;
  onWorkbenchPatch(handler: (patch: WorkbenchPatch) => void): () => void;
  // Topics other than the workbench changed.
  onDataChanged(handler: (topics: ChangeTopic[]) => void): () => void;
  // Clipboard copies and link opens requested by a terminal program. Deliver
  // them to the client that controls the process.
  onTerminalClientRequest(handler: (request: TerminalClientRequest) => void): () => void;
  // Provider conversation deltas for one process. Release with the returned
  // function; losing a subscriber never stops native execution.
  subscribeConversation(processId: string, listener: (event: IntegratedConversationEvent) => void): Promise<() => void>;
  // Finishes an MCP server sign-in redirected to the browser server's
  // callback route and returns the page to show.
  mcpSignInCallback(url: string): Promise<{ status: number; body: string }>;
  dispose(): Promise<void>;
  shutdown(): Promise<void>;
  requestQuit(): void;
  isShuttingDown(): boolean;
}

export async function createApplication(options: AppOptions): Promise<PattermApplication> {
  const cleanup: Array<() => void | Promise<void>> = [options.runtimeLock ?? acquireApplicationLock(options.appDataPath)];
  const abort = new AbortController();
  let disposing: Promise<void> | undefined;
  const dispose = () => disposing ??= (async () => {
    abort.abort();
    const errors: unknown[] = [];
    for (const close of cleanup.reverse()) {
      try { await close(); } catch (error) { errors.push(error); }
    }
    if (errors.length) throw new AggregateError(errors, 'Application shutdown failed');
  })();
  try {
    return await createApplicationResources(options, (close) => cleanup.push(close), abort.signal, dispose);
  } catch (error) {
    await dispose().catch((cleanupError) => console.error(cleanupError));
    throw error;
  }
}

async function createApplicationResources(
  options: AppOptions,
  registerCleanup: (close: () => void | Promise<void>) => void,
  signal: AbortSignal,
  dispose: () => Promise<void>
): Promise<PattermApplication> {
  const startupStartedAt = Date.now();
  const debugLog = new DebugLogService(options.appDataPath);
  const defer = (close: () => void | Promise<void>): void => registerCleanup(async () => {
    try { await close(); } catch (error) {
      debugLog.write('app', 'shutdown.cleanup-failed', { error: inspect(error, { depth: 8 }) });
      throw error;
    }
  });
  defer(() => debugLog.dispose());
  debugLog.initialize();
  defer(startEventLoopMonitor(debugLog));
  debugLog.write('startup', 'launch.identity', options.launchIdentity ?? { appDataPath: options.appDataPath });
  debugLog.write('startup', 'launch.windowing', options.launchDiagnostics ?? null);

  const backupStartedAt = Date.now();
  const backup = backupBeforeMigrations(options.appDataPath);
  if (backup) debugLog.write('startup', 'database.backup', { elapsed_ms: Date.now() - backupStartedAt, ...backup });

  const database = new DatabaseService(options.appDataPath, { busyTimeoutMs: 5000 });
  defer(() => database.dispose());
  const databaseStartedAt = Date.now();
  database.initialize();
  ensurePersonalProject(database, options.appDataPath);
  debugLog.write('startup', 'database.ready', { elapsed_ms: Date.now() - databaseStartedAt });

  const shellEnvStartedAt = Date.now();
  const resolvedEnv = await new ShellEnvironmentService().resolve();
  debugLog.write('startup', 'shell-env.ready', {
    elapsed_ms: Date.now() - shellEnvStartedAt,
    shell: resolvedEnv.SHELL ?? null,
    path: resolvedEnv.PATH ?? null
  });

  const terminal = new TerminalService(options.sidecarPath, debugLog, resolvedEnv, options.terminalHosts);
  defer(() => terminal.dispose());
  // Hosts keep running during startup. Retain lifecycle changes until the
  // reconciler is listening so an exit racing with inventory is not lost.
  const startupFrames = new Map<string, TerminalLifecycleFrame>();
  const stopBuffering = terminal.onFrame((frame) => {
    if (frame.type === 'terminal-lifecycle') startupFrames.set(`${frame.processId}:${frame.event}`, frame);
  });
  defer(stopBuffering);
  const terminalStartedAt = Date.now();
  await terminal.start();
  debugLog.write('startup', 'terminal.ready', { elapsed_ms: Date.now() - terminalStartedAt, available: terminal.isAvailable() });

  const settings = new SettingsService(database);
  const modelPrices = new ModelPriceService({ settings, debugLog });
  defer(() => modelPrices.dispose());
  const assistantMemory = new AssistantMemoryService(database, settings);
  const harnessPresets = new HarnessPresetService(settings);
  // Terminal hosts outlive the app on installed Linux services and on Windows
  // desktop. Only the Linux service also keeps Integrated hosts and the
  // OpenCode bridge across restarts; Windows desktop ties them to the app.
  const persistentTerminals = Boolean(options.terminalHosts);
  const persistent = persistentTerminals && process.platform !== 'win32';
  const events = new EventEmitter();
  // Created once the workbench repository exists. Earlier changes need no
  // patch: the first read builds the whole snapshot.
  let workbenchSync: WorkbenchSyncService | null = null;
  // Tracks whether local workbench state changed since localSync last flushed
  // for paired-host incremental reads.
  let localSyncDirty = true;
  // Paired hosts' records, merged into every snapshot once the link exists.
  let remoteClient: RemoteClientService | null = null;
  let mcpSocketServer: McpSocketServer | null = null;
  let catalogNotifyScheduled = false;
  const changedTopics = new Set<ChangeTopic>();
  let topicsScheduled = false;
  // `fromPeer` marks changes a paired host announced, which are not
  // announced back to it.
  const notifyChanged = (topics: readonly ChangeTopic[], fromPeer = false) => {
    if (!fromPeer) remoteClient?.localTopicsChanged(topics);
    for (const topic of topics) {
      // Context writes bump their project's context revision, which reaches
      // clients in the workbench. A paired host's revision arrives with its
      // own workbench change.
      if (topic === 'workbench' || (topic === 'context' && !fromPeer)) {
        workbenchSync?.invalidate();
        if (!fromPeer) {
          localSyncDirty = true;
          remoteClient?.localChanged();
        }
      }
      // Paired hosts list this host's bots, so they read them again.
      if (topic === 'settings' && !fromPeer) remoteClient?.localChanged();
      if ((topic === 'mcp-servers' || topic === 'settings') && !fromPeer) catalogNotifyScheduled = true;
      if (topic === 'workbench' && !fromPeer) reapSessions?.();
      if (topic !== 'workbench') changedTopics.add(topic);
    }
    if (!changedTopics.size || topicsScheduled) return;
    // One signal per turn of the event loop, however many writes announce it.
    topicsScheduled = true;
    setImmediate(() => {
      topicsScheduled = false;
      const changed = [...changedTopics];
      changedTopics.clear();
      if (catalogNotifyScheduled) {
        catalogNotifyScheduled = false;
        mcpSocketServer?.notifyCatalogChanged();
      }
      events.emit('data:changed', changed);
    });
  };
  const notifyWorkbenchChanged = () => notifyChanged(['workbench']);
  // Stops the browsers and secret commands of sessions that ended, once the
  // change settles.
  let reapSessions: (() => void) | null = null;
  const transcriptImages = new TranscriptImageStore(path.join(options.appDataPath, 'transcript-images'));
  const figureVideos = new FigureVideoStore(path.join(options.appDataPath, 'figure-videos'));
  // Copies that expired while Patterm was quiet are removed at start.
  void figureVideos.prune();
  const openCodeServer = new OpenCodeServerService(database, resolvedEnv, { persistent, images: transcriptImages });
  const harnessRuntimeDir = path.join(options.appDataPath, 'harness');
  const quietReplies = quietReplyDirectory(harnessRuntimeDir);
  // Installed services run Integrated hosts in one shared systemd supervisor
  // unit so a service restart reconnects to them; desktop mode (and test
  // supervisors that avoid invoking systemd) runs them in one shared detached
  // supervisor process to save ~50-80 MB RSS per agent.
  const hostLauncher = persistent && !options.terminalHosts?.supervisor
    ? systemdHostLauncher(options.appDataPath, resolvedEnv)
    : supervisedHostLauncher(options.appDataPath);
  // A release install names its bundled Node through the `current` symlink, so
  // agents and hosts that outlive an update don't keep a replaced version's path.
  const nodePath = process.env.PATTERM_NODE || process.execPath;
  const codexAppServer = new CodexAppServerService(database, harnessRuntimeDir, resolvedEnv, nodePath, undefined, { launcher: hostLauncher, images: transcriptImages });
  const claudeStream = new ClaudeStreamService(database, harnessRuntimeDir, nodePath, resolvedEnv, undefined, hostLauncher, transcriptImages);
  const agyAcp = new AcpProviderService(database, harnessRuntimeDir, nodePath, resolvedEnv, undefined, hostLauncher, transcriptImages);
  const agentAdapters = new AgentAdapterRegistry([
    ['opencode', openCodeServer],
    ['codex', codexAppServer],
    ['claude', claudeStream],
    ['agy', agyAcp]
  ]);
  const integratedInputs = new WorktreeFileService(database, new UploadService(path.join(options.appDataPath, 'uploads')));
  const integrated = new IntegratedAgentService(database, agentAdapters, () => notifyWorkbenchChanged(), integratedInputs, hostLauncher);
  integrated.setDebugLog(debugLog);
  integrated.setMemoryPush(new MemoryPushService(database, assistantMemory, (event, data) => debugLog.write('memory', event, data)));
  // Holds unprompted input for a bot while its Focus mode is on.
  const assistantInbox = new BotInbox(database, (botId) => settings.bots().bots.find((bot) => bot.id === botId)?.focus === true);
  const timers = new TimerService(database, terminal, { persistent: persistentTerminals, integrated, assistantInbox, onChanged: notifyWorkbenchChanged });
  defer(() => timers.dispose());
  const historyDatabase = new HistoryDatabaseService(options.appDataPath, { mode: 'read', busyTimeoutMs: 250 });
  defer(() => historyDatabase.dispose());
  historyDatabase.initialize({ migrate: false });
  const historyReadService = new AgentHistoryReadService(historyDatabase, quietReplies);
  const historyKeywordSearch = new HistorySearchWorkerService({
    appDataPath: options.appDataPath,
    quietReplies,
    fallback: historyReadService,
    launchWorker: options.runtime === 'node' ? launchNodeHistoryWorker : undefined,
    debugLog
  });
  defer(() => historyKeywordSearch.dispose());
  const searchService = new SearchService(database, historyDatabase, quietReplies, historyKeywordSearch);
  const searchIndexStartedAt = Date.now();
  const searchIndexRebuilt = searchService.ensureIndex();
  debugLog.write('startup', 'search-index.ready', { elapsed_ms: Date.now() - searchIndexStartedAt, rebuilt: searchIndexRebuilt });
  const timeline = new TimelineService(database, (eventId) => searchService.indexTimelineEvent(eventId));
  const presence = new PresenceService();
  const push = new PushService(database, options.appDataPath, pushSubject(options.publicOrigin));
  // Delivers a notice from one process to another, held while a parent bot
  // is in Focus mode.
  const messageProcess = async (processId: string, text: string, fromProcessId: string) => {
    return assistantInbox.deliverNotice(processId, text, fromProcessId,
      () => sendAgentInput(database, terminal, { process_id: processId, kind: 'text', text, submit: true }, integrated));
  };
  const notificationService = new NotificationService(database, settings, timeline, messageProcess, (change) => {
    events.emit('notifications:changed', change);
    remoteClient?.localNotificationChanged(change);
  });
  defer(integrated.onPromptDispatch((processId) => {
    notificationService.resolve({ process_id: processId, kinds: ['failure'], dedupe_key: 'failure' });
  }));
  const notifications = new NotificationActions(notificationService, settings, presence, push);
  const delivery = new NotificationDelivery(presence, {
    current: (id) => notificationService.get(id) ?? remoteClient?.notification(id) ?? null,
    push: (notification) => {
      // Paired hosts send Web Push to subscribed phones themselves.
      if (notification.host) return Promise.resolve();
      const botId = notification.process_id ? assistantInbox.botFor(notification.process_id) : null;
      const bot = botId ? settings.bots().bots.find((candidate) => candidate.id === botId) : undefined;
      return push.deliver(notification, bot ? { id: bot.id, name: bot.name } : null);
    },
    desktop: (notification) => events.emit('notifications:desktop', notification),
    log: (event, data) => debugLog.write('notifications', event, data)
  });
  events.on('notifications:changed', (change: NotificationChange) => delivery.handle(change));
  defer(() => delivery.dispose());
  notificationService.prune();
  const raiseNotification = (input: Parameters<NotificationService['raise']>[0]) => {
    void notificationService.raise(input).catch((error: unknown) => {
      debugLog.write('notifications', 'raise.failed', { source: input.source, kind: input.kind, message: error instanceof Error ? error.message : String(error) });
    });
  };
  const parentRequests = new ParentRequestService(database, integrated, async (processId, text, review) => {
    const bot = assistantInbox.botFor(processId);
    // Offers expire; never store them in a durable Focus inbox.
    return integrated.reviewPrompt(processId, text, { ...review, current: () => review.current() && (!bot || !assistantInbox.focus(bot).enabled) });
  },
    (processId, kind) => raiseNotification({ processId, source: 'integrated', kind: 'permission', body: kind === 'permission' ? 'A subagent permission needs your decision' : 'A subagent question needs your answer', dedupeKey: `integrated:escalated_${kind}`, escalatedRequest: true }),
    (processId, kind) => { notificationService.resolve({ process_id: processId, dedupe_key: `integrated:escalated_${kind}` }); },
    (event, data) => debugLog.write('notifications', event, data));
  defer(() => parentRequests.dispose());
  defer(integrated.onPendingRequests((processId, pending) => parentRequests.observe(processId, pending)));
  const turnDigests = new TurnDigests();
  defer(integrated.onConversationEvent((processId, event) => {
    turnDigests.observe(processId, event);
    if (event.kind === 'turn_boundary') notificationService.noteTurnBoundary(processId, event.detail);
  }));
  // A bot's turn notification shows only a reply from that turn.
  defer(integrated.onActivityChange(({ processId, previous, activity }) => turnDigests.activity(processId, previous, activity)));
  const triage = new NotificationTriage(turnDigests,
    (processId) => timers.list().some((timer) => timer.ownerProcessId === processId && timer.status === 'pending' && timer.kind !== 'delay'),
    () => settings.notificationSettings().quietRoutineTurns);
  // Created once the launcher exists; earlier activity predates any bot.
  let relay: BotRelay | null = null;
  // Started after the listener below, which must see a compaction's turn end
  // before the service clears its state.
  const idleCompaction = new IdleCompactionService(database, integrated,
    (harness) => settings.idleCompactionSettings()[harness as keyof IdleCompactionSettings] === true,
    (event, data) => debugLog.write('idle-compaction', event, data), Date.now,
    (processId) => !relay || relay.voiceActive(processId));
  const snoozes = new SnoozeActions(database, timeline, notifyWorkbenchChanged, raiseNotification);
  const statusLabels = new StatusLabelActions(database, settings, timeline, notifyWorkbenchChanged);
  // An automatic compaction is not a message, so it never wakes an agent.
  defer(integrated.onActivityChange(({ processId, previous, activity }) => {
    if (!idleCompaction.compacting(processId)) snoozes.activity(processId, previous, activity);
  }));
  let closeRequests: CloseRequestActions | null = null;
  defer(integrated.onActivityChange(integratedActivityNotifications({
    notifications: notificationService,
    raise: raiseNotification,
    routesRequests: (processId) => parentRequests.handles(processId),
    closeRequests: () => closeRequests,
    isBot: (processId) => Boolean(database.connection.prepare(`select 1 from sessions where process_id = ? and session_role in ('bot', 'assistant')`).get(processId)),
    wokeFromSnooze: (processId) => snoozes.announcedWake(processId),
    compacting: (processId) => idleCompaction.compacting(processId),
    triage: (processId) => triage.decide(processId),
    botReply: (processId) => turnDigests.reply(processId),
    botSilent: (processId) => turnDigests.silent(processId),
    log: (event, data) => debugLog.write('notifications', event, data)
  })));

  // Started after the listener above, and before reconciliation so its
  // snapshots find the deadlines saved before a restart.
  idleCompaction.start();
  defer(() => idleCompaction.dispose());

  const inventory = persistentTerminals ? terminalInventory.parse(await terminal.request('terminal.process.list')).processes : undefined;
  const reconciled = new ReconcileRuntimeAction(database).execute(inventory);
  debugLog.write('runtime', 'reconciled', reconciled);
  const integratedReconciled = await integrated.reconcile();
  notificationService.resumeTurns();
  debugLog.write('runtime', 'integrated.reconciled', integratedReconciled);

  const workbench = new WorkbenchRepository(
    database,
    undefined,
    timers,
    Date.now,
    () => terminal.isAvailable(),
    (harness) => agentAdapters.has(harness) ? serializeAgentCapabilities(agentAdapters.capabilities(harness)) : undefined
  );
  const localSync = new WorkbenchSyncService(() => {
    localSyncDirty = false;
    return workbench.snapshot();
  }, {
    onError: (error) => debugLog.write('workbench', 'local-sync.failed', { message: error instanceof Error ? error.message : String(error) })
  });
  defer(() => localSync.dispose());
  const sync = new WorkbenchSyncService(() => remoteClient ? remoteClient.merge(workbench.snapshot()) : workbench.snapshot(), {
    onError: (error) => debugLog.write('workbench', 'sync.failed', { message: error instanceof Error ? error.message : String(error) })
  });
  workbenchSync = sync;
  defer(() => sync.dispose());
  // Clients learn that the terminal core went away through the next patch.
  defer(terminal.onExit(notifyWorkbenchChanged));
  const harnessDiscovery = new HarnessDiscoveryService(harnessProviders, { env: resolvedEnv });
  const git = new GitService();
  const worktreeService = new WorktreeService({ database, timeline, workbench, git });
  const diffService = new DiffService({ worktrees: worktreeService, git });
  const historyDiscovery = new ProviderHistoryDiscoveryService(undefined, quietReplies);
  const historySourceService = new AgentHistorySourceService(database, historyDiscovery);
  // A test's own home ignores the shell's CLI locations, so it never reads real history.
  if (options.historyHomeDir) historySourceService.enableDefaultSources(options.historyHomeDir);
  else historySourceService.enableDefaultSources(undefined, resolvedEnv);
  const historyImportService = new AgentHistoryImportService(database, historyDiscovery, timeline, undefined, database, historySourceService);
  integrated.setHistoryReadService(historyReadService);
  const socketPath = path.join(options.appDataPath, 'mcp.sock');
  const autoSummaries = new AutoSummaryService(database, settings, terminal, new AutoSummaryRunner(database, resolvedEnv, openCodeServer), notifyWorkbenchChanged, Date.now, historyDatabase);
  const autoSummaryActions = new AutoSummaryActions(autoSummaries);
  autoSummaries.start();
  defer(() => autoSummaries.dispose());
  const resumeCapture = new ResumeIdCaptureService(database, searchService);
  // Created with the browsers; history imports mask its stored values.
  let secrets: SecretService | null = null;
  // Created after the queue it asks for migrations; imports only wake it.
  let semanticSearch: SemanticSearchService | null = null;
  const historyImportQueue = new AgentHistoryImportQueueService(options.appDataPath, undefined, options.runtime === 'node' ? launchNodeHistoryWorker : undefined, debugLog, {
    onResult: (result) => {
      if (applyHistoryImportEffects(result, timeline, resumeCapture)) notifyWorkbenchChanged();
      if (historyChanged(result)) { autoSummaries.historyChanged(); notifyChanged(['history']); }
      semanticSearch?.historyChanged();
    },
    secretValues: () => secrets?.knownValues() ?? []
  });
  defer(() => historyImportQueue.dispose());
  autoSummaries.setTitleListener(() => historyImportQueue.syncTitles());
  semanticSearch = new SemanticSearchService({
    appDataPath: options.appDataPath,
    settings,
    historyDatabase,
    ...(options.runtime === 'node' ? { launchWorker: launchNodeHistoryWorker } : {}),
    requestMigration: () => { historyImportQueue.migrate(); },
    onChanged: () => notifyChanged(['semantic-search']),
    debugLog
  });
  const semanticSearchService = semanticSearch;
  defer(() => semanticSearchService.dispose());
  const semanticSearchActions = new SemanticSearchActions(semanticSearchService);
  const browserDirectory = path.join(options.appDataPath, 'browser');
  const browsers = new BrowserService({
    directory: browserDirectory,
    installer: new ChromeInstaller(path.join(browserDirectory, 'chrome'), () => notifyChanged(['browser'])),
    onChanged: () => notifyChanged(['browser']),
    raiseHelp: (processId, reason) => raiseNotification({ processId, source: 'mcp', kind: 'attention', urgency: 'high', title: 'Needs you in its browser', body: reason, dedupeKey: 'browser-help' }),
    resolveHelp: (processId) => { notificationService.resolve({ process_id: processId, dedupe_key: 'browser-help' }); },
    // Answering the browser request leaves the agent's other requests open.
    messageAgent: (processId, text) => sendAgentInput(database, terminal, { process_id: processId, kind: 'text', text, submit: true, preserve_attention: true }, integrated),
    isLive: (sessionId) => Boolean(database.connection.prepare('select 1 from sessions where id = ? and exited_at is null').get(sessionId)),
    env: resolvedEnv
  });
  defer(() => browsers.dispose());
  const browserActions = new BrowserActions(browsers, database);
  let secretProxy: SecretProxyService | null = null;
  const secretService = new SecretService(database, new SecretVault(path.join(options.appDataPath, 'secrets.key'), options.secretKeyWrapper ?? null), {
    requested: (processId, secret) => raiseNotification({
      processId, source: 'mcp', kind: 'attention', urgency: 'high', title: 'Needs a secret',
      body: `${secret.name}: ${secret.purpose}`, dedupeKey: `secret:${secret.id}`
    }),
    settled: (processId, secretId) => { notificationService.resolve({ process_id: processId, dedupe_key: `secret:${secretId}` }); },
    messageAgent: (processId, text) => sendAgentInput(database, terminal, { process_id: processId, kind: 'text', text, submit: true }, integrated),
    proxyUrl: (secret, host) => {
      if (!secretProxy) throw new Error('The secrets proxy is starting');
      return secretProxy.url(secret, host);
    },
    changed: () => {
      SecretRedactor.useKnownValues(secretService.knownValues());
      notifyChanged(['secrets']);
    }
  });
  secrets = secretService;
  try {
    SecretRedactor.useKnownValues(secretService.knownValues());
  } catch (error) {
    debugLog.write('secrets', 'known_values.failed', { message: error instanceof Error ? error.message : String(error) });
  }
  const startedSecretProxy = new SecretProxyService(path.join(options.appDataPath, 'secret-proxy.json'), secretService);
  defer(() => startedSecretProxy.stop());
  await startedSecretProxy.start();
  secretProxy = startedSecretProxy;
  const secretRunner = new SecretRunner(() => resolvedEnv);
  defer(() => secretRunner.stop());
  const secretActions = new SecretActions(secretService, browsers, secretRunner);
  const expireSecrets = () => void secretService.expire().catch((error: unknown) => {
    debugLog.write('secrets', 'expire.failed', { message: error instanceof Error ? error.message : String(error) });
  });
  expireSecrets();
  const secretExpiry = setInterval(expireSecrets, 60_000);
  secretExpiry.unref();
  defer(() => clearInterval(secretExpiry));
  let reaping: NodeJS.Timeout | null = null;
  reapSessions = () => {
    reaping ??= setTimeout(() => {
      reaping = null;
      // A stopped or closed agent's secret commands end with it.
      secretRunner.stop((sessionId) => Boolean(database.connection.prepare('select 1 from sessions where id = ? and exited_at is null').get(sessionId)));
      void browsers.reap().catch((error: unknown) => {
        debugLog.write('browser', 'reap.failed', { message: error instanceof Error ? error.message : String(error) });
      });
    }, 1_000);
  };
  defer(() => { if (reaping) clearTimeout(reaping); reapSessions = null; });
  const historySearch = new HybridHistorySearchService(historyReadService, historyDatabase, semanticSearchService, historyKeywordSearch);
  const historyWatcher = new AgentHistoryWatcherService({
    enabledWatchSources: () => historySourceService.enabledWatchSources(),
    import: (input) => historyImportQueue.import(input)
  });

  defer(() => historyWatcher.stop());
  defer(integrated.onActivityChange(integratedHistoryCheckpoints({
    provider: (processId) => {
      const row = database.connection.prepare('select harness from sessions where process_id = ? or id = ? limit 1').get(processId, processId) as { harness: string | null } | undefined;
      return row?.harness && agentAdapters.has(row.harness) ? row.harness as AgentHistoryProvider : null;
    },
    flush: (provider) => historyWatcher.flush(provider)
  })));

  const modelCatalog = new HarnessModelCatalogService({
    database,
    settings,
    env: resolvedEnv,
    adapters: agentAdapters,
    debugLog,
    onChanged: () => notifyChanged(['settings'])
  });
  defer(() => modelCatalog.dispose());
  const mcpServerRegistry = new McpServerRegistry(database);
  const mcpOAuthClientMetadataUrl = resolveClientMetadataUrlFromEnv(resolvedEnv, (value, message) => {
    debugLog.write('mcp-servers', 'oauth.invalid_client_metadata_url', { value, message });
  });
  const mcpOAuth = new McpOAuthService(database, mcpServerRegistry, {
    publicOrigin: options.publicOrigin ?? null,
    ...(mcpOAuthClientMetadataUrl !== undefined ? { clientMetadataUrl: mcpOAuthClientMetadataUrl } : {}),
    onChanged: () => notifyChanged(['mcp-servers']),
    log: (event, data) => debugLog.write('mcp-servers', event, data)
  });
  defer(() => mcpOAuth.dispose());
  const mcpHub = new McpHubService(mcpServerRegistry, mcpOAuth, {
    env: resolvedEnv,
    onCatalogChanged: () => mcpSocketServer?.notifyCatalogChanged(),
    log: (event, data) => debugLog.write('mcp-hub', event, data)
  });
  defer(() => mcpHub.dispose());
  const mcpPermissionGate = new McpPermissionGate(mcpServerRegistry, {
    onChanged: (processId) => integrated.notifyMcpPermissionsChanged(processId),
    onRuleSaved: () => notifyChanged(['mcp-servers'])
  });
  defer(() => mcpPermissionGate.dispose());
  integrated.setMcpPermissions(mcpPermissionGate);
  let mcpRegistry: McpToolRegistry | null = null;
  let mcpCodeMode: McpCodeModeService | null = null;
  // Only Patterm's own servers: the user manages native Codex servers in Codex.
  defer(codexAppServer.onMcpStartupFailure((processId, failure) => {
    const codexServers = mcpServerRegistry.forHarness('codex');
    const server = codexServers.find((entry) => entry.name === failure.server)
      ?? codexServers.find((entry) =>
        failure.server === `patterm_${entry.name}`
        || (failure.server.startsWith(`patterm_${entry.name}_`) && /^\d+$/.test(failure.server.slice(`patterm_${entry.name}_`.length)))
      );
    if (server) raiseNotification({ processId, source: 'runtime', kind: 'failure', ...codexMcpStartupNotice(server, failure.error), dedupeKey: `mcp-startup:${server.name}` });
  }));
  const mcpServers = new McpServerActions(mcpServerRegistry, mcpOAuth, new McpServerImportService(mcpServerRegistry, { env: resolvedEnv }), {
    redirectsToOrigin: Boolean(options.publicOrigin),
    env: resolvedEnv,
    hub: mcpHub,
    pattermTools: () => mcpRegistry?.publicTools() ?? [],
    onChanged: () => {
      notifyChanged(['mcp-servers']);
      mcpSocketServer?.notifyCatalogChanged();
    }
  });
  const launchingIdentities = new LaunchingMcpIdentities();
  const mcpServerHandlers = mcpServers.socketHandlers(new McpHelperAccess(database, (token) => openCodeServer.isBridgeToken(token), launchingIdentities));
  const mcpHttpProxy = new McpHttpProxyService(path.join(options.appDataPath, 'mcp-proxy.json'), mcpServerHandlers);
  defer(() => mcpHttpProxy.stop());
  await mcpHttpProxy.start();
  mcpServerHandlers.proxyHeaders = (server, caller) => mcpHttpProxy.headers(server, caller);
  // Removing a project keeps launches out of it while it stops what runs there.
  const launchFence = new ProjectLaunchFence();
  // Bots launch through the launcher, which asks them for their context.
  let botService: BotService | null = null;
  const autoNativeMcpPath = options.nativeMcpPath !== undefined
    ? options.nativeMcpPath
    : (() => {
      const candidate = path.join(path.dirname(options.sidecarPath), process.platform === 'win32' ? 'patterm-mcp.exe' : 'patterm-mcp');
      return fs.existsSync(candidate) ? candidate : null;
    })();
  const harnessLauncher = new HarnessLauncher({
    botContext: (botId) => botService?.context(botId) ?? '',
    fence: launchFence,
    mcpServers: mcpServerRegistry,
    mcpHttpProxyUrl: mcpHttpProxy.url,
    launchingIdentities,
    assistantMemory,
    integrated,
    settings,
    database,
    timeline,
    workbench,
    providers: harnessProviders,
    nodePath,
    shimPath: options.mcpShimPath,
    nativeMcpPath: autoNativeMcpPath,
    socketPath,
    runtimeDir: harnessRuntimeDir,
    search: searchService,
    debugLog,
    presetSettings: settings
  });
  const idleHibernateRaw = process.env.PATTERM_IDLE_HIBERNATE_MS;
  const idleHibernateEnv = idleHibernateRaw !== undefined && idleHibernateRaw !== '' ? Number(idleHibernateRaw) : Number.NaN;
  const idleHibernateMs = Number.isFinite(idleHibernateEnv) && idleHibernateEnv >= 0 ? idleHibernateEnv : 90 * 60_000;
  integrated.setHibernation({
    idleMs: idleHibernateMs,
    isBusy: (processId) => Boolean(relay?.voiceActive(processId))
      || idleCompaction.compacting(processId)
      || timers.list().some((timer) => timer.ownerProcessId === processId && timer.status === 'pending'),
    wake: (processId) => harnessLauncher.wakeIntegrated(processId)
  });
  openCodeServer.setMcpSource(harnessLauncher.openCodeMcpSource());
  // Restarts stop a bot like any other agent; actions are created below.
  const bots = new BotService(database, options.appDataPath, harnessLauncher, settings, workbench,
    {
      stop: (processId) => actions.stopProcess.execute(processId),
      transferTimers: (from, to) => timers.transferOwner(from, to),
      transferNotifications: (from, to) => notificationService.transferUnreadReplies(from, to),
      holdTimers: (processId) => timers.holdOwner(processId),
      releaseTimers: (timerIds) => { for (const id of timerIds) timers.resume(id); }
    },
    {
      log: (event, data) => debugLog.write('bots', event, data),
      conversationSaved: (harness, cwd, resumeId) => agentAdapters.capabilities(harness).hibernation.canResume?.(cwd, resumeId) ?? true,
      capabilities: (harness) => agentAdapters.capabilities(harness),
      memory: assistantMemory,
      history: historyReadService,
      launched: (botId) => botRelay.launched(botId),
      stopping: (botId, processId) => botRelay.stopping(botId, processId)
    });
  botService = bots;
  const botRelay = new BotRelay(database, bots, codexAppServer, integrated, settings, assistantInbox,
    { log: (event, data) => debugLog.write('bots', event, data), compacting: (processId) => idleCompaction.compacting(processId), notify: raiseNotification, capabilities: (harness) => agentAdapters.capabilities(harness) });
  integrated.setHeldPromptGuard(
    (processId, prompt) => botRelay.allowHeldPrompt(processId, prompt),
    (processId, digestId) => botRelay.previewFocusDigest(processId, digestId)
  );
  relay = botRelay;
  defer(() => botRelay.dispose());
  botRelay.start();
  events.on('notifications:changed', (change: NotificationChange) => botRelay.handleNotification(change));
  // Bots with Discord on answer mentions and DMs there. Connections open
  // once the MCP socket is up, so a message can start a bot that's down.
  const discord = new DiscordService(database, settings, new DiscordTokenStore(options.appDataPath), bots, integrated,
    { log: (event, data) => debugLog.write('discord', event, data) });
  defer(() => discord.dispose());
  const processLauncher = new ProcessLauncher({
    fence: launchFence,
    database,
    timeline,
    terminal,
    workbench,
    notifyChanged: notifyWorkbenchChanged
  });
  const actions = createRegistryActions({
    botAllows: (botId, projectId) => bots.allows(botId, projectId),
    integrated,
    openCodeServer,
    notifications: notificationService,
    onProcessesChanged: notifyWorkbenchChanged,
    database,
    timeline,
    terminal,
    harnessDiscovery,
    worktreeService,
    diffService,
    searchService
  });
  closeRequests = new CloseRequestActions(database, timeline, actions.closeProcess, messageProcess, notifyWorkbenchChanged, notificationService);
  const projectSnoozes = new ProjectSnoozeActions(database, timeline, notificationService, raiseNotification, notifyWorkbenchChanged);
  defer(() => projectSnoozes.dispose());
  const answeredCloseRequests = closeRequests;
  notifications.onUserInput((processId) => answeredCloseRequests.clear(processId));
  notifications.onUserInput((processId) => snoozes.userInput(processId));
  notifications.onUserInput((processId) => statusLabels.userInput(processId));

  // Paired hosts. Only the server can be reached by other hosts, so only it
  // shows pairing codes; any host can pair to a server.
  const terminalSubscriptions = new TerminalSubscriptions(terminal);
  // The server's optional password, set from Settings › Remote access.
  const serverAccess = options.serverAccess ?? ServerAccess.forDataDirectory(options.appDataPath);
  // Pairing extends this host's owner access to another machine, so a server
  // other tailnet users could reach must know its owner or have a password.
  const tailnetOrigin = options.publicOrigin ? !['localhost', '127.0.0.1', '[::1]'].includes(new URL(options.publicOrigin).hostname) : false;
  const pairingBlocked = () => options.runtime === 'node' && tailnetOrigin && !options.ownerLogin && !serverAccess.passwordSet()
    ? 'Pairing is off because this server accepts any tailnet user. Set a password in Settings › Remote access, or install the service with --owner-login (sets PATTERM_OWNER_LOGIN) and restart it.'
    : null;
  const uploads = new UploadService(path.join(options.appDataPath, 'uploads'));
  const hostService = new HostService(database);
  hostService.identity();
  const peers = new PeerLinkService(hostService, {
    blocked: pairingBlocked,
    onChange: () => { notifyChanged(['settings']); workbenchSync?.invalidate(); },
    onRefused: (hostId, reason) => { void notifications.hostRefused(hostService.peer(hostId)?.name ?? 'a paired host', reason); }
  });
  defer(() => peers.dispose());
  const projectLinks = new ProjectLinkService(database, git);
  const crossHost = new CrossHostService(database, hostService, peers, projectLinks, timeline, {
    deliver: async (processId, text) => {
      const result = await sendAgentInput(database, terminal, { process_id: processId, kind: 'text', text, submit: true }, integrated);
      return (result as { delivery?: unknown } | null | undefined)?.delivery === 'uncertain' ? 'uncertain' : 'delivered';
    },
    read: (tool, args, scope) => REMOTE_CONTEXT_READ_TOOLS.has(tool)
      ? mcp.call(tool, { ...args, project_id: scope.project_id }, {})
      : mcp.call(tool, args, { remote: { host_id: scope.host.host_id, host_name: scope.host.name, project_id: scope.project_id } }),
    routine: (tool, args, scope) => mcp.call(tool, args, { remote: { host_id: scope.host.host_id, host_name: scope.host.name, project_id: scope.project_id, agent: scope.agent } }),
    bounced: (processId, title, body) => { notifications.deliveryFailed(processId, title, body); }
  });
  remoteClient = new RemoteClientService(hostService, peers, projectLinks, {
    localWorkbench: () => workbench.snapshot(),
    localWorkbenchSync: {
      read: (since) => {
        if (localSyncDirty) localSync.flush();
        return localSync.read(since);
      }
    },
    invalidate: () => workbenchSync?.invalidate(),
    terminal,
    terminalSubscriptions,
    resolvePty: (processId) => resolvePtyProcessId(database, processId),
    saveUpload: (name, bytes) => uploads.save(name, bytes),
    notifyRemoteTopics: (topics) => notifyChanged(topics, true),
    isIntegrated: (processId) => Boolean(database.connection.prepare(`select 1 from sessions where process_id = ? limit 1`).get(processId)),
    subscribeConversation: (processId, listener) => integrated.subscribeConversation(processId, listener),
    // A paired host's UI runs the same tools as a browser, except ones that
    // change this host's pairing topology. Desktop installs also keep update
    // apply local because their installer waits for the Electron app to quit.
    allowedTools: new Set([
      ...[...BROWSER_TOOLS].filter((tool) => !tool.startsWith('hosts_') && (options.runtime === 'node' || tool !== 'settings_updates_apply')),
      // The command palette pauses, resumes, and cancels timers.
      'timer_cancel', 'timer_pause', 'timer_resume',
      // Socket-only for browsers; the peer route checks control itself.
      'integrated_restart', 'bot_restart',
      ...SECRET_CONTROL_TOOLS
    ]),
    localBots: () => settings.bots().bots,
    botsChanged: () => notifyChanged(['settings'], true),
    notifications: {
      state: () => notifications.state(),
      list: (raw) => notifications.list(raw),
      read: (raw) => notifications.read(raw),
      resolve: (raw) => notifications.resolve(raw),
      onChange: (change) => events.emit('notifications:changed', change)
    }
  });
  const remote = remoteClient;
  defer(() => remote.dispose());
  const hosts = new HostActions(hostService, peers, {
    acceptsPairing: options.runtime === 'node' && Boolean(options.publicOrigin),
    pairingBlocked,
    passwordSet: () => serverAccess.passwordSet(),
    // Pairing, linking, and hiding change which records the workbench shows.
    onChange: () => { notifyChanged(['settings', 'workbench']); remote.notificationsVisibilityChanged(); },
    projectLinks: (hostId) => projectLinks.links(hostId),
    onUnpaired: (peer) => { void crossHost.bounceQueued(peer.host_id, peer.name); }
  });
  const projectLinkActions = new ProjectLinkActions(projectLinks, hostService, peers, () => { notifyChanged(['settings', 'workbench']); remote.notificationsVisibilityChanged(); });

  const routines = new RoutineService({
    database,
    timeline,
    launch: (input) => harnessLauncher.launch(input),
    stopProcess: (processId) => actions.stopProcess.execute(processId),
    presets: () => settings.harnessPresets(),
    notify: raiseNotification,
    bots: () => settings.bots().bots,
    toBot: (botId, processId, message, meta) => meta
      ? botRelay.deliverRoutineReport(botId, { runId: meta.runId, processId, routineName: meta.routineName, projectId: meta.projectId, report: meta.report, message })
      : botRelay.deliverAgentMessage(botId, processId, message),
    toAssistant: (processId, message) => botRelay.deliverAgentMessage(ASSISTANT_BOT_ID, processId, message),
    onChanged: (workbench) => notifyChanged(workbench ? ['routines', 'workbench'] : ['routines']),
    appDataPath: options.appDataPath,
    supportsServiceTier: (harness) => agentAdapters.capabilities(harness).features.serviceTier,
    log: (event, data) => debugLog.write('routines', event, data)
  });
  defer(() => routines.dispose());

  const usage = new UsageService(database, historyDatabase, () => new Map(settings.bots().bots.map((bot) => [bot.id, bot.name])), () => settings.usagePlanSettings());
  defer(() => usage.dispose());
  const usageAlerts = new UsageAlertService({ database, usage, settings: () => settings.usagePlanSettings(), raise: (input) => notificationService.raise(input) });
  usageAlerts.start();
  defer(() => usageAlerts.dispose());
  // Summing transcript usage takes seconds on a large history; do it once
  // after startup settles, so the usage page opens straight away.
  const warmUsage = setTimeout(() => {
    try { usage.warm(); } catch (error) { debugLog.write('usage', 'warm.failed', { error: error instanceof Error ? error.message : String(error) }); }
  }, 30_000);
  warmUsage.unref?.();
  defer(() => clearTimeout(warmUsage));
  const antigravityQuotas = new AntigravityQuotaService({ database, usage, env: resolvedEnv, debugLog });
  antigravityQuotas.startPolling();
  defer(() => antigravityQuotas.dispose());
  integrated.setUsage(usage);
  const mcp = createMcpRegistry({
    actions,
    usage: new GetUsageSummaryAction(usage, antigravityQuotas),
    database,
    terminal,
    timeline,
    workbench,
    harnessDiscovery,
    harnessLauncher,
    integrated,
    parentRequests,
    transcriptImages,
    figureVideos,
    figureTemplates: new FigureTemplateService(database),
    renderedFigures: new RenderedFigureStore(database),
    ...(options.pagePreviewer ? { pagePreviewer: options.pagePreviewer } : {}),
    settings,
    harnessPresets,
    modelCatalog,
    autoSummaries,
    processLauncher,
    searchService,
    historyImportService,
    historySourceService,
    historyImportQueue,
    historyReadService,
    historySearch,
    historyMedia: new ConversationMediaService(historyDatabase),
    historyWatcher,
    timers,
    notifications,
    closeRequests,
    projectSnoozes,
    snoozes,
    statusLabels,
    assistant: botRelay,
    bots,
    assistantInbox,
    routines,
    assistantMemory,
    launchingIdentities,
    crossHost,
    discord,
    codeMode: () => mcpCodeMode
  });
  mcpRegistry = mcp;
  mcpCodeMode = new McpCodeModeService(
    mcp,
    mcpServerRegistry,
    mcpHub,
    mcpPermissionGate,
    (context) => {
      const identity = context.identity;
      if (!identity) return { harness: null, processId: null };
      const launchingHarness = launchingIdentities.harness(identity);
      const row = database.connection.prepare('select harness, process_id from sessions where mcp_identity = ? and exited_at is null')
        .get(identity) as { harness: string | null; process_id: string | null } | undefined;
      return {
        harness: row?.harness ?? launchingHarness ?? null,
        processId: row?.process_id ?? null
      };
    },
    notifyChanged
  );
  registerAutoSummaryControl(mcp, autoSummaryActions);
  registerSemanticSearchTools(mcp, semanticSearchActions);
  registerTabLayoutTools(mcp, new TabLayoutActions(database, settings));
  registerBrowserTools(mcp, browserActions);
  registerSecretTools(mcp, secretActions);
  registerMcpServerTools(mcp, mcpServers);
  registerIdleCompactionTools(mcp, settings, agentAdapters);
  registerOnboardingTools(mcp, {
    status: new GetOnboardingStatusAction({
      database,
      settings,
      providers: harnessProviders,
      signIn: new HarnessSignInService(harnessProviders, { env: resolvedEnv }),
      // Reads the shell environment again, since an installer may have just
      // added to PATH. A newly found agent also appears in the launch menus.
      // Agents still launch with the startup environment, so one that needs
      // something else newly on PATH, such as Node, needs a restart.
      discover: async () => {
        const env = await new ShellEnvironmentService().resolve();
        if ((await actions.discoverHarnesses.execute(env)).changed) notifyWorkbenchChanged();
        return env;
      }
    }),
    update: new UpdateOnboardingAction(settings)
  });
  registerBotTools(mcp, bots, botRelay, settings, (event, data) => debugLog.write('bots', event, data), () => remote.remoteBots(), () => discord.reconcile());
  const releaseInstall = detectReleaseInstall(options.appRoot);
  const updateMode = options.runtime === 'node' ? 'server' : 'desktop';
  const updates = new UpdateService({
    install: releaseInstall,
    settings,
    applier: releaseInstall ? new UpdateInstaller({ install: releaseInstall, mode: updateMode, logPath: path.join(options.appDataPath, 'update.log') }) : null,
    requiresQuit: updateMode === 'desktop',
    // A service restart reconnects to its terminal and Integrated hosts.
    restartDetail: (): string => updateMode === 'desktop'
      ? `Patterm quits, installs the update, and opens again. ${quitConfirmation(application) ?? 'Nothing is running.'}`
      : persistent ? 'The server restarts to install the update. Agents and commands keep running, and browsers reconnect.'
      : `The server restarts to install the update. ${quitConfirmation(application) ?? 'Nothing is running.'}`,
    notify: ({ version, canApply }) => {
      void notifications.updateAvailable(version, canApply).catch((error: unknown) => {
        debugLog.write('updates', 'notify.failed', { version, message: error instanceof Error ? error.message : String(error) });
      });
    },
    changed: () => notifyChanged(['updates']),
    ...options.updates
  });
  defer(() => updates.dispose());
  registerUpdateTools(mcp, updates);
  registerHostTools(mcp, hosts, projectLinkActions);
  registerProjectTools(mcp, {
    rename: new RenameProjectAction(database, timeline),
    remove: new RemoveProjectAction({
      database, timeline, closeProcess: actions.closeProcess, fence: launchFence, integrated,
      timers, links: projectLinks, unlink: projectLinkActions, history: historyImportQueue
    })
  });
  const telemetry = new TelemetryService({
    settings,
    context: { app_version: releaseInstall?.version ?? 'source', runtime: updateMode, os: process.platform },
    inventory: () => ({ tools: mcp.toolNames(), channels: [...telemetry.channels], settings: settings.changedSettings(), records: recordCounts(database) }),
    log: (event, data) => debugLog.write('telemetry', event, data)
  });
  registerTelemetryTools(mcp, telemetry);
  mcp.setObserver(toolTelemetry(telemetry, database));
  telemetry.start();
  defer(() => telemetry.dispose());
  // Remote watches are stored as host ID and process ID.
  timers.setRemoteResolver((address) => {
    const separator = address.indexOf(':');
    const host = separator > 0 ? hostService.peer(address.slice(0, separator)) : null;
    return host ? { host_id: host.host_id, process_id: address.slice(separator + 1), name: host.name } : null;
  });
  peers.start();

  // Live PTY-exit handling for shell and command processes publishes a
  // workbench patch to clients.
  const reconciler = new RuntimeReconciler(
    database,
    timeline,
    processLauncher,
    terminal,
    notifyChanged,
    startupFrames.values(),
    (processId, exitCode) => raiseNotification({ processId, source: 'runtime', kind: 'failure', body: `Exited with code ${exitCode}` })
  );
  stopBuffering();
  startupFrames.clear();

  defer(() => reconciler.dispose());
  const clientRequests = new TerminalClientRequestService();
  remote.forwardClientRequests(clientRequests);
  defer(terminal.onFrame((frame) => {
    if (frame.type === 'terminal-clipboard') clientRequests.emit({ kind: 'clipboard', processId: frame.processId, text: frame.text });
    else if (frame.type === 'terminal-notification') {
      raiseNotification({ processId: frame.processId, source: 'terminal', kind: frame.source === 'bell' ? 'bell' : 'attention', title: frame.title, body: frame.body });
    }
  }));
  const mcpSocket = new McpSocketServer(socketPath, mcp, notifyChanged,
    (token, sessionId) => openCodeServer.resolveIdentity(token, sessionId),
    mcpServerHandlers);
  mcpSocketServer = mcpSocket;
  defer(() => { mcpSocketServer = null; mcpSocket.stop(); });
  // Release activity observation before the database closes; persistent
  // hosts keep running and are observed again after reconnect.
  defer(() => integrated.dispose());
  if (!persistent) defer(() => integrated.stopAll());
  const mcpStartedAt = Date.now();
  await mcpSocket.start();
  // Bots carry on after a restart, unlike other agents, which wait to be
  // resumed. Their launches need the MCP socket. Started before timers
  // activate, so it holds the bots' timers until their new sessions adopt them.
  void bots.ensureAll();
  discord.reconcile();
  timers.activate();
  routines.activate();
  projectSnoozes.activate();
  debugLog.write('mcp', 'socket.listening', { address: mcpSocket.address, elapsed_ms: Date.now() - mcpStartedAt });
  debugLog.write('startup', 'critical.ready', { elapsed_ms: Date.now() - startupStartedAt });

  let backgroundStartup: Promise<void> | undefined;
  const startupTimer = setTimeout(() => {
    backgroundStartup = runBackgroundStartup({
      signal,
      database,
      debugLog,
      harnessDiscovery,
      modelCatalog,
      modelPrices,
      historyImportQueue,
      historyWatcher,
      timeline,
      notifyChanged: notifyWorkbenchChanged
    });
  }, 1_000);
  defer(async () => {
    clearTimeout(startupTimer);
    await backgroundStartup;
  });

  let shuttingDown = false;
  const quit = new QuitApplicationAction(database, terminal, timers, integrated, async () => {
    reconciler.dispose();
    await mcpSocket.stop();
    await browsers.stopAll();
  });

  updates.start();
  semanticSearchService.start();
  reapSessions?.();

  const application: PattermApplication = {
    database,
    serverAccess,
    updates,
    autoSummaries,
    autoSummaryActions,
    debugLog,
    terminal,
    timers,
    settings,
    telemetry,
    harnessPresets,
    modelCatalog,
    timeline,
    mcp,
    workbench,
    notifications,
    hosts,
    peers,
    terminalSubscriptions,
    remote,
    figureVideos,
    bootstrap: () => ({
      appName: 'patterm-desktop',
      sidecarAvailable: terminal.isAvailable()
    }),
    notificationsState: () => ({ unread: remote.mergeUnread(notifications.state().unread) }),
    notificationsList: (raw) => remote.listNotifications(raw, (input) => notifications.list(input)),
    notificationsRead: (raw) => remote.readNotifications(raw, (input) => notifications.read(input)),
    notificationsResolve: (raw) => remote.resolveNotifications(raw, (input) => notifications.resolve(input)),
    notifyChanged,
    readWorkbench: (since) => sync.read(since),
    currentWorkbench: () => sync.snapshot(),
    onWorkbenchPatch: (handler) => sync.onPatch(handler),
    onDataChanged: (handler) => {
      events.on('data:changed', handler);
      return () => { events.off('data:changed', handler); };
    },
    onTerminalClientRequest: (handler) => clientRequests.on(handler),
    onNotificationsChanged: (handler) => {
      events.on('notifications:changed', handler);
      return () => { events.off('notifications:changed', handler); };
    },
    onDesktopNotification: (handler) => {
      events.on('notifications:desktop', handler);
      return () => { events.off('notifications:desktop', handler); };
    },
    onAssistantEvent: (handler) => botRelay.onEvent(handler),
    subscribeConversation: (processId: string, listener: (event: IntegratedConversationEvent) => void) => remote.subscribeConversation(processId, listener),
    mcpSignInCallback: (url: string) => mcpOAuth.callbackPage(url),
    dispose,
    shutdown: () => { shuttingDown = true; return quit.execute(); },
    requestQuit: () => options.onQuitRequested?.(),
    isShuttingDown: () => shuttingDown
  };
  return application;
}

// Counts each tool call by name, caller, and, for agents, harness and role.
function toolTelemetry(telemetry: TelemetryService, database: DatabaseService): McpCallObserver {
  const agents = new Map<string, { harness: string | null; role: string | null }>();
  const agent = (identity: string | null | undefined) => {
    if (!identity) return { harness: null, role: null };
    let found = agents.get(identity);
    if (!found) {
      const row = database.connection.prepare('select harness, session_role from sessions where mcp_identity = ?').get(identity) as { harness: string; session_role: string | null } | undefined;
      found = { harness: row?.harness ?? null, role: row?.session_role ?? null };
      if (agents.size > 1000) agents.clear();
      agents.set(identity, found);
    }
    return found;
  };
  return ({ tool, namespace, caller, context, ok, ms }) => {
    if (!telemetry.enabled || namespace === 'telemetry') return;
    const { harness, role } = caller === 'agent' ? agent(context.identity) : { harness: null, role: null };
    telemetry.count('tool_called', { tool, namespace, caller, harness, role }, { ok, ms });
  };
}

// Row counts for each app table, which show the features that hold data.
function recordCounts(database: DatabaseService): Record<string, number> {
  const tables = database.connection.prepare("select name from sqlite_master where type = 'table' and name not like 'sqlite_%' and name not in ('migrations', 'settings')").all() as Array<{ name: string }>;
  return Object.fromEntries(tables.filter(({ name }) => /^[a-z0-9_]+$/.test(name)).map(({ name }) => [name, (database.connection.prepare(`select count(*) as count from "${name}"`).get() as { count: number }).count]));
}

// Whether a history job imported or deleted conversations. Clients cache
// history reads until this is announced.
function historyChanged(result: unknown): boolean {
  const row = result && typeof result === 'object' ? result as Record<string, unknown> : {};
  const importResult = row.import && typeof row.import === 'object' ? row.import as Record<string, unknown> : row;
  const positive = (value: unknown) => typeof value === 'number' && value > 0;
  return positive(importResult.conversationsImported) || positive(importResult.conversationsRetired) || positive(row.retitled) || positive(row.deletedConversations) || row.deleted === true;
}

function applyHistoryImportEffects(result: unknown, timeline: TimelineService, resumeCapture: ResumeIdCaptureService): boolean {
  if (!result || typeof result !== 'object') return false;
  const row = result as Record<string, unknown>;
  const importResult = row.import && typeof row.import === 'object' ? row.import as Record<string, unknown> : row;
  let changed = false;
  const event = importResult.timelineEvent;
  if (event && typeof event === 'object' && shouldRecordHistoryImport(event as Record<string, unknown>)) {
    const input = event as Parameters<TimelineService['append']>[0];
    timeline.append(input);
    changed = true;
  }
  const marks = importResult.resumeMarks;
  if (Array.isArray(marks)) {
    for (const mark of marks) {
      if (!mark || typeof mark !== 'object') continue;
      const typed = mark as { session_id?: unknown; resume_id?: unknown };
      if (typeof typed.session_id === 'string' && typeof typed.resume_id === 'string') {
        changed = resumeCapture.markImported(typed.session_id, typed.resume_id) || changed;
      }
    }
  }
  return changed;
}

function shouldRecordHistoryImport(event: Record<string, unknown>): boolean {
  const metadata = event.metadata;
  if (!metadata || typeof metadata !== 'object') return false;
  const values = metadata as Record<string, unknown>;
  return values.trigger === 'manual' && (positiveResultCount(values.conversationsImported) || positiveResultCount(values.errorCount));
}

function positiveResultCount(value: unknown): boolean {
  return typeof value === 'number' && value > 0;
}

async function runBackgroundStartup(input: {
  signal: AbortSignal;
  database: DatabaseService;
  debugLog: DebugLogService;
  harnessDiscovery: HarnessDiscoveryService;
  modelCatalog: HarnessModelCatalogService;
  modelPrices: ModelPriceService;
  historyImportQueue: AgentHistoryImportQueueService;
  historyWatcher: AgentHistoryWatcherService;
  timeline: TimelineService;
  notifyChanged: () => void;
}): Promise<void> {
  queueHistoryStartupImport(input);
  // API prices for the Usage page, from a public list, refreshed daily.
  input.modelPrices.start();

  const discoveryStartedAt = Date.now();
  try {
    const discovered = await new DiscoverHarnessesAction(input.database, input.timeline, input.harnessDiscovery).execute();
    input.debugLog.write('harness', 'discovered', {
      elapsed_ms: Date.now() - discoveryStartedAt,
      available: discovered.harnesses.filter((row) => row.status === 'available').map((row) => row.harness)
    });
    input.notifyChanged();
  } catch (error) {
    input.debugLog.write('harness', 'discover.failed', {
      elapsed_ms: Date.now() - discoveryStartedAt,
      message: error instanceof Error ? error.message : String(error)
    });
  }

  // Model discovery needs the executable paths from the harness scan. Failures
  // are per provider and never block startup.
  input.modelCatalog.start();
  void input.modelCatalog.refreshIfStale().catch((error) => {
    input.debugLog.write('harness-models', 'startup.failed', {
      message: error instanceof Error ? error.message : String(error)
    });
  });
}

function queueHistoryStartupImport(input: { signal: AbortSignal; debugLog: DebugLogService; historyImportQueue: AgentHistoryImportQueueService; historyWatcher: AgentHistoryWatcherService }): void {
  const historyStartedAt = Date.now();
  input.historyWatcher.start();
  const timer = setTimeout(() => {
    if (input.signal.aborted) return;
    try {
      input.historyImportQueue.import({ trigger: 'startup' });
      input.debugLog.write('history', 'startup-import.ready', { elapsed_ms: Date.now() - historyStartedAt });
    } catch (error) {
      input.debugLog.write('history', 'startup-import.failed', { elapsed_ms: Date.now() - historyStartedAt, message: error instanceof Error ? error.message : String(error) });
    }
  }, 10_000);
  input.signal.addEventListener('abort', () => clearTimeout(timer), { once: true });
}

function startEventLoopMonitor(debugLog: DebugLogService): () => void {
  if (process.env.PATTERM_DEBUG_EVENT_LOOP !== '1') {
    return () => {};
  }
  const thresholdMs = positiveNumber(process.env.PATTERM_DEBUG_EVENT_LOOP_THRESHOLD_MS) ?? 500;
  const intervalMs = 250;
  let expectedAt = Date.now() + intervalMs;
  const timer = setInterval(() => {
    const now = Date.now();
    const lag = now - expectedAt;
    if (lag >= thresholdMs) {
      debugLog.write('event-loop', 'stall', { lag_ms: lag, threshold_ms: thresholdMs });
    }
    expectedAt = now + intervalMs;
  }, intervalMs);
  return () => clearInterval(timer);
}

function positiveNumber(value: string | undefined): number | null {
  if (!value) return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}
