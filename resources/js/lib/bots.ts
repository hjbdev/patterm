import type { BotAvatar } from '../../../app/Bots/BotAvatar';
import { ASSISTANT_BOT_ID } from '../../../app/Bots/BotIdentity';
import { isBackgroundMessage } from './assistantFocus';
import { buildAgentTabFamilies } from './agentTabs';
import { activityLookup, type RowActivity } from './rowActivity';
import { topicChanged, topicRead } from './serverQuery';
import { botsApi, typedApi } from '../api/client';
import type { AgentAttachment, AgentSent } from '../api/generated/agents';
import type { BotMessage, BotPresence, BotSettings as WireBotSettings } from '../api/generated/bots';
import type { ProjectWorkbench, SessionRecord } from '../types';

// Bots: persistent, single-instance agents with a face, set up in Settings ›
// Bots. These shapes mirror app/Bots/BotSettings, which the renderer can't
// import without its zod and Node dependencies. The assistant is the
// built-in bot, ASSISTANT_BOT_ID; it lists first and can't be deleted, and
// otherwise shows like any other bot.

export type { BotAvatar };
export { ASSISTANT_BOT_ID };
export type BotPurview = { kind: 'none' } | { kind: 'all' } | { kind: 'projects'; projectIds: string[] };
export type BotVoiceProfile = 'codex' | 'patterm';
export type BotVoiceAcknowledgements = 'default' | 'on' | 'off';

export interface BotVoice {
  enabled: boolean;
  voice: string | null;
  profile: BotVoiceProfile;
  acknowledgements: BotVoiceAcknowledgements;
}

// Answers Discord mentions and DMs from the users listed. The bot token is
// saved on its own with saveDiscordToken and never read back.
export interface BotDiscord {
  enabled: boolean;
  allowedUserIds: string[];
}

export interface DiscordBotStatus {
  bot_id: string;
  enabled: boolean;
  token_saved: boolean;
  state: 'off' | 'connecting' | 'connected' | 'error';
  reason?: string;
  user?: { id: string; username: string };
  invite_url?: string;
  error?: string;
}

export interface Bot {
  id: string;
  name: string;
  // The CLI it runs and its model settings, its own copy of a profile's.
  // Null keeps the CLI's own configuration.
  harness: 'claude' | 'codex' | 'opencode' | 'agy';
  model: string | null;
  reasoning: string | null;
  serviceTier: string | null;
  avatar: BotAvatar;
  purview: BotPurview;
  instructions: string;
  enabled: boolean;
  memory: boolean;
  memoryBudgetTokens: 2000 | 4000 | 8000;
  voice: BotVoice;
  digests: boolean;
  focus: boolean;
  requests: boolean;
  // Missing from paired hosts on an older version.
  discord?: BotDiscord;
  // Keep a direct shortcut to this bot on the desktop left rail.
  pinned?: boolean;
  // A paired host's bot: its ID is qualified with the host's name, such as
  // `workstation:assistant`, and it is set up on that host.
  host?: string;
}

// `revision` identifies what was read, so a save replacing the list is
// refused if someone else saved since. Paired hosts don't send one.
export interface BotSettings { bots: Bot[]; userName: string | null; revision?: string | undefined }
export interface BotState { bot_id: string; process_id: string | null; session_id: string | null }

// `remote` holds paired hosts' bots, which list here but are saved there.
export function readBots(host?: string | null): Promise<BotSettings & { states: BotState[]; voices?: string[]; remote?: Bot[] }> {
  if (host) return typedApi()
    ? botsApi.settings(host) as Promise<BotSettings & { states: BotState[]; voices?: string[]; remote?: Bot[] }>
    : window.patterm.call('settings_bots_get', {}, host) as Promise<BotSettings & { states: BotState[]; voices?: string[]; remote?: Bot[] }>;
  return topicRead('settings', ['bots'], async () => await botsApi.settings() as BotSettings & { states: BotState[]; voices?: string[]; remote?: Bot[] });
}

// Electron IPC can't clone Vue's reactive proxies, so bots are copied out as
// plain data before saving.
export function plainBot(bot: Bot): Bot {
  return {
    ...bot,
    avatar: { ...bot.avatar, look: { ...bot.avatar.look } },
    voice: { ...bot.voice },
    pinned: Boolean(bot.pinned),
    ...(bot.discord ? { discord: { enabled: bot.discord.enabled, allowedUserIds: [...bot.discord.allowedUserIds] } } : {}),
    purview: bot.purview.kind === 'projects' ? { kind: 'projects', projectIds: [...bot.purview.projectIds] } : { kind: bot.purview.kind }
  };
}

export function isAssistantBot(bot: Pick<Bot, 'id'> | null | undefined): boolean {
  return bot?.id === ASSISTANT_BOT_ID;
}

export async function saveBots(settings: BotSettings, host?: string | null): Promise<BotSettings> {
  const saved = host
    ? typedApi()
      ? await botsApi.saveSettings(settings as WireBotSettings, host) as BotSettings
      : await window.patterm.call('settings_bots_update', settings, host) as BotSettings
    : await botsApi.saveSettings(settings as WireBotSettings) as BotSettings;
  if (!host) topicChanged('settings');
  return saved;
}

export async function discordStatus(botId: string): Promise<DiscordBotStatus> {
  if (typedApi()) return await botsApi.discordStatus(botId) as DiscordBotStatus;
  return await window.patterm.call('bot_discord_status', { bot_id: botId }) as DiscordBotStatus;
}

// Saves a bot's Discord bot token, or removes it with null.
export async function saveDiscordToken(botId: string, token: string | null): Promise<DiscordBotStatus> {
  if (typedApi()) return await botsApi.setDiscordToken(botId, token) as DiscordBotStatus;
  return await window.patterm.call('bot_discord_token_set', { bot_id: botId, token }) as DiscordBotStatus;
}

// Discord user IDs typed into one field, split on commas and spaces.
export function parseDiscordIds(text: string): { ids: string[] } | { error: string } {
  const ids = [...new Set(text.split(/[\s,]+/).map((id) => id.trim()).filter(Boolean))];
  const invalid = ids.find((id) => !/^\d{15,22}$/.test(id));
  return invalid ? { error: `'${invalid.slice(0, 40)}' isn't a Discord user ID. Turn on Developer Mode in Discord, then right-click your name and choose Copy User ID.` } : { ids };
}

// A paired host's bot has a host-qualified ID, such as `workstation:assistant`.
function isRemoteBot(botId: string): boolean {
  return botId.includes(':');
}

// Starts a bot that isn't running, on a new conversation when `fresh`.
export async function startBot(botId: string, fresh = false): Promise<void> {
  if (!typedApi() && isRemoteBot(botId)) await window.patterm.call('bot_start', { bot_id: botId, fresh });
  else await botsApi.start(botId, { fresh });
}

// The bot's running process, if it is running.
export async function botProcess(botId: string): Promise<string | null> {
  if (!typedApi() && isRemoteBot(botId)) {
    const state = await window.patterm.call('bot_state', { bot_id: botId }) as { process_id?: string | null };
    return state.process_id ?? null;
  }
  return (await botsApi.state(botId)).process_id;
}

// What a running bot needs a restart for after its settings change: a new
// harness starts over in that CLI, while new model settings or instructions
// apply to its conversation once it resumes.
export function restartNeed(before: Bot, after: Bot): 'harness' | 'settings' | null {
  if (before.harness !== after.harness) return 'harness';
  const changed = before.model !== after.model || before.reasoning !== after.reasoning || before.serviceTier !== after.serviceTier || before.instructions !== after.instructions
    || Boolean(before.discord?.enabled) !== Boolean(after.discord?.enabled);
  return changed ? 'settings' : null;
}

// Restarts a running bot. Like sending it a message, this needs control of
// its conversation, so a browser sends it over its socket. A paired host's
// bot is restarted through that host's tools.
export async function restartBot(processId: string, fresh = false): Promise<void> {
  const args = { process_id: processId, fresh };
  await (window.patterm.socketCall
    ? window.patterm.socketCall('patterm:bot:restart', args)
    : window.patterm.integratedCall ? window.patterm.integratedCall('bot_restart', args) : window.patterm.call('bot_restart', args));
}

export async function sendBotMessage(args: {
  bot_id: string;
  process_id: string;
  text: string;
  attachments?: AgentAttachment[];
  // The client's own ID for the message: a repeat send returns the stored
  // message instead of delivering it again.
  client_message_id?: string;
}): Promise<{ message: BotMessage; delivery: AgentSent | null }> {
  if (!window.patterm.socketCall) {
    throw new Error('Bot messaging requires an active socket connection');
  }
  return await window.patterm.socketCall('patterm:bot:send', {
    bot_id: args.bot_id,
    process_id: args.process_id,
    text: args.text,
    ...(args.attachments?.length ? { attachments: args.attachments } : {}),
    ...(args.client_message_id ? { client_message_id: args.client_message_id } : {}),
  }) as { message: BotMessage; delivery: AgentSent | null };
}

// Restarts a running bot from a page that isn't showing its conversation,
// such as Settings › Bots. A browser (or desktop acting on a paired host's
// bot) takes control of the session first, as the user asked for the restart,
// and lets go of it afterwards.
export async function restartBotFromSettings(processId: string, fresh = false): Promise<void> {
  const takeControl = window.patterm.terminalTakeControl;
  const needsControl = window.patterm.runtime === 'browser' || processId.includes(':');
  if (!needsControl || !takeControl) return restartBot(processId, fresh);
  try {
    const subscribed = await window.patterm.terminalSubscribe({ process_id: processId, subscribed: true, ...(processId.includes(':') ? { take_control: true } : {}) }) as { error?: string; controlling?: boolean } | undefined;
    if (subscribed?.error) throw new Error(subscribed.error);
    if (!subscribed?.controlling) {
      const result = await takeControl({ process_id: processId }) as { error?: string } | undefined;
      if (result?.error) throw new Error(result.error);
    }
    await restartBot(processId, fresh);
  } finally {
    await window.patterm.terminalSubscribe({ process_id: processId, subscribed: false }).catch(() => undefined);
  }
}

// What a bot's conversation leaves out: its helpers' reports and messages,
// notification and focus digests, and Patterm's other notes to it. The bot
// relays what matters.
const CLOSE_REQUEST = /^\[Close requested by /;
export function hiddenFromBot(text: string): boolean {
  const start = text.trimStart();
  return isBackgroundMessage(start) || CLOSE_REQUEST.test(start);
}

// What agent lists leave out: everything in the bots' own projects, and with
// `helpers`, every helper below them across projects too. Helpers run in the
// bot's projects and list there like any agent unless you hide them; they are
// found through their parent's process, which sits in the bot's own project.
export function botHidden(projects: readonly ProjectWorkbench[], botProjects: readonly ProjectWorkbench[], { helpers = true }: { helpers?: boolean } = {}): { sessions: Set<string>; processes: Set<string> } {
  const sessions = new Set<string>();
  const processes = new Set<string>();
  for (const session of botProjects.flatMap((project) => project.projectSessions)) {
    sessions.add(session.id);
    if (session.processId) processes.add(session.processId);
  }
  if (!helpers || !processes.size) return { sessions, processes };
  const all = projects.flatMap((project) => project.projectSessions);
  const others = projects.flatMap((project) => project.processes);
  for (let grew = true; grew;) {
    grew = false;
    for (const session of all) {
      if (sessions.has(session.id) || !session.parentProcessId || !processes.has(session.parentProcessId)) continue;
      sessions.add(session.id);
      if (session.processId) processes.add(session.processId);
      grew = true;
    }
    for (const process of others) {
      if (processes.has(process.id) || !process.parentProcessId || !processes.has(process.parentProcessId)) continue;
      processes.add(process.id);
      grew = true;
    }
  }
  return { sessions, processes };
}

export interface BotRow {
  bot: Bot;
  // The bot's live session, or its latest while it starts again.
  session: SessionRecord | null;
  activity: RowActivity | null;
  // Whether its chat shows it typing a reply, which alone turns the face's
  // ring; background turns and helpers' work leave it still.
  responding: boolean;
  // A helper waiting on the user, which surfaces here too in case you hide
  // helpers or are looking at another project, and the project it runs in.
  waitingHelper: SessionRecord | null;
  waitingHelperProjectId: string | null;
  // The second line: what it asks, otherwise its status.
  line: string | null;
}

// Turned-off bots don't list. `botProjects` holds the bots' own projects,
// the assistant's included; a bot's session is found there by its bot ID, so
// the routine runs that share the assistant's project never count as it.
export function botRows(settings: BotSettings, projects: readonly ProjectWorkbench[], botProjects: readonly ProjectWorkbench[], presences: Readonly<Record<string, BotPresence | undefined>> = {}): BotRow[] {
  const own = botProjects.flatMap((project) => project.projectSessions);
  const all = [...own, ...projects.flatMap((project) => project.projectSessions)];
  return settings.bots.filter((bot) => bot.enabled).map((bot) => {
    const sessions = own.filter((session) => session.botId === bot.id);
    const session = sessions.find((candidate) => !candidate.exitedAt) ?? latest(sessions);
    if (!session) return { bot, session: null, activity: null, responding: false, waitingHelper: null, waitingHelperProjectId: null, line: null };
    const responding = !session.exitedAt && presences[bot.id]?.active === true;
    const helpers = helpersOf(session, all);
    // Helpers whose parents sit in other projects come back as roots; give
    // them the bot as their parent so one tree covers the bot's work.
    const tree = [session, ...helpers.map((helper) => helper.parentId ? helper : { ...helper, parentId: session.id })];
    const activity = activityLookup(buildAgentTabFamilies(tree.filter((candidate) => !candidate.exitedAt || candidate.id === session.id), {}))(session);
    const waitingHelper = helpers.find((helper) => !helper.exitedAt && (helper.activity === 'permission' || helper.activity === 'question')) ?? null;
    const line = session.asking ?? (waitingHelper ? `A helper is waiting: ${waitingHelper.asking ?? 'it needs you'}` : null) ?? session.summary?.status ?? null;
    const waitingHelperProjectId = waitingHelper ? projects.find((project) => project.projectSessions.some((candidate) => candidate.id === waitingHelper.id))?.project.id ?? null : null;
    return { bot, session, activity, responding, waitingHelper, waitingHelperProjectId, line };
  });
}

// Global bots have no projects or all of them. They list in every project's
// sidebar and on the projects page; the rest only in the projects they work in.
export function isGlobalBot(bot: Bot): boolean {
  return bot.purview.kind !== 'projects';
}

export function botShownIn(bot: Bot, projectId: string): boolean {
  return bot.purview.kind !== 'projects' || bot.purview.projectIds.includes(projectId);
}

// A bot row's second line. The assistant first starts when it's opened, so
// until then it hasn't stopped or started.
export function botLine(row: BotRow): string {
  if (!row.session && isAssistantBot(row.bot)) return 'Starts when you open it';
  return row.line ?? (row.session ? (row.session.exitedAt ? 'Starting again…' : 'Ready') : 'Starting…');
}

// The project a bot's page opens beside when a link names none: the first
// one it shows in.
export function botHomeProjectId(bot: Bot | undefined, projectIds: readonly string[]): string | null {
  return projectIds.find((projectId) => !bot || botShownIn(bot, projectId)) ?? projectIds[0] ?? null;
}

export type BotLinkTarget = { botId: string; projectId: string } | 'projects' | 'wait';

// Where a link into a bot's hidden project, such as its notification, goes:
// the bot, beside a project it lists in, or the projects page once it's clear
// there is none. `bots` is null until the bots' settings load, so a cold link
// waits for them rather than settling beside the wrong project.
export function botLinkTarget(own: ProjectWorkbench, sessionId: unknown, bots: readonly Bot[] | null, projectIds: readonly string[], workbenchLoaded: boolean): BotLinkTarget {
  const botId = own.projectSessions.find((session) => session.id === sessionId)?.botId ?? own.projectSessions.find((session) => session.botId)?.botId;
  if (botId && !bots) return 'wait';
  const projectId = botId ? botHomeProjectId(bots?.find((bot) => bot.id === botId), projectIds) : null;
  if (botId && projectId) return { botId, projectId };
  return workbenchLoaded ? 'projects' : 'wait';
}

function helpersOf(bot: SessionRecord, sessions: readonly SessionRecord[]): SessionRecord[] {
  const processes = new Set(bot.processId ? [bot.processId] : []);
  const helpers: SessionRecord[] = [];
  for (let grew = true; grew;) {
    grew = false;
    for (const session of sessions) {
      if (session.id === bot.id || helpers.includes(session) || !session.parentProcessId || !processes.has(session.parentProcessId)) continue;
      helpers.push(session);
      if (session.processId) processes.add(session.processId);
      grew = true;
    }
  }
  return helpers;
}

function latest(sessions: readonly SessionRecord[]): SessionRecord | null {
  return [...sessions].sort((a, b) => b.startedAt.localeCompare(a.startedAt))[0] ?? null;
}
