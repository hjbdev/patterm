import { computed, onScopeDispose, readonly, ref, shallowRef, watch } from 'vue';
import { topicChanged, topicRead, useTopicRefresh } from './serverQuery';

export type McpHarness = 'claude' | 'codex' | 'opencode' | 'agy';
export const MCP_HARNESSES: readonly McpHarness[] = ['claude', 'codex', 'opencode', 'agy'];
export type McpDeliveryMode = 'codemode' | 'direct';
export type McpToolPolicy = 'allow' | 'ask' | 'deny';

export interface McpToolAnnotations {
  readOnlyHint?: boolean;
  destructiveHint?: boolean;
  idempotentHint?: boolean;
  openWorldHint?: boolean;
}

export interface McpToolPermissionEntry {
  name: string;
  description: string;
  annotations?: McpToolAnnotations;
  default_policy: 'allow' | 'ask';
  override: McpToolPolicy | null;
  effective_policy: McpToolPolicy;
}

export interface McpToolPermissionsView {
  server_key: string;
  server_name: string;
  tools: McpToolPermissionEntry[];
  error: string | null;
}

export interface McpSignInPending { authorization_url: string; redirect_uri: string; loopback: boolean }
export interface McpSignInState { signed_in: boolean; expires_at: string | null; pending: McpSignInPending | null }

interface McpServerCommon {
  id: string;
  name: string;
  harnesses: McpHarness[];
  enabled: boolean;
  delivery: McpDeliveryMode;
  override_count: number;
  created_at: string;
  updated_at: string;
  sign_in: McpSignInState | null;
}
export interface McpStdioServer extends McpServerCommon {
  transport: 'stdio';
  command: string;
  args: string[];
  env: Record<string, string>;
}
export interface McpHttpServer extends McpServerCommon {
  transport: 'http';
  url: string;
  headers: Record<string, string>;
  auth: 'none' | 'oauth';
  oauth_client_id: string | null;
  oauth_client_secret: string | null;
  oauth_scopes: string | null;
}
export type McpServerView = McpStdioServer | McpHttpServer;
export type McpRedirectMode = 'origin' | 'loopback';

export interface McpImportResult {
  added: { name: string; from: McpHarness[] }[];
  skipped: { harness: string | null; name: string; reason: string }[];
}
export interface McpTestResult { ok: boolean; tools: string[]; error: string | null }
export type McpTestState = { status: 'running' } | { status: 'done'; result: McpTestResult };

export interface KeyValueRow { key: string; value: string }
export interface McpServerDraft {
  id: string | null;
  name: string;
  transport: 'stdio' | 'http';
  url: string;
  auth: 'none' | 'oauth';
  headers: KeyValueRow[];
  oauthClientId: string;
  oauthClientSecret: string;
  oauthScopes: string;
  command: string;
  args: string;
  env: KeyValueRow[];
  harnesses: McpHarness[];
  enabled: boolean;
  delivery: McpDeliveryMode;
}

export function errorMessage(caught: unknown): string {
  return caught instanceof Error ? caught.message : String(caught);
}

function call<T>(tool: string, args: Record<string, unknown> = {}, host?: string | null): Promise<T> {
  return window.patterm.call(tool, args, host ?? undefined) as Promise<T>;
}

// One list is shared by every view of this host. Other clients catch up
// through the change that saving and sign-in announce.
const servers = shallowRef<McpServerView[]>([]);
const pattermOverrideCount = ref(0);
const redirect = ref<McpRedirectMode>('loopback');
const loaded = ref(false);
const listError = ref('');
const tests = shallowRef<Record<string, McpTestState>>({});
let listReads = 0;

// Cached until the list next changes. A slower, older read never replaces a
// newer one.
export function loadMcpServers(): Promise<void> {
  const read = ++listReads;
  // A pending sign-in expires on the server without an announcement, so a
  // list that shows one is read again each time.
  return topicRead('mcp-servers', ['mcp_servers_list'], () => call<{ servers: McpServerView[]; patterm_override_count?: number; redirect: McpRedirectMode }>('mcp_servers_list'),
    (list) => list.servers.some((server) => server.sign_in?.pending))
    .then((value) => {
      if (read !== listReads) return;
      servers.value = value.servers;
      pattermOverrideCount.value = value.patterm_override_count ?? 0;
      redirect.value = value.redirect;
      listError.value = '';
    })
    .catch((caught) => { if (read === listReads) listError.value = errorMessage(caught); })
    .finally(() => { loaded.value = true; });
}

// Reads the list again after this client changed it.
function reloadMcpServers(): Promise<void> {
  topicChanged('mcp-servers');
  return loadMcpServers();
}

export function useMcpServers(host?: string | null) {
  if (!host) {
    useTopicRefresh(['mcp-servers'], () => void loadMcpServers());
    void loadMcpServers();
    return {
      servers: computed(() => servers.value),
      pattermOverrideCount: readonly(pattermOverrideCount),
      redirect: readonly(redirect),
      loaded: readonly(loaded),
      error: readonly(listError),
      tests: computed(() => tests.value),
      save: (draft: McpServerDraft) => saveMcpServer(draft),
      setEnabled: (server: McpServerView, enabled: boolean) => setMcpServerEnabled(server, enabled),
      remove: (id: string) => deleteMcpServer(id),
      importAll: () => importMcpServers(),
      test: (id: string) => testMcpServer(id),
      startSignIn: (id: string, via: 'auto' | 'loopback' = 'auto') => startMcpSignIn(id, via),
      completeSignIn: (url: string) => completeMcpSignIn(url),
      cancelSignIn: (id: string) => cancelMcpSignIn(id),
      signOut: (id: string) => signOutMcpServer(id),
      listToolPermissions: (serverKey: string, refresh = false) => call<McpToolPermissionsView>('mcp_tool_permissions_list', { server_key: serverKey, refresh }),
      setToolPermission: async (serverKey: string, toolName: string, policy: McpToolPolicy | null): Promise<void> => {
        await call('mcp_tool_permissions_set', { server_key: serverKey, tool_name: toolName, policy });
        await reloadMcpServers();
      }
    };
  }
  const remoteServers = shallowRef<McpServerView[]>([]);
  const remotePattermOverrideCount = ref(0);
  const remoteRedirect = ref<McpRedirectMode>('loopback');
  const remoteLoaded = ref(false);
  const remoteError = ref('');
  const remoteTests = shallowRef<Record<string, McpTestState>>({});
  let remoteReads = 0;
  let pendingReads = 0;
  let disposed = false;
  let timer: ReturnType<typeof setInterval> | null = null;

  const clearPoll = (): void => {
    if (timer) {
      clearInterval(timer);
      timer = null;
    }
  };
  const loadRemote = (): Promise<void> => {
    if (disposed) return Promise.resolve();
    const read = ++remoteReads;
    pendingReads++;
    return call<{ servers: McpServerView[]; patterm_override_count?: number; redirect: McpRedirectMode }>('mcp_servers_list', {}, host)
      .then((value) => {
        if (disposed || read !== remoteReads) return;
        remoteServers.value = value.servers;
        remotePattermOverrideCount.value = value.patterm_override_count ?? 0;
        remoteRedirect.value = value.redirect;
        remoteError.value = '';
      })
      .catch((caught) => { if (!disposed && read === remoteReads) remoteError.value = errorMessage(caught); })
      .finally(() => {
        pendingReads--;
        remoteLoaded.value = true;
      });
  };
  const syncPoll = (list: McpServerView[]): void => {
    const active = !disposed && list.some((server) => Boolean(server.sign_in?.pending));
    if (active && !timer) {
      timer = setInterval(() => { if (pendingReads === 0) void loadRemote(); }, 2000);
    } else if (!active) {
      clearPoll();
    }
  };
  watch(remoteServers, syncPoll);
  onScopeDispose(() => {
    disposed = true;
    clearPoll();
  });
  void loadRemote();

  return {
    servers: computed(() => remoteServers.value),
    pattermOverrideCount: readonly(remotePattermOverrideCount),
    redirect: readonly(remoteRedirect),
    loaded: readonly(remoteLoaded),
    error: readonly(remoteError),
    tests: computed(() => remoteTests.value),
    save: async (draft: McpServerDraft): Promise<McpServerView> => {
      const saved = await call<McpServerView>('mcp_servers_save', payloadFromDraft(draft), host);
      await loadRemote();
      return saved;
    },
    setEnabled: async (server: McpServerView, enabled: boolean): Promise<void> => {
      await call('mcp_servers_save', { ...payloadFromDraft(draftFromServer(server)), enabled }, host);
      await loadRemote();
    },
    remove: async (id: string): Promise<void> => {
      await call('mcp_servers_delete', { id }, host);
      const { [id]: _removed, ...rest } = remoteTests.value;
      remoteTests.value = rest;
      await loadRemote();
    },
    importAll: async (): Promise<McpImportResult> => {
      const result = await call<McpImportResult>('mcp_servers_import', {}, host);
      await loadRemote();
      return result;
    },
    test: async (id: string): Promise<void> => {
      remoteTests.value = { ...remoteTests.value, [id]: { status: 'running' } };
      let result: McpTestResult;
      try {
        result = await call<McpTestResult>('mcp_servers_test', { id }, host);
      } catch (caught) {
        result = { ok: false, tools: [], error: errorMessage(caught) };
      }
      remoteTests.value = { ...remoteTests.value, [id]: { status: 'done', result } };
    },
    startSignIn: async (id: string, via: 'auto' | 'loopback' = 'auto'): Promise<void> => {
      const started = await call<{ authorization_url: string | null; signed_in: boolean }>('mcp_servers_signin_start', { id, via }, host);
      if (started.authorization_url) openSignInPage(started.authorization_url);
      await loadRemote();
    },
    completeSignIn: async (url: string): Promise<string> => {
      const result = await call<{ server_id: string; name: string }>('mcp_servers_signin_complete', { url: url.trim() }, host);
      await loadRemote();
      return result.name;
    },
    cancelSignIn: async (id: string): Promise<void> => {
      await call('mcp_servers_signin_cancel', { id }, host);
      await loadRemote();
    },
    signOut: async (id: string): Promise<void> => {
      await call('mcp_servers_signout', { id }, host);
      await loadRemote();
    },
    listToolPermissions: (serverKey: string, refresh = false) => call<McpToolPermissionsView>('mcp_tool_permissions_list', { server_key: serverKey, refresh }, host),
    setToolPermission: async (serverKey: string, toolName: string, policy: McpToolPolicy | null): Promise<void> => {
      await call('mcp_tool_permissions_set', { server_key: serverKey, tool_name: toolName, policy }, host);
      await loadRemote();
    }
  };
}

export async function saveMcpServer(draft: McpServerDraft): Promise<McpServerView> {
  const saved = await call<McpServerView>('mcp_servers_save', payloadFromDraft(draft));
  await reloadMcpServers();
  return saved;
}

export async function setMcpServerEnabled(server: McpServerView, enabled: boolean): Promise<void> {
  await call('mcp_servers_save', { ...payloadFromDraft(draftFromServer(server)), enabled });
  await reloadMcpServers();
}

export async function deleteMcpServer(id: string): Promise<void> {
  await call('mcp_servers_delete', { id });
  const { [id]: _removed, ...rest } = tests.value;
  tests.value = rest;
  await reloadMcpServers();
}

export async function importMcpServers(): Promise<McpImportResult> {
  const result = await call<McpImportResult>('mcp_servers_import');
  await reloadMcpServers();
  return result;
}

export async function testMcpServer(id: string): Promise<void> {
  tests.value = { ...tests.value, [id]: { status: 'running' } };
  let result: McpTestResult;
  try {
    result = await call<McpTestResult>('mcp_servers_test', { id });
  } catch (caught) {
    result = { ok: false, tools: [], error: errorMessage(caught) };
  }
  tests.value = { ...tests.value, [id]: { status: 'done', result } };
}

// Opens the service's sign-in page. With `loopback`, the service sends the
// browser to a local address that the user pastes back into Patterm.
export async function startMcpSignIn(id: string, via: 'auto' | 'loopback' = 'auto'): Promise<void> {
  const started = await call<{ authorization_url: string | null; signed_in: boolean }>('mcp_servers_signin_start', { id, via });
  if (started.authorization_url) openSignInPage(started.authorization_url);
  await reloadMcpServers();
}

export function openSignInPage(url: string): void {
  window.open(url, '_blank', 'noopener,noreferrer');
}

export async function completeMcpSignIn(url: string): Promise<string> {
  const result = await call<{ server_id: string; name: string }>('mcp_servers_signin_complete', { url: url.trim() });
  await reloadMcpServers();
  return result.name;
}

export async function cancelMcpSignIn(id: string): Promise<void> {
  await call('mcp_servers_signin_cancel', { id });
  await reloadMcpServers();
}

export async function signOutMcpServer(id: string): Promise<void> {
  await call('mcp_servers_signout', { id });
  await reloadMcpServers();
}

export function newMcpServerDraft(): McpServerDraft {
  return {
    id: null,
    name: '',
    transport: 'http',
    url: '',
    auth: 'oauth',
    headers: [],
    oauthClientId: '',
    oauthClientSecret: '',
    oauthScopes: '',
    command: '',
    args: '',
    env: [],
    harnesses: [...MCP_HARNESSES],
    enabled: true,
    delivery: 'codemode'
  };
}

function rowsFromRecord(record: Record<string, string>): KeyValueRow[] {
  return Object.entries(record).map(([key, value]) => ({ key, value }));
}

function recordFromRows(rows: KeyValueRow[]): Record<string, string> {
  const record: Record<string, string> = {};
  for (const row of rows) {
    const key = row.key.trim();
    if (key) record[key] = row.value;
  }
  return record;
}

export function draftFromServer(server: McpServerView): McpServerDraft {
  const draft = { ...newMcpServerDraft(), id: server.id, name: server.name, transport: server.transport, harnesses: [...server.harnesses], enabled: server.enabled, delivery: server.delivery ?? 'codemode' };
  if (server.transport === 'http') {
    return {
      ...draft,
      url: server.url,
      auth: server.auth,
      headers: rowsFromRecord(server.headers),
      oauthClientId: server.oauth_client_id ?? '',
      oauthClientSecret: server.oauth_client_secret ?? '',
      oauthScopes: server.oauth_scopes ?? ''
    };
  }
  return { ...draft, command: server.command, args: server.args.join('\n'), env: rowsFromRecord(server.env) };
}

const optional = (value: string): string | null => value.trim() || null;

// Arguments are one per line, so an argument can contain spaces.
export function payloadFromDraft(draft: McpServerDraft): Record<string, unknown> {
  const common = {
    ...(draft.id ? { id: draft.id } : {}),
    name: draft.name.trim(),
    harnesses: [...draft.harnesses],
    enabled: draft.enabled,
    delivery: draft.delivery
  };
  if (draft.transport === 'http') {
    return {
      ...common,
      transport: 'http',
      url: draft.url.trim(),
      headers: recordFromRows(draft.headers),
      auth: draft.auth,
      oauth_client_id: draft.auth === 'oauth' ? optional(draft.oauthClientId) : null,
      oauth_client_secret: draft.auth === 'oauth' ? optional(draft.oauthClientSecret) : null,
      oauth_scopes: draft.auth === 'oauth' ? optional(draft.oauthScopes) : null
    };
  }
  return {
    ...common,
    transport: 'stdio',
    command: draft.command.trim(),
    args: draft.args.split(/\r?\n/).filter((line) => line.trim()),
    env: recordFromRows(draft.env)
  };
}

export function mcpServerSummary(server: McpServerView): string {
  return server.transport === 'http' ? server.url : [server.command, ...server.args].join(' ');
}

export type McpSignInStatus = 'signed-in' | 'signed-out' | 'pending' | null;

export function mcpSignInStatus(server: McpServerView): McpSignInStatus {
  if (!server.sign_in) return null;
  if (server.sign_in.pending) return 'pending';
  return server.sign_in.signed_in ? 'signed-in' : 'signed-out';
}
