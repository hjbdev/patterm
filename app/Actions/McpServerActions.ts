import { z } from 'zod';
import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import type { McpToolAnnotations, McpToolDescriptor } from '../MCP/ToolRegistry';
import { MCP_TOOL_POLICIES, type McpHttpServer, type McpServer, type McpServerRegistry, type McpToolPolicy } from '../Services/McpServerRegistry';
import type { McpOAuthService, McpSignInStatus } from '../Services/McpOAuthService';
import type { McpServerImportService } from '../Services/McpServerImportService';
import type { McpHelperCaller, McpServerSocketHandlers } from '../MCP/McpSocketServer';
import type { McpHelperAccess } from '../MCP/McpHelperAccess';
import type { McpHubService } from '../Services/McpHubService';
import { defaultToolPolicy, PATTERM_SERVER_KEY } from '../Services/McpPermissionGate';

const TEST_TIMEOUT_MS = 20_000;

const idInput = z.object({ id: z.string().min(1).max(200) }).strict();
const signInInput = z.object({ id: z.string().min(1).max(200), via: z.enum(['auto', 'loopback']).default('auto') }).strict();
const urlInput = z.object({ url: z.string().trim().min(1).max(8192) }).strict();
const permissionsListInput = z.object({
  server_key: z.string().min(1).max(200),
  refresh: z.boolean().default(false)
}).strict();
const permissionsSetInput = z.object({
  server_key: z.string().min(1).max(200),
  tool_name: z.string().min(1).max(200),
  policy: z.enum(MCP_TOOL_POLICIES).nullable()
}).strict();

export type McpServerView = McpServer & { sign_in: McpSignInStatus | null; override_count: number };

export interface McpServerList {
  servers: McpServerView[];
  patterm_override_count: number;
  // Where sign-in redirects land when no fallback is chosen.
  redirect: 'origin' | 'loopback';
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

export interface McpServerTestResult {
  ok: boolean;
  tools: string[];
  error: string | null;
}

// Settings → MCP servers: the registry, sign-in, import, and connection tests.
export class McpServerActions {
  constructor(
    private readonly registry: McpServerRegistry,
    private readonly oauth: McpOAuthService,
    private readonly importer: McpServerImportService,
    private readonly options: {
      redirectsToOrigin: boolean;
      env?: NodeJS.ProcessEnv;
      onChanged?: () => void;
      hub?: McpHubService;
      pattermTools?: () => McpToolDescriptor[];
    } = { redirectsToOrigin: false }
  ) {}

  list(): McpServerList {
    const counts = new Map<string, number>();
    for (const rule of this.registry.listToolPermissions()) {
      counts.set(rule.server_key, (counts.get(rule.server_key) ?? 0) + 1);
    }
    return {
      servers: this.registry.list().map((server) => ({
        ...server,
        sign_in: server.transport === 'http' && server.auth === 'oauth' ? this.oauth.status(server.id) : null,
        override_count: counts.get(server.id) ?? 0
      })),
      patterm_override_count: counts.get(PATTERM_SERVER_KEY) ?? 0,
      redirect: this.options.redirectsToOrigin ? 'origin' : 'loopback'
    };
  }

  save(raw: unknown): McpServerView {
    const saved = this.registry.save(raw);
    // A changed endpoint drops its credentials; drop a sign-in in progress too.
    if (saved.transport !== 'http' || saved.auth !== 'oauth') this.oauth.cancelSignIn(saved.id);
    this.options.hub?.invalidate(saved.id);
    this.options.onChanged?.();
    return this.view(saved);
  }

  delete(raw: unknown): { deleted: boolean } {
    const { id } = idInput.parse(raw);
    this.oauth.cancelSignIn(id);
    this.options.hub?.invalidate(id);
    const result = this.registry.delete(id);
    this.options.onChanged?.();
    return result;
  }

  import(): ReturnType<McpServerImportService['import']> {
    const result = this.importer.import();
    if (result.added.length > 0) this.options.onChanged?.();
    return result;
  }

  startSignIn(raw: unknown) {
    const input = signInInput.parse(raw);
    return this.oauth.startSignIn(input.id, input.via);
  }

  async completeSignIn(raw: unknown) {
    const result = await this.oauth.completeSignIn(urlInput.parse(raw).url);
    this.options.hub?.invalidate(result.server_id);
    return result;
  }

  cancelSignIn(raw: unknown): { cancelled: true } {
    this.oauth.cancelSignIn(idInput.parse(raw).id);
    this.options.onChanged?.();
    return { cancelled: true };
  }

  signOut(raw: unknown) {
    const id = idInput.parse(raw).id;
    this.options.hub?.invalidate(id);
    return this.oauth.signOut(id);
  }

  // A pasted address from a failed Patterm MCP sign-in redirect. Anything else
  // is left for normal pasting.
  async pasteCallback(raw: unknown): Promise<{ handled: false } | { handled: true; kind: 'patterm'; name?: string }> {
    const { url } = urlInput.parse(raw);
    if (this.oauth.matches(url)) {
      const { server_id, name } = await this.oauth.completeSignIn(url);
      this.options.hub?.invalidate(server_id);
      return { handled: true, kind: 'patterm', name };
    }
    return { handled: false };
  }

  async listToolPermissions(raw: unknown): Promise<McpToolPermissionsView> {
    const { server_key: serverKey, refresh } = permissionsListInput.parse(raw);
    const overrides = new Map(this.registry.listToolPermissions(serverKey).map((rule) => [rule.tool_name, rule.policy]));
    if (serverKey === PATTERM_SERVER_KEY) {
      const tools = (this.options.pattermTools?.() ?? [])
        .filter((tool) => tool.name !== 'execute')
        .map((tool): McpToolPermissionEntry => {
          const fallback = defaultToolPolicy(PATTERM_SERVER_KEY, tool.annotations);
          const override = overrides.get(tool.name) ?? null;
          return {
            name: tool.name,
            description: tool.description,
            ...(tool.annotations ? { annotations: tool.annotations } : {}),
            default_policy: fallback,
            override,
            effective_policy: override ?? fallback
          };
        });
      return { server_key: PATTERM_SERVER_KEY, server_name: 'Patterm', tools, error: null };
    }
    const server = this.registry.get(serverKey);
    let discovered: Array<{ name: string; description: string; annotations?: McpToolAnnotations }> = [];
    let error: string | null = null;
    if (this.options.hub && server.enabled) {
      try {
        discovered = await this.options.hub.listTools(server.id, { refresh });
      } catch (caught) {
        error = caught instanceof Error ? caught.message : String(caught);
        discovered = this.options.hub.cachedTools(server.id) ?? [];
      }
    } else if (this.options.hub) {
      discovered = this.options.hub.cachedTools(server.id) ?? [];
    }
    const byName = new Map<string, McpToolPermissionEntry>();
    for (const tool of discovered) {
      const fallback = defaultToolPolicy(server.id, tool.annotations);
      const override = overrides.get(tool.name) ?? null;
      byName.set(tool.name, {
        name: tool.name,
        description: tool.description,
        ...(tool.annotations ? { annotations: tool.annotations } : {}),
        default_policy: fallback,
        override,
        effective_policy: override ?? fallback
      });
    }
    for (const [toolName, override] of overrides) {
      if (byName.has(toolName)) continue;
      byName.set(toolName, {
        name: toolName,
        description: '',
        default_policy: defaultToolPolicy(server.id, undefined),
        override,
        effective_policy: override
      });
    }
    const tools = [...byName.values()].sort((a, b) => a.name.localeCompare(b.name, 'en'));
    return { server_key: server.id, server_name: server.name, tools, error };
  }

  setToolPermission(raw: unknown): { ok: true; server_key: string; tool_name: string; policy: McpToolPolicy | null } {
    const input = permissionsSetInput.parse(raw);
    if (input.server_key !== PATTERM_SERVER_KEY) this.registry.get(input.server_key);
    this.registry.setToolPermission(input.server_key, input.tool_name, input.policy);
    this.options.onChanged?.();
    return { ok: true, server_key: input.server_key, tool_name: input.tool_name, policy: input.policy };
  }

  async test(raw: unknown): Promise<McpServerTestResult> {
    const server = this.registry.get(idInput.parse(raw).id);
    const client = new Client({ name: 'patterm-settings', version: '0.1.0' });
    let stderr = '';
    const transport = server.transport === 'http'
      ? new StreamableHTTPClientTransport(new URL(server.url), { requestInit: { headers: await this.oauth.headers(server.id) } })
      : new StdioClientTransport({ command: server.command, args: server.args, env: { ...stringEnv(this.options.env ?? process.env), ...server.env }, stderr: 'pipe' });
    if (transport instanceof StdioClientTransport) transport.stderr?.on('data', (chunk: Buffer) => { stderr = (stderr + chunk.toString('utf8')).slice(-2000); });
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const tools = await Promise.race([
        (async () => {
          await client.connect(transport);
          const names: string[] = [];
          let cursor: string | undefined;
          do {
            const page = await client.listTools(cursor ? { cursor } : {});
            names.push(...page.tools.map((tool) => tool.name));
            cursor = page.nextCursor;
          } while (cursor && names.length < 1000);
          return names;
        })(),
        new Promise<never>((_resolve, reject) => { timer = setTimeout(() => reject(new Error('The server did not answer within 20 seconds')), TEST_TIMEOUT_MS); })
      ]);
      // A server redeployed without tools/list_changed would otherwise keep
      // serving agents its old catalogue until the connection closes.
      const hub = this.options.hub;
      if (server.enabled && hub) {
        const listed = await hub.listTools(server.id, { refresh: true }).catch(() => null);
        // A connection to an older process, such as a stdio server upgraded
        // on disk, still lists the old tools: reconnect.
        if (listed?.map((tool) => tool.name).join('\n') !== tools.join('\n')) {
          hub.invalidate(server.id);
          await hub.listTools(server.id).catch(() => undefined);
        }
        this.options.onChanged?.();
      }
      return { ok: true, tools, error: null };
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      const detail = stderr.trim().split('\n').slice(-3).join('\n');
      return { ok: false, tools: [], error: detail ? `${message}\n${detail}` : message };
    } finally {
      if (timer) clearTimeout(timer);
      await client.close().catch(() => undefined);
    }
  }

  socketHandlers(access: McpHelperAccess): McpServerSocketHandlers {
    // A helper gets only enabled servers for active agents.
    const allowed = (serverId: string, caller: McpHelperCaller): McpServer => {
      const server = this.registry.get(serverId);
      access.harness(caller);
      if (!server.enabled) throw new Error(`${server.name} is not enabled for this agent`);
      return server;
    };
    const remote = (serverId: string, caller: McpHelperCaller): McpHttpServer => {
      const server = allowed(serverId, caller);
      if (server.transport !== 'http') throw new Error(`${server.name} is not a remote server`);
      return server;
    };
    return {
      authorizeRemote: (serverId, caller) => { remote(serverId, caller); },
      headers: (serverId, rejected, caller) => {
        allowed(serverId, caller);
        return this.oauth.headers(serverId, rejected);
      },
      endpoint: async (serverId, rejected, caller) => {
        const server = remote(serverId, caller);
        return { url: server.url, headers: await this.oauth.headers(serverId, rejected) };
      },
      exec: (serverId, caller) => {
        const server = allowed(serverId, caller);
        if (server.transport !== 'stdio') throw new Error(`${server.name} is not a local server`);
        return { command: server.command, args: server.args, env: server.env };
      }
    };
  }

  private view(server: McpServer): McpServerView {
    return {
      ...server,
      sign_in: server.transport === 'http' && server.auth === 'oauth' ? this.oauth.status(server.id) : null,
      override_count: this.registry.listToolPermissions(server.id).length
    };
  }
}

function stringEnv(env: NodeJS.ProcessEnv): Record<string, string> {
  return Object.fromEntries(Object.entries(env).filter((entry): entry is [string, string] => typeof entry[1] === 'string'));
}
