import assert from 'node:assert/strict';
import { z } from 'zod';

import type { ProjectWorkbenchDto } from '../app/Repositories/WorkbenchRepository';
import type { HostService, PeerHost } from '../app/Services/HostService';
import type { PeerLinkService } from '../app/Services/PeerLinkService';
import type { ProjectLinkService } from '../app/Services/ProjectLinkService';
import type { NotificationChange, NotificationRecord, NotificationUnread } from '../app/Services/NotificationService';
import { RemoteClientService } from '../app/Services/RemoteClientService';
import { defaultAssistantBot } from '../app/Bots/BotSettings';
import { botHidden, botRows } from '../resources/js/lib/bots';
import type { ProjectWorkbench } from '../resources/js/types';

// Another host's Personal project never links, so it shows on its own, with
// the Personal projects ahead of repositories.
const peer = { host_id: 'host_peer', name: 'workstation', show_agents: true } as PeerHost;
const hosts = { peers: () => [peer], peer: () => peer, identity: () => ({ name: 'devbox' }) } as unknown as HostService;
const peers = { handle() {}, onConnected() {}, onDisconnected() {}, onEvent() {}, connected: () => true } as unknown as PeerLinkService;
const links = { localProjectFor: () => null } as unknown as ProjectLinkService;
const remote = new RemoteClientService(hosts, peers, links, { localWorkbench: () => ({ projects: [] }), terminal: { onFrame() {} } } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);

function project(id: string, kind: 'workspace' | 'personal'): ProjectWorkbenchDto {
  return { project: { id, name: id, path: `/${id}`, logo: null, kind }, projectSessions: [], processes: [], worktrees: [], timers: [] };
}

const workbenches = (remote as unknown as { workbenches: Map<string, ProjectWorkbenchDto[]> }).workbenches;
workbenches.set(peer.host_id, [project('project_personal', 'personal'), project('project_other', 'workspace')]);
const snapshot = { projects: [project('project_personal', 'personal'), project('project_repo', 'workspace')], harnesses: [], sidebarState: {} } as unknown as Parameters<RemoteClientService['merge']>[0];

assert.deepEqual(remote.merge(snapshot).projects.map((item) => item.project.id),
  ['project_personal', 'workstation:project_personal', 'project_repo', 'workstation:project_other']);
assert.deepEqual(remote.merge({ ...snapshot, projects: [project('project_repo', 'workspace')] }).projects.map((item) => item.project.id),
  ['workstation:project_personal', 'project_repo', 'workstation:project_other'], 'with Personal hidden here, the other host’s still leads');

remote.dispose();

// History changes travel between hosts, readable by hosts of every version.
async function sharedTopics(): Promise<void> {
  const handlers = new Map<string, (...args: unknown[]) => unknown>();
  const emitted: Array<{ host: string; event: string; payload: unknown }> = [];
  let onEvent: (event: { host_id: string; event: string; payload: unknown }) => void = () => {};
  let onConnected: (hostId: string) => void = () => {};
  const connected = new Set([peer.host_id]);
  const linkedPeers = {
    handle: (name: string, handler: (...args: unknown[]) => unknown) => handlers.set(name, handler),
    onConnected: (listener: typeof onConnected) => { onConnected = listener; },
    onDisconnected() {},
    onEvent: (listener: typeof onEvent) => { onEvent = listener; },
    emit: (host: string, event: string, payload: unknown) => emitted.push({ host, event, payload }),
    request: async () => [project('project_linked', 'workspace')],
    connected: (hostId: string) => connected.has(hostId)
  } as unknown as PeerLinkService;
  const notified: string[][] = [];
  const linked = new RemoteClientService(hosts, linkedPeers, { localProjectFor: () => 'project_here' } as unknown as ProjectLinkService, {
    localWorkbench: () => ({ projects: [project('project_here', 'workspace')] }),
    terminal: { onFrame() {} },
    invalidate() {},
    notifyRemoteTopics: (topics: string[]) => notified.push(topics)
  } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);

  linked.localTopicsChanged(['context', 'history', 'settings']);
  assert.deepEqual(emitted.map((item) => item.payload), [{ topics: ['context'] }, { topics: ['history'] }], 'each shared topic goes in its own event, and unshared ones stay here');
  const olderHost = z.array(z.enum(['context']));
  assert.deepEqual(emitted.map((item) => olderHost.safeParse((item.payload as { topics: unknown }).topics).success), [true, false], 'a host that knows only context still reads the context event');

  onEvent({ host_id: peer.host_id, event: 'data.changed', payload: { topics: ['history'] } });
  onEvent({ host_id: peer.host_id, event: 'data.changed', payload: { topics: ['history', 'routines'] } });
  assert.deepEqual(notified, [['history']], 'a paired host\'s history change reaches clients here; unknown topics are refused');
  onConnected(peer.host_id);
  assert.deepEqual(notified.at(-1), ['history'], 'a host connecting counts as a history change, since announcements were missed');

  const served = await handlers.get('workbench.read')!() as ProjectWorkbenchDto[];
  assert.deepEqual(served.map((item) => item.project.sharesHistory), [true], 'projects sent to a paired host say this host announces history');
  await new Promise((resolve) => setTimeout(resolve, 0));
  workbenchesOf(linked).set(peer.host_id, [{ ...project('project_linked', 'workspace'), project: { ...project('project_linked', 'workspace').project, sharesHistory: true } }]);
  const here = { projects: [project('project_here', 'workspace')], harnesses: [], sidebarState: {} } as unknown as Parameters<RemoteClientService['merge']>[0];
  assert.deepEqual(linked.merge(here).projects[0]!.project.remotes, [{ host: 'workstation', projectId: 'workstation:project_linked', sharesHistory: true }]);
  workbenchesOf(linked).set(peer.host_id, [project('project_linked', 'workspace')]);
  assert.deepEqual(linked.merge(here).projects[0]!.project.remotes, [{ host: 'workstation', projectId: 'workstation:project_linked' }], 'an older host sends no flag');
  connected.delete(peer.host_id);
  assert.equal(linked.merge(here).projects[0]!.project.remotes, undefined, 'a disconnected host is not listed');
  connected.add(peer.host_id);
  peer.show_agents = false;
  assert.equal(linked.merge(here).projects[0]!.project.remotes, undefined, 'nor is a host whose agents are hidden');
  peer.show_agents = true;
  linked.dispose();
}

// Each host lists the other's bots, with their sessions and the projects
// they work in as this host knows them. Their settings stay on their host.
async function sharedBots(): Promise<void> {
  const handlers = new Map<string, (...args: unknown[]) => unknown>();
  let onConnected: (hostId: string) => void = () => {};
  let olderHost = false;
  const requests: Array<{ method: string; params: unknown }> = [];
  const helper = { ...defaultAssistantBot(), id: 'helper', name: 'Helper', instructions: 'Private notes', purview: { kind: 'projects' as const, projectIds: ['project_linked', 'project_other'] } };
  const botsProject: ProjectWorkbenchDto = {
    ...project('project_bots', 'workspace'),
    project: { ...project('project_bots', 'workspace').project, kind: 'bots' },
    projectSessions: [{ id: 'session_helper', parentId: null, processId: 'process_helper', ptyProcessId: null, worktreeId: null, botId: 'helper', ownerBotId: null } as unknown as ProjectWorkbenchDto['projectSessions'][number]]
  };
  // The bot's helper, waiting on the user in a linked project.
  const linkedProject: ProjectWorkbenchDto = {
    ...project('project_linked', 'workspace'),
    projectSessions: [{ id: 'session_worker', parentId: null, parentProcessId: 'process_helper', processId: 'process_worker', ptyProcessId: null, worktreeId: null, activity: 'question', asking: 'Which branch?', startedAt: '2026-11-02T00:00:00Z' } as unknown as ProjectWorkbenchDto['projectSessions'][number]]
  };
  const botPeers = {
    handle: (name: string, handler: (...args: unknown[]) => unknown) => handlers.set(name, handler),
    onConnected: (listener: typeof onConnected) => { onConnected = listener; },
    onDisconnected() {},
    onEvent() {},
    emit() {},
    request: async (_host: string, method: string, params: unknown) => {
      requests.push({ method, params });
      if (method === 'workbench.read') return [linkedProject, ...(olderHost ? [] : [botsProject])];
      if (method === 'bots.read') {
        if (olderHost) throw new Error('Unknown peer method: bots.read');
        return [helper, { ...helper, id: 'broken', avatar: null }];
      }
      return { bot_id: 'helper', process_id: 'process_helper' };
    },
    connected: () => true
  } as unknown as PeerLinkService;
  let botsChanged = 0;
  const service = new RemoteClientService(hosts, botPeers, {
    localProjectFor: (_host: string, id: string) => id === 'project_linked' ? 'project_here' : null,
    links: () => []
  } as unknown as ProjectLinkService, {
    localWorkbench: () => ({ projects: [project('project_here', 'workspace'), botsProject] }),
    localBots: () => [helper, { ...helper, id: 'off', enabled: false }],
    botsChanged: () => { botsChanged++; },
    terminal: { onFrame() {} },
    invalidate() {},
    notifyRemoteTopics() {}
  } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);

  const plain = await handlers.get('workbench.read')!() as ProjectWorkbenchDto[];
  assert.deepEqual(plain.map((item) => item.project.id), ['project_here'], 'an older host, which asks without bots, never sees the bots\' projects');
  const withBots = await handlers.get('workbench.read')!({ bots: true }) as ProjectWorkbenchDto[];
  assert.deepEqual(withBots.map((item) => item.project.id), ['project_here', 'project_bots']);
  const served = await handlers.get('bots.read')!() as Array<{ id: string; instructions: string }>;
  assert.deepEqual(served.map((bot) => [bot.id, bot.instructions]), [['helper', '']], 'turned-off bots and instructions stay here');

  onConnected(peer.host_id);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(requests.find((item) => item.method === 'workbench.read')?.params, { bots: true });
  const [listed, ...rest] = service.remoteBots();
  assert.equal(rest.length, 0, 'a malformed bot is dropped');
  assert.equal(listed!.id, 'workstation:helper');
  assert.equal(listed!.host, 'workstation');
  assert.deepEqual(listed!.purview, { kind: 'projects', projectIds: ['project_here', 'workstation:project_other'] }, 'a linked project is named as this host\'s');
  assert.equal(botsChanged, 1, 'clients read the bots again');

  const here = { projects: [project('project_here', 'workspace')], harnesses: [], sidebarState: {} } as unknown as Parameters<RemoteClientService['merge']>[0];
  const merged = service.merge(here).projects.find((item) => item.project.id === 'workstation:project_bots');
  assert.equal(merged?.project.kind, 'bots');
  assert.equal(merged?.projectSessions[0]?.botId, 'workstation:helper', 'its sessions name the bot as remoteBots lists it');

  // A local bot whose process ID is the same as the paired host's bot's.
  const localBots = { ...project('project_local_bots', 'workspace'), project: { ...project('project_local_bots', 'workspace').project, kind: 'bots' as const },
    projectSessions: [{ id: 'session_mine', parentId: null, processId: 'process_helper', botId: 'mine', startedAt: '2026-11-02T00:00:00Z' }] } as unknown as ProjectWorkbenchDto;
  const all = service.merge({ ...here, projects: [project('project_here', 'workspace'), localBots] }).projects as unknown as ProjectWorkbench[];
  const userProjects = all.filter((item) => item.project.kind !== 'bots');
  const ownProjects = all.filter((item) => item.project.kind === 'bots');
  assert.equal(all.find((item) => item.project.id === 'project_here')?.projectSessions[0]?.parentProcessId, 'workstation:process_helper', 'a helper names its parent on its own host');
  assert.ok(botHidden(userProjects, ownProjects).sessions.has('workstation:session_worker'), 'the paired bot\'s helper stays out of agent lists');
  const rows = botRows({ bots: [{ ...helper, id: 'mine' }, listed!], userName: null }, userProjects, ownProjects);
  assert.equal(rows.find((row) => row.bot.id === 'workstation:helper')?.waitingHelper?.id, 'workstation:session_worker', 'its waiting helper surfaces on it');
  assert.equal(rows.find((row) => row.bot.id === 'mine')?.waitingHelper, null, 'and not on a local bot with the same process ID');

  assert.equal(service.target({ tool: 'bot_start', arguments: { bot_id: 'workstation:helper' } })?.name, 'workstation', 'starting its bot goes to its host');
  assert.equal(service.target({ tool: 'bot_start', arguments: { bot_id: 'assistant' } }), null, 'this host\'s bots stay here');
  assert.equal(service.target({ tool: 'history_resume', arguments: { conversation_id: 'workstation:conversation_1', project_id: 'project_here' } })?.name, 'workstation', 'resuming a history record goes to its owner');
  assert.equal(service.target({ tool: 'history_get', arguments: { conversation_id: 'conversation_1', anchor_message_id: 'native:message:1' } }), null, 'a colon in an opaque message anchor stays local');
  assert.equal(service.target({ tool: 'history_search', arguments: { project_id: 'project_here', query: 'gone:needle' } }), null, 'a colon in search text stays local');
  assert.throws(() => service.target({ tool: 'history_resume', arguments: { conversation_id: 'gone:conversation_1', project_id: 'project_here' } }), /No paired host is called gone/, 'a stale qualified history conversation refuses to fall back locally');
  assert.throws(() => service.target({ tool: 'media_list', arguments: { project_id: 'gone:project_a' } }), /No paired host is called gone/, 'a stale qualified history project refuses to fall back locally');
  assert.throws(() => service.target({ conversation_id: 'gone:conversation_1', project_id: 'project_here' }), /No paired host is called gone/, 'a stale qualified history owner in direct palette arguments refuses to fall back locally');
  assert.equal(service.target({ conversation_id: 'workstation:conversation_1', project_id: 'project_here' })?.name, 'workstation', 'a direct palette history selection still reaches its owner');
  assert.equal(service.target({ tool: 'project_create', arguments: { path: '/srv/app' }, host: 'workstation' })?.name, 'workstation', 'explicit host routes tools without a prefixed ID');
  assert.throws(() => service.target({ tool: 'project_create', arguments: { path: '/srv/app' }, host: 'unknown' }), /No paired host is called unknown/, 'unknown explicit host refuses to fall back locally');
  const relayed = await service.relay(peer, 'patterm:mcp:call', { tool: 'bot_state', arguments: { bot_id: 'workstation:helper' } }) as { bot_id: string; process_id: string };
  assert.deepEqual(requests.at(-1)?.params, { channel: 'patterm:mcp:call', args: { tool: 'bot_state', arguments: { bot_id: 'helper' } } });
  assert.deepEqual(relayed, { bot_id: 'workstation:helper', process_id: 'workstation:process_helper' });
  await service.relay(peer, 'patterm:mcp:call', { tool: 'harness_presets', arguments: {}, host: 'workstation' });
  assert.deepEqual(requests.at(-1)?.params, { channel: 'patterm:mcp:call', args: { tool: 'harness_presets', arguments: {} } }, 'explicit routing host is stripped before relaying to the peer');

  // Bot purview projectIds and write-only session secret IDs translate cleanly across hosts.
  const secretReply = await service.relay(peer, 'patterm:mcp:call', {
    tool: 'secret_save',
    arguments: { process_id: 'workstation:process_helper', secret_id: 'workstation:secret_abc', name: 'api_token' }
  }) as { bot_id: string; process_id: string };
  assert.deepEqual(requests.at(-1)?.params, {
    channel: 'patterm:mcp:call',
    args: { tool: 'secret_save', arguments: { process_id: 'process_helper', secret_id: 'secret_abc', name: 'api_token' } }
  }, 'secret_id and process_id are unqualified before relaying to the owning peer');
  assert.equal(secretReply.process_id, 'workstation:process_helper');

  const linkedService = new RemoteClientService(hosts, {
    handle() {}, onConnected() {}, onDisconnected() {}, onEvent() {}, emit() {}, connected: () => true,
    request: async (_host: string, _method: string, params: unknown) => {
      requests.push({ method: 'client.rpc', params });
      return {
        bots: [{ id: 'helper', purview: { kind: 'projects', projectIds: ['project_linked', 'project_other'] } }],
        secrets: [{ id: 'secret_123', session_id: 'session_1', project_id: 'project_linked' }]
      };
    }
  } as unknown as PeerLinkService, {
    localProjectFor: (_host: string, id: string) => id === 'project_linked' ? 'project_here' : null,
    links: () => [{ host_id: peer.host_id, project_id: 'project_here', remote_project_id: 'project_linked' }]
  } as unknown as ProjectLinkService, {
    localWorkbench: () => ({ projects: [] }), terminal: { onFrame() {} }, invalidate() {}, notifyRemoteTopics() {}
  } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);
  const settingsReply = await linkedService.relay(peer, 'patterm:mcp:call', {
    tool: 'settings_bots_update',
    arguments: { bots: [{ id: 'helper', purview: { kind: 'projects', projectIds: ['project_here', 'workstation:project_other'] } }] },
    host: 'workstation'
  }) as { bots: Array<{ id: string; purview: { projectIds: string[] } }>; secrets: Array<{ id: string; session_id: string; project_id: string }> };
  assert.deepEqual(requests.at(-1)?.params, {
    channel: 'patterm:mcp:call',
    args: { tool: 'settings_bots_update', arguments: { bots: [{ id: 'helper', purview: { kind: 'projects', projectIds: ['project_linked', 'project_other'] } }] } }
  }, 'bot purview projectIds map linked and qualified IDs back to peer project IDs');
  assert.deepEqual(settingsReply.bots[0]!.purview.projectIds, ['project_here', 'workstation:project_other'], 'returned bot purview projectIds map back to local/qualified IDs');
  assert.deepEqual(settingsReply.secrets[0], { id: 'workstation:secret_123', session_id: 'workstation:session_1', project_id: 'project_here' }, 'returned secret IDs qualify with the peer host');
  linkedService.dispose();
  const beforeCreateReads = requests.filter((item) => item.method === 'workbench.read').length;
  await service.relay(peer, 'patterm:mcp:call', { tool: 'project_create', arguments: { path: '/srv/new' }, host: 'workstation' });
  assert.equal(requests.filter((item) => item.method === 'workbench.read').length, beforeCreateReads + 1, 'creating a project on a peer refreshes its workbench before returning');

  peer.show_agents = false;
  assert.deepEqual(service.remoteBots(), [], 'a host whose agents are hidden lists no bots');
  peer.show_agents = true;

  olderHost = true;
  onConnected(peer.host_id);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(service.remoteBots(), [], 'an older host shares no bots');
  assert.equal(botsChanged, 2);
  assert.ok(service.merge(here).projects.some((item) => item.project.id === 'project_here' && item.project.remotes?.length), 'its projects still show');

  // Integrated payloads keep native row IDs and their parent references while
  // qualifying the owning process and stored image hashes. The live event and
  // older page use the same rule, and receipts/versions stay untouched.
  const integratedHash = 'a'.repeat(64);
  const qualifiedIntegratedHash = `workstation:${integratedHash}`;
  const nativeAgent = { parentNativeId: 'process_7', toolIds: ['session_1', 'process_7'], readable: true };
  const integratedConversation = {
    processId: 'process_7', epoch: 'epoch_1', harness: 'codex',
    snapshot: {
      revision: 1, status: 'idle', historyCursor: 'b'.repeat(64),
      messages: [
        { id: 'process_7', role: 'assistant', kind: 'tool', text: 'spawn' },
        {
          id: 'session_1', parentId: 'process_7', role: 'assistant', kind: 'text', text: 'child',
          attachments: [{ type: 'image', sha256: integratedHash, mime: 'image/png' }],
          tool: {
            name: 'read',
            input: { process_id: 'process_7', parentId: 'session_1', sha256: integratedHash },
            result: { id: 'process_7' },
            images: [{ sha256: integratedHash, mime: 'image/png', size: 1 }]
          }
        }
      ],
      permissions: [{ id: 'process_7', action: 'run', resources: ['session_1'] }],
      questions: [], forms: [],
      tasks: [{ id: 'process_7', label: 'Child', kind: 'subagent', status: 'running', nativeAgent }],
      queue: [{ id: 'process_7', text: 'queued', delivery: 'held' }],
      controls: { selectors: [{ id: 'session_1', label: 'Model', value: 'process_7', options: [] }], commands: [] }
    }
  };
  const integratedOlder = {
    cursor: 'archive:{"anchor":"process_7"}',
    messages: [{ id: 'process_7', parentId: 'session_1', role: 'assistant', kind: 'text', text: 'old' }],
    archived_messages: [{
      id: 'message_uuid', conversationId: 'conversation_1', providerMessageId: 'process_7',
      parentProviderMessageId: 'session_1', metadata: { session_id: 'session_1', parentId: 'process_7' },
      media: [{ kind: 'pasted', mime: 'image/png', sha256: integratedHash, sizeBytes: 1 }]
    }]
  };
  const integratedTaskOutput = {
    format: 'messages', version: 'b'.repeat(64), cursor: 'task_cursor:process_7',
    messages: [{ id: 'process_7', parentId: 'session_1', role: 'assistant', kind: 'text', text: 'task' }]
  };
  const integratedWorkflow = {
    format: 'workflow', version: 'b'.repeat(64),
    workflow: { status: 'running', phases: [], agents: [{ id: 'process_7', label: 'a', state: 'running', taskId: 'session_1' }], logs: [] }
  };
  const historyHash = 'c'.repeat(64);
  const qualifiedHistoryHash = `workstation:${historyHash}`;
  const historyMetadata = {
    parentId: 'native_parent', session_id: 'metadata_session', project_id: 'metadata_project', sha256: historyHash
  };
  const historyConversation = {
    id: 'conversation_1', provider: 'opencode', providerConversationId: 'ses_provider:1',
    projectId: 'project_remote', sessionId: 'session_2', processId: 'process_3', worktreeId: 'worktree_4',
    sourceFileId: 'source_5', metadata: historyMetadata
  };
  const historyHit = {
    ...historyConversation,
    root: { id: 'conversation_0', title: 'Root' },
    match: { messageId: 'native:message', preview: 'hit' },
    threadRole: null
  };
  const historyFamiliesFixture = {
    conversations: [{ ...historyConversation, parentConversationId: null, descendantCount: 0, threadRole: null }],
    descendants: [{ ...historyConversation, id: 'conversation_2', parentConversationId: 'conversation_1', descendantCount: 0, threadRole: null }],
    total: 1, hasMore: false
  };
  const historyGetFixture = {
    conversation: historyConversation,
    messages: [{
      id: 'message_1', conversationId: 'conversation_1', providerMessageId: 'native:message',
      parentProviderMessageId: 'native:parent', turnId: 'native:turn', metadata: historyMetadata,
      media: [{ kind: 'pasted', mime: 'image/png', sha256: historyHash, sizeBytes: 1, name: 'a.png' }]
    }],
    offset: 0
  };
  const historyMediaFixture = {
    items: [{
      sha256: historyHash, mime: 'image/png', sizeBytes: 1, kind: 'pasted', name: 'a.png', occurredAt: null,
      conversationId: 'conversation_1', conversationTitle: 'Title', sessionId: 'session_2', messageId: 'message_3'
    }],
    total: 1
  };
  const historyResumedFixture = {
    session_id: 'session_new', process_id: 'process_new', harness: 'codex', name: 'Resumed', replaced_process_id: 'process_old'
  };
  const workspaceSessionResult = {
    kind: 'session', owner_id: 'session_1', project_id: 'project_remote', title: 'Agent', preview: 'x', score: -1,
    target: { project_id: 'project_remote', tab: 'agents', terminal_process_id: 'process_7' }
  };
  const workspaceMessageResult = {
    kind: 'conversation_message', owner_id: 'native:message_1', project_id: 'project_remote', title: 'Message', preview: 'x', score: -2,
    target: {
      project_id: 'project_remote', tab: 'history', terminal_process_id: null,
      conversation_id: 'conversation_1', conversation_message_id: 'native:message_1'
    }
  };
  const workspaceSearchFixture = {
    query: 'needle',
    results: [workspaceSessionResult, workspaceMessageResult],
    groups: { session: [workspaceSessionResult], conversation_message: [workspaceMessageResult] }
  };
  let integratedOnEvent: ((event: { host_id: string; event: string; payload: unknown }) => void) | null = null;
  const integratedEvents: unknown[] = [];
  const integratedService = new RemoteClientService(hosts, {
    handle() {}, onConnected() {}, onDisconnected() {}, emit() {},
    onEvent: (listener: (event: { host_id: string; event: string; payload: unknown }) => void) => { integratedOnEvent = listener; },
    connected: () => true,
    request: async (_host: string, method: string, params: unknown) => {
      if (method === 'workbench.read' || method === 'bots.read') return [];
      if (method === 'client.rpc') {
        const tool = (params as { args?: { tool?: unknown } }).args?.tool;
        if ((params as { args?: { arguments?: { process_id?: string } } }).args?.arguments?.process_id === 'process_8') {
          return { process_id: 'process_8', session_id: 'session_8', messages: { data: integratedConversation.snapshot.messages } };
        }
        if (tool === 'integrated_get') return integratedConversation;
        if (tool === 'integrated_history') return integratedOlder;
        if (tool === 'integrated_task_output') {
          const taskId = (params as { args?: { arguments?: { task_id?: unknown } } }).args?.arguments?.task_id;
          return taskId === 'wf:1' ? integratedWorkflow : integratedTaskOutput;
        }
        if (tool === 'history_list') return { conversations: [historyConversation] };
        if (tool === 'history_search') return { conversations: [historyHit], semantic: false };
        if (tool === 'history_families') return historyFamiliesFixture;
        if (tool === 'history_get') return historyGetFixture;
        if (tool === 'history_resume') return historyResumedFixture;
        if (tool === 'media_list') return historyMediaFixture;
        if (tool === 'media_get') return { mime: 'image/png', data: 'aGVsbG8=' };
        if (tool === 'search') return workspaceSearchFixture;
        return {};
      }
      if (method === 'client.conversation') return { ok: true };
      return null;
    }
  } as unknown as PeerLinkService, {
    localProjectFor: (_host: string, id: string) => id === 'project_remote' ? 'project_local' : null, links: () => []
  } as unknown as ProjectLinkService, {
    localWorkbench: () => ({ projects: [] }), terminal: { onFrame() {} }, invalidate() {}, notifyRemoteTopics() {}
  } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);

  for (const tool of ['integrated_get', 'integrated_history']) {
    const page = await integratedService.relay(peer, 'patterm:mcp:call', {
      tool, arguments: { process_id: 'workstation:process_8' }
    }) as { process_id: string; session_id: string; messages: { data: typeof integratedConversation.snapshot.messages } };
    assert.equal(page.process_id, 'workstation:process_8');
    assert.equal(page.session_id, 'workstation:session_8');
    assert.equal(page.messages.data[1]?.parentId, 'process_7');
    assert.equal(page.messages.data[1]?.attachments?.[0]?.sha256, qualifiedIntegratedHash);
  }
  const qualifiedConversation = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'integrated_get', arguments: { process_id: 'workstation:process_7' }
  }) as { processId: string; snapshot: { historyCursor: string; messages: Array<Record<string, any>>; permissions: Array<Record<string, any>>; tasks: Array<Record<string, any>>; queue: Array<Record<string, any>>; controls: { selectors: Array<Record<string, any>> } } };
  assert.equal(qualifiedConversation.processId, 'workstation:process_7');
  assert.equal(qualifiedConversation.snapshot.historyCursor, 'b'.repeat(64));
  assert.equal(qualifiedConversation.snapshot.messages[0]!.id, 'process_7');
  assert.equal(qualifiedConversation.snapshot.messages[1]!.id, 'session_1');
  assert.equal(qualifiedConversation.snapshot.messages[1]!.parentId, 'process_7');
  assert.equal(qualifiedConversation.snapshot.messages[1]!.attachments[0].sha256, qualifiedIntegratedHash);
  assert.deepEqual(qualifiedConversation.snapshot.messages[1]!.tool.input, { process_id: 'process_7', parentId: 'session_1', sha256: integratedHash });
  assert.equal(qualifiedConversation.snapshot.messages[1]!.tool.images[0].sha256, qualifiedIntegratedHash);
  assert.equal(qualifiedConversation.snapshot.permissions[0]!.id, 'process_7');
  assert.equal(qualifiedConversation.snapshot.tasks[0]!.id, 'process_7');
  assert.deepEqual(qualifiedConversation.snapshot.tasks[0]!.nativeAgent, nativeAgent);
  assert.equal(qualifiedConversation.snapshot.queue[0]!.id, 'process_7');
  assert.equal(qualifiedConversation.snapshot.controls.selectors[0]!.id, 'session_1');
  assert.equal(qualifiedConversation.snapshot.controls.selectors[0]!.value, 'process_7');

  const qualifiedOlder = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'integrated_history', arguments: { process_id: 'workstation:process_7', cursor: 'archive:{"anchor":"process_7"}' }
  }) as { cursor: string; messages: Array<Record<string, any>>; archived_messages: Array<Record<string, any>> };
  assert.equal(qualifiedOlder.cursor, 'archive:{"anchor":"process_7"}');
  assert.equal(qualifiedOlder.messages[0]!.id, 'process_7');
  assert.equal(qualifiedOlder.messages[0]!.parentId, 'session_1');
  assert.equal(qualifiedOlder.archived_messages[0]!.conversationId, 'workstation:conversation_1');
  assert.equal(qualifiedOlder.archived_messages[0]!.providerMessageId, 'process_7');
  assert.deepEqual(qualifiedOlder.archived_messages[0]!.metadata, { session_id: 'session_1', parentId: 'process_7' });
  assert.equal(qualifiedOlder.archived_messages[0]!.media[0].sha256, qualifiedIntegratedHash);

  const qualifiedTaskOutput = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'integrated_task_output', arguments: { process_id: 'workstation:process_7', task_id: 'process_7' }
  }) as { version: string; cursor: string; messages: Array<Record<string, any>> };
  assert.equal(qualifiedTaskOutput.version, 'b'.repeat(64));
  assert.equal(qualifiedTaskOutput.cursor, 'task_cursor:process_7');
  assert.equal(qualifiedTaskOutput.messages[0]!.id, 'process_7');
  assert.equal(qualifiedTaskOutput.messages[0]!.parentId, 'session_1');
  const qualifiedWorkflow = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'integrated_task_output', arguments: { process_id: 'workstation:process_7', task_id: 'wf:1' }
  }) as { workflow: { agents: Array<Record<string, any>> } };
  assert.equal(qualifiedWorkflow.workflow.agents[0]!.id, 'process_7');
  assert.equal(qualifiedWorkflow.workflow.agents[0]!.taskId, 'session_1');

  const qualifiedHistoryList = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'history_list', arguments: { project_id: 'workstation:project_remote' }
  }) as { conversations: Array<Record<string, any>> };
  assert.equal(qualifiedHistoryList.conversations[0]!.id, 'workstation:conversation_1');
  assert.equal(qualifiedHistoryList.conversations[0]!.projectId, 'project_local');
  assert.equal(qualifiedHistoryList.conversations[0]!.sessionId, 'workstation:session_2');
  assert.equal(qualifiedHistoryList.conversations[0]!.processId, 'workstation:process_3');
  assert.equal(qualifiedHistoryList.conversations[0]!.worktreeId, 'workstation:worktree_4');
  assert.equal(qualifiedHistoryList.conversations[0]!.sourceFileId, 'workstation:source_5');
  assert.equal(qualifiedHistoryList.conversations[0]!.providerConversationId, 'ses_provider:1');
  assert.deepEqual(qualifiedHistoryList.conversations[0]!.metadata, historyMetadata);

  const qualifiedHistorySearch = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'history_search', arguments: { project_id: 'workstation:project_remote', query: 'hit:needle' }
  }) as { conversations: Array<Record<string, any>>; semantic: boolean };
  assert.equal(qualifiedHistorySearch.conversations[0]!.id, 'workstation:conversation_1');
  assert.equal(qualifiedHistorySearch.conversations[0]!.projectId, 'project_local');
  assert.equal(qualifiedHistorySearch.conversations[0]!.root.id, 'workstation:conversation_0');
  assert.deepEqual(qualifiedHistorySearch.conversations[0]!.match, { messageId: 'native:message', preview: 'hit' });
  assert.deepEqual(qualifiedHistorySearch.conversations[0]!.metadata, historyMetadata);
  assert.equal(qualifiedHistorySearch.semantic, false);

  const qualifiedHistoryFamilies = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'history_families', arguments: { project_id: 'workstation:project_remote' }
  }) as { conversations: Array<Record<string, any>>; descendants: Array<Record<string, any>> };
  assert.equal(qualifiedHistoryFamilies.conversations[0]!.id, 'workstation:conversation_1');
  assert.equal(qualifiedHistoryFamilies.conversations[0]!.parentConversationId, null);
  assert.equal(qualifiedHistoryFamilies.descendants[0]!.parentConversationId, 'workstation:conversation_1');
  assert.deepEqual(qualifiedHistoryFamilies.descendants[0]!.metadata, historyMetadata);

  const qualifiedHistoryPage = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'history_get', arguments: { conversation_id: 'workstation:conversation_1', anchor_message_id: 'native:message:1' }
  }) as { conversation: Record<string, any>; messages: Array<Record<string, any>> };
  assert.equal(qualifiedHistoryPage.conversation.id, 'workstation:conversation_1');
  assert.equal(qualifiedHistoryPage.conversation.projectId, 'project_local');
  assert.equal(qualifiedHistoryPage.conversation.providerConversationId, 'ses_provider:1');
  assert.deepEqual(qualifiedHistoryPage.conversation.metadata, historyMetadata);
  assert.equal(qualifiedHistoryPage.messages[0]!.id, 'message_1');
  assert.equal(qualifiedHistoryPage.messages[0]!.conversationId, 'workstation:conversation_1');
  assert.equal(qualifiedHistoryPage.messages[0]!.providerMessageId, 'native:message');
  assert.equal(qualifiedHistoryPage.messages[0]!.parentProviderMessageId, 'native:parent');
  assert.equal(qualifiedHistoryPage.messages[0]!.turnId, 'native:turn');
  assert.deepEqual(qualifiedHistoryPage.messages[0]!.metadata, historyMetadata);
  assert.equal(qualifiedHistoryPage.messages[0]!.media[0].sha256, qualifiedHistoryHash);

  const qualifiedHistoryMedia = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'media_list', arguments: { project_id: 'workstation:project_remote' }
  }) as { items: Array<Record<string, any>> };
  assert.equal(qualifiedHistoryMedia.items[0]!.sha256, qualifiedHistoryHash);
  assert.equal(qualifiedHistoryMedia.items[0]!.conversationId, 'workstation:conversation_1');
  assert.equal(qualifiedHistoryMedia.items[0]!.sessionId, 'workstation:session_2');
  assert.equal(qualifiedHistoryMedia.items[0]!.messageId, 'message_3');

  const qualifiedHistoryResumed = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'history_resume', arguments: { conversation_id: 'workstation:conversation_1', project_id: 'project_local' }
  }) as Record<string, unknown>;
  assert.equal(qualifiedHistoryResumed.session_id, 'workstation:session_new');
  assert.equal(qualifiedHistoryResumed.process_id, 'workstation:process_new');
  assert.equal(qualifiedHistoryResumed.replaced_process_id, 'workstation:process_old');
  assert.equal(qualifiedHistoryResumed.harness, 'codex');

  const qualifiedMediaData = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'media_get', arguments: { project_id: 'workstation:project_remote', sha256: qualifiedHistoryHash }
  });
  assert.deepEqual(qualifiedMediaData, { mime: 'image/png', data: 'aGVsbG8=' });

  const qualifiedWorkspaceSearch = await integratedService.relay(peer, 'patterm:mcp:call', {
    tool: 'search', arguments: { query: 'needle' }
  }) as { results: Array<Record<string, any>>; groups: Record<string, Array<Record<string, any>>> };
  assert.equal(qualifiedWorkspaceSearch.results[0]!.owner_id, 'workstation:session_1');
  assert.equal(qualifiedWorkspaceSearch.results[0]!.project_id, 'project_local');
  assert.equal(qualifiedWorkspaceSearch.results[0]!.target.project_id, 'project_local');
  assert.equal(qualifiedWorkspaceSearch.results[0]!.target.terminal_process_id, 'workstation:process_7');
  assert.equal(qualifiedWorkspaceSearch.results[1]!.owner_id, 'native:message_1');
  assert.equal(qualifiedWorkspaceSearch.results[1]!.target.conversation_id, 'workstation:conversation_1');
  assert.equal(qualifiedWorkspaceSearch.results[1]!.target.conversation_message_id, 'native:message_1');
  assert.equal(qualifiedWorkspaceSearch.groups.session![0]!.owner_id, 'workstation:session_1');
  assert.equal(qualifiedWorkspaceSearch.groups.session![0]!.target.terminal_process_id, 'workstation:process_7');
  assert.equal(qualifiedWorkspaceSearch.groups.conversation_message![0]!.owner_id, 'native:message_1');
  assert.equal(qualifiedWorkspaceSearch.groups.conversation_message![0]!.target.conversation_id, 'workstation:conversation_1');
  assert.equal(qualifiedWorkspaceSearch.groups.conversation_message![0]!.target.conversation_message_id, 'native:message_1');

  const unsubscribe = await integratedService.subscribeConversation('workstation:process_7', (event) => integratedEvents.push(event));
  integratedOnEvent!({
    host_id: peer.host_id,
    event: 'conversation.event',
    payload: {
      process_id: 'process_7',
      event: {
        processId: 'process_7', revision: 1, kind: 'replace',
        message: {
          id: 'session_1', parentId: 'process_7', role: 'assistant', kind: 'text', text: 'live',
          attachments: [{ type: 'image', sha256: integratedHash }]
        }
      }
    }
  });
  const live = integratedEvents[0] as { processId: string; message: { id: string; parentId: string; attachments: Array<Record<string, any>> } };
  assert.equal(live.processId, 'workstation:process_7');
  assert.equal(live.message.id, 'session_1');
  assert.equal(live.message.parentId, 'process_7');
  assert.equal(live.message.attachments[0]!.sha256, qualifiedIntegratedHash);
  integratedOnEvent!({
    host_id: peer.host_id,
    event: 'conversation.event',
    payload: {
      process_id: 'process_7',
      event: { processId: 'process_7', revision: 2, kind: 'append', id: 'process_7', delta: 'x', parentId: 'process_7' }
    }
  });
  const append = integratedEvents[1] as { processId: string; id: string; parentId: string };
  assert.equal(append.processId, 'workstation:process_7');
  assert.equal(append.id, 'process_7');
  assert.equal(append.parentId, 'process_7');
  integratedOnEvent!({
    host_id: peer.host_id,
    event: 'conversation.event',
    payload: {
      process_id: 'process_7',
      event: {
        processId: 'process_7', epoch: 'epoch_1', resync: false,
        events: [{ revision: 3, kind: 'replace', message: { id: 'session_1', parentId: 'process_7', role: 'assistant', kind: 'text', text: 'batch' } }]
      }
    }
  });
  const batch = integratedEvents[2] as { processId: string; events: Array<{ message: { id: string; parentId: string } }> };
  assert.equal(batch.processId, 'workstation:process_7');
  assert.equal(batch.events[0]!.message.id, 'session_1');
  assert.equal(batch.events[0]!.message.parentId, 'process_7');
  unsubscribe();
  integratedService.dispose();

  service.dispose();
}

// Notifications stream from paired hosts, merge into unread state and cursor-paginated
// history, rewrite URLs for paired hosts, and route read/resolve back to owning peers.
async function sharedNotifications(): Promise<void> {
  const handlers = new Map<string, (...args: unknown[]) => unknown>();
  const emitted: Array<{ host: string; event: string; payload: unknown }> = [];
  const requests: Array<{ host: string; method: string; params: unknown }> = [];
  const receivedChanges: NotificationChange[] = [];
  let onEvent: (event: { host_id: string; event: string; payload: unknown }) => void = () => {};
  let onConnected: (hostId: string) => void = () => {};
  let onDisconnected: (hostId: string) => void = () => {};
  let peerConnected = true;

  const remoteRecord = (id: string, updatedAt: string, fields: Partial<NotificationRecord> = {}): NotificationRecord => ({
    id,
    project_id: 'project_linked',
    process_id: 'process_9',
    session_id: 'session_9',
    source: 'mcp',
    kind: 'attention',
    urgency: 'high',
    delivery: 'all',
    held: false,
    audience: 'user',
    routed_to_process_id: null,
    title: `Remote ${id}`,
    body: 'Needs review',
    occurrences: 1,
    created_at: updatedAt,
    updated_at: updatedAt,
    read_at: null,
    resolved_at: null,
    url: '/projects/project_linked/agents/session_9',
    project_name: 'Linked Repo',
    process_name: 'Builder',
    ...fields
  });

  let peerUnreadRows: NotificationUnread[] = [
    { process_id: 'process_9', project_id: 'project_linked', count: 2, urgency: 'high', snoozed: false, preview: 'Needs review' }
  ];
  const remoteListItems: NotificationRecord[] = [
    remoteRecord('notification_r2', '2026-11-25T10:00:00.000Z', { url: '/routines?report=run_42', project_id: null, process_id: null, session_id: null }),
    remoteRecord('notification_r1', '2026-11-25T09:00:00.000Z', { url: '/bots/assistant', project_id: 'project_assistant', process_id: 'process_bot', session_id: 'session_bot' })
  ];
  const localListItems: NotificationRecord[] = [
    remoteRecord('notification_l2', '2026-11-25T10:00:00.000Z', { project_id: 'project_here', process_id: 'process_1', session_id: 'session_1', url: '/projects/project_here/agents/session_1', title: 'Local l2' }),
    remoteRecord('notification_l1', '2026-11-25T08:00:00.000Z', { project_id: 'project_here', process_id: 'process_1', session_id: 'session_1', url: '/projects/project_here/agents/session_1', title: 'Local l1' })
  ];

  const filterList = (items: NotificationRecord[], raw: unknown) => {
    const input = (raw ?? {}) as { cursor?: string; limit?: number; project_id?: string; process_id?: string };
    let filtered = items.filter((item) => (!input.project_id || item.project_id === input.project_id) && (!input.process_id || item.process_id === input.process_id));
    if (input.cursor) {
      const split = input.cursor.indexOf('|');
      const updatedAt = input.cursor.slice(0, split);
      const id = input.cursor.slice(split + 1);
      filtered = filtered.filter((item) => item.updated_at < updatedAt || (item.updated_at === updatedAt && item.id < id));
    }
    filtered.sort((a, b) => a.updated_at !== b.updated_at ? (a.updated_at < b.updated_at ? 1 : -1) : (a.id < b.id ? 1 : a.id > b.id ? -1 : 0));
    const limit = input.limit ?? 50;
    const page = filtered.slice(0, limit);
    const last = page.at(-1);
    return { items: page, total: items.length, next_cursor: filtered.length > limit && last ? `${last.updated_at}|${last.id}` : null };
  };

  const notifPeers = {
    handle: (name: string, handler: (...args: unknown[]) => unknown) => handlers.set(name, handler),
    onConnected: (listener: typeof onConnected) => { onConnected = listener; },
    onDisconnected: (listener: typeof onDisconnected) => { onDisconnected = listener; },
    onEvent: (listener: typeof onEvent) => { onEvent = listener; },
    emit: (host: string, event: string, payload: unknown) => emitted.push({ host, event, payload }),
    request: async (host: string, method: string, params: unknown) => {
      requests.push({ host, method, params });
      if (method === 'workbench.read') return [];
      if (method === 'bots.read') return [];
      if (method === 'notifications.state') return { unread: peerUnreadRows };
      if (method === 'notifications.list') return filterList(remoteListItems, params);
      if (method === 'notifications.read' || method === 'notifications.resolve') return { updated: 1 };
      return null;
    },
    connected: () => peerConnected
  } as unknown as PeerLinkService;

  const service = new RemoteClientService(hosts, notifPeers, {
    localProjectFor: (_host: string, id: string) => id === 'project_linked' ? 'project_here' : null,
    links: () => [{ host_id: peer.host_id, project_id: 'project_here', remote_project_id: 'project_linked' }]
  } as unknown as ProjectLinkService, {
    localWorkbench: () => ({ projects: [project('project_here', 'workspace')] }),
    terminal: { onFrame() {} },
    terminalSubscriptions: { release: async () => {} },
    invalidate() {},
    notifyRemoteTopics() {},
    notifications: {
      state: () => ({ unread: [] }),
      list: (raw: unknown) => filterList(localListItems, raw),
      read: () => ({ updated: 1 }),
      resolve: () => ({ updated: 1 }),
      onChange: (change: NotificationChange) => receivedChanges.push(change)
    }
  } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);

  // Peer connects -> unread state refreshes and maps linked project IDs.
  onConnected(peer.host_id);
  await new Promise((resolve) => setTimeout(resolve, 0));
  const mergedUnread = service.mergeUnread([
    { process_id: 'process_1', project_id: 'project_here', count: 1, urgency: 'normal', snoozed: false, preview: 'Hi' }
  ]);
  assert.deepEqual(mergedUnread.map((row) => [row.process_id, row.project_id, row.count]), [
    ['process_1', 'project_here', 1],
    ['workstation:process_9', 'project_here', 2]
  ], 'remote unread rows qualify process IDs and map linked projects');

  // Local change broadcasts to peers; remote-tagged notifications never echo back.
  service.localNotificationChanged({ type: 'raised', notification: localListItems[0]! });
  service.localNotificationChanged({ type: 'raised', notification: { ...localListItems[0]!, host: 'workstation' } });
  assert.equal(emitted.filter((e) => e.event === 'notifications.changed').length, 1, 'remote notifications are never echoed back to peers');

  // Incoming peer notification qualifies IDs, rewrites URLs, and caches for delayed desktop delivery.
  const incoming = remoteRecord('notification_live', '2026-11-25T11:00:00.000Z');
  onEvent({ host_id: peer.host_id, event: 'notifications.changed', payload: { type: 'raised', notification: incoming } });
  const raisedChange = receivedChanges.find((c) => c.type === 'raised');
  assert.ok(raisedChange && raisedChange.type === 'raised');
  assert.equal(raisedChange.notification.id, 'workstation:notification_live');
  assert.equal(raisedChange.notification.host, 'workstation');
  assert.equal(raisedChange.notification.project_id, 'project_here');
  assert.equal(raisedChange.notification.url, '/projects/project_here/agents/workstation%3Asession_9');
  assert.equal(service.notification('workstation:notification_live')?.read_at, null);

  // Remote read marks the cached notification read so delayed desktop delivery cancels it.
  onEvent({ host_id: peer.host_id, event: 'notifications.changed', payload: { type: 'read', ids: ['notification_live'] } });
  assert.ok(service.notification('workstation:notification_live')?.read_at, 'cached notification reflects remote read');

  // Cursor-paginated list merges equal-timestamp local and remote records cleanly with URL rewriting.
  const page1 = await service.listNotifications({ limit: 2, include_resolved: true }, (raw) => filterList(localListItems, raw));
  assert.deepEqual(page1.items.map((item) => item.id), ['workstation:notification_r2', 'notification_l2']);
  assert.equal(page1.items[0]!.url, '/routines?host=workstation&report=run_42', 'routine report URL carries paired host');
  assert.ok(page1.next_cursor);
  const page2 = await service.listNotifications({ limit: 2, include_resolved: true, cursor: page1.next_cursor! }, (raw) => filterList(localListItems, raw));
  assert.deepEqual(page2.items.map((item) => item.id), ['workstation:notification_r1', 'notification_l1'], 'cursor pagination neither skips nor duplicates across hosts');
  assert.equal(page2.items[0]!.url, '/bots/workstation%3Aassistant', 'bot notification URL qualifies bot ID');
  assert.equal(page2.next_cursor, null);

  // Read/resolve route to owning peers and fan out all:true.
  const readMixed = await service.readNotifications({ ids: ['notification_l1', 'workstation:notification_r1'] }, () => ({ updated: 1 }));
  assert.equal(readMixed.updated, 2);
  assert.deepEqual(requests.filter((r) => r.method === 'notifications.read').at(-1), { host: peer.host_id, method: 'notifications.read', params: { ids: ['notification_r1'] } });

  const readAll = await service.readNotifications({ all: true }, () => ({ updated: 2 }));
  assert.equal(readAll.updated, 3);
  assert.deepEqual(requests.filter((r) => r.method === 'notifications.read').at(-1), { host: peer.host_id, method: 'notifications.read', params: { all: true } });

  const resolvedRemote = await service.resolveNotifications({ process_id: 'workstation:process_9' }, () => ({ updated: 0 }));
  assert.equal(resolvedRemote.updated, 1);
  assert.deepEqual(requests.filter((r) => r.method === 'notifications.resolve').at(-1), { host: peer.host_id, method: 'notifications.resolve', params: { process_id: 'process_9' } });

  // Hidden peer contributes no unreads, cached notifications, or list items.
  peer.show_agents = false;
  assert.deepEqual(service.mergeUnread([]), [], 'hidden peer contributes no unread counts');
  assert.equal(service.notification('workstation:notification_live'), null, 'hidden peer cancels delayed desktop lookup');
  const hiddenList = await service.listNotifications({ limit: 10, include_resolved: true }, (raw) => filterList(localListItems, raw));
  assert.deepEqual(hiddenList.items.map((item) => item.id), ['notification_l2', 'notification_l1']);
  peer.show_agents = true;

  // Disconnecting clears peer unreads, cached notifications, and emits a reset.
  const beforeDrop = receivedChanges.length;
  peerConnected = false;
  onDisconnected(peer.host_id);
  assert.deepEqual(service.mergeUnread([]), []);
  assert.equal(service.notification('workstation:notification_live'), null);
  assert.equal(receivedChanges.slice(beforeDrop).at(-1)?.type, 'reset', 'disconnect emits a reset so open lists clear stale peer items');

  // Same-millisecond tie pagination never skips older records when a non-owner host has many ties.
  peerConnected = true;
  const alphaPeer = { host_id: 'host_alpha', name: 'alpha', show_agents: true } as PeerHost;
  const tieHosts = { peers: () => [alphaPeer, peer], peer: (id: string) => id === alphaPeer.host_id ? alphaPeer : peer, identity: () => ({ name: 'devbox' }) } as unknown as HostService;
  const tieLocal: NotificationRecord[] = [
    remoteRecord('notification_3', '2026-11-25T10:00:00.000Z', { project_id: 'project_here', process_id: 'process_1', session_id: 'session_1', url: '/projects/project_here' }),
    remoteRecord('notification_2', '2026-11-25T10:00:00.000Z', { project_id: 'project_here', process_id: 'process_1', session_id: 'session_1', url: '/projects/project_here' }),
    remoteRecord('notification_1', '2026-11-25T10:00:00.000Z', { project_id: 'project_here', process_id: 'process_1', session_id: 'session_1', url: '/projects/project_here' }),
    remoteRecord('notification_0', '2026-11-25T09:59:59.000Z', { project_id: 'project_here', process_id: 'process_1', session_id: 'session_1', url: '/projects/project_here' })
  ];
  const tieAlpha: NotificationRecord[] = [
    remoteRecord('notification_9', '2026-11-25T10:00:00.000Z', { url: '/projects/project_a' })
  ];
  const tieWorkstation: NotificationRecord[] = [
    remoteRecord('notification_w3', '2026-11-25T10:00:00.000Z', { url: '/projects/project_w' }),
    remoteRecord('notification_w2', '2026-11-25T10:00:00.000Z', { url: '/projects/project_w' }),
    remoteRecord('notification_w1', '2026-11-25T10:00:00.000Z', { url: '/projects/project_w' }),
    remoteRecord('notification_w0', '2026-11-25T09:59:58.000Z', { url: '/projects/project_w' })
  ];
  const tieService = new RemoteClientService(tieHosts, {
    handle() {}, onConnected() {}, onDisconnected() {}, onEvent() {}, emit() {}, connected: () => true,
    request: async (host: string, method: string, params: unknown) => {
      if (method === 'notifications.list') return filterList(host === alphaPeer.host_id ? tieAlpha : tieWorkstation, params);
      return null;
    }
  } as unknown as PeerLinkService, { localProjectFor: () => null, links: () => [] } as unknown as ProjectLinkService, {
    localWorkbench: () => ({ projects: [] }), terminal: { onFrame() {} }, invalidate() {}, notifyRemoteTopics() {},
    notifications: { state: () => ({ unread: [] }), list: (raw: unknown) => filterList(tieLocal, raw), read: () => ({ updated: 0 }), resolve: () => ({ updated: 0 }), onChange() {} }
  } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);
  const seenIds: string[] = [];
  let cursor: string | undefined;
  for (let guard = 0; guard < 10; guard++) {
    const page = await tieService.listNotifications({ limit: 2, include_resolved: true, ...(cursor ? { cursor } : {}) }, (raw) => filterList(tieLocal, raw));
    seenIds.push(...page.items.map((item) => item.id));
    if (!page.next_cursor) break;
    cursor = page.next_cursor;
  }
  assert.deepEqual(seenIds, [
    'workstation:notification_w3', 'workstation:notification_w2', 'workstation:notification_w1',
    'notification_3', 'notification_2', 'notification_1',
    'alpha:notification_9',
    'notification_0', 'workstation:notification_w0'
  ], 'multi-host cursor pagination traverses every tied and older notification in strict order');
  tieService.dispose();

  // Rapid disconnect + reconnect while an earlier notifications.state call is in flight still drains the queued refresh.
  let resolveFirstState: ((value: unknown) => void) | null = null;
  let stateCalls = 0;
  let quickOnConnected: (hostId: string) => void = () => {};
  let quickOnDisconnected: (hostId: string) => void = () => {};
  let quickConnected = true;
  const quickChanges: NotificationChange[] = [];
  const quickService = new RemoteClientService(hosts, {
    handle() {},
    onConnected: (listener: typeof quickOnConnected) => { quickOnConnected = listener; },
    onDisconnected: (listener: typeof quickOnDisconnected) => { quickOnDisconnected = listener; },
    onEvent() {}, emit() {}, connected: () => quickConnected,
    request: async (_host: string, method: string) => {
      if (method === 'workbench.read' || method === 'bots.read') return [];
      if (method === 'notifications.state') {
        stateCalls += 1;
        if (stateCalls === 1) return new Promise((resolve) => { resolveFirstState = resolve; });
        return { unread: [{ process_id: 'process_fresh', project_id: null, count: 1, urgency: 'high', snoozed: false, preview: 'Fresh' }] };
      }
      return null;
    }
  } as unknown as PeerLinkService, { localProjectFor: () => null, links: () => [] } as unknown as ProjectLinkService, {
    localWorkbench: () => ({ projects: [] }), terminal: { onFrame() {} }, terminalSubscriptions: { release: async () => {} },
    invalidate() {}, notifyRemoteTopics() {},
    notifications: { state: () => ({ unread: [] }), list: () => ({ items: [], total: 0, next_cursor: null }), read: () => ({ updated: 0 }), resolve: () => ({ updated: 0 }), onChange: (c: NotificationChange) => quickChanges.push(c) }
  } as unknown as ConstructorParameters<typeof RemoteClientService>[3]);
  quickOnConnected(peer.host_id);
  quickConnected = false;
  quickOnDisconnected(peer.host_id);
  quickConnected = true;
  quickOnConnected(peer.host_id);
  resolveFirstState!({ unread: [{ process_id: 'process_stale', project_id: null, count: 9, urgency: 'low', snoozed: false, preview: 'Stale' }] });
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(stateCalls, 2, 'queued reconnect refresh runs after stale in-flight request settles');
  assert.deepEqual(quickService.mergeUnread([]).map((row) => row.process_id), ['workstation:process_fresh'], 'stale response is discarded and reconnect state wins');
  assert.equal(quickChanges.at(-1)?.type, 'reset', 'reconnect emits reset after fresh unread state loads');
  quickService.dispose();

  service.dispose();
}

function workbenchesOf(service: RemoteClientService): Map<string, ProjectWorkbenchDto[]> {
  return (service as unknown as { workbenches: Map<string, ProjectWorkbenchDto[]> }).workbenches;
}

void sharedTopics().then(sharedBots).then(sharedNotifications).then(() => console.log('remote merge smoke passed'), (error: unknown) => { console.error(error); process.exitCode = 1; });
