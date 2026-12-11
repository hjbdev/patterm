import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import type { McpToolAnnotations } from '../MCP/ToolRegistry';
import { withEnv } from '../Platform/Environment';
import { resolveCommand } from '../Platform/Executable';
import type { McpOAuthService } from './McpOAuthService';
import type { McpHttpServer, McpServer, McpServerRegistry } from './McpServerRegistry';

export interface ExternalMcpTool {
  name: string;
  description: string;
  inputSchema: Record<string, unknown>;
  annotations?: McpToolAnnotations;
}

export interface ExternalMcpImage {
  data: string;
  mimeType: string;
}

export interface ExternalMcpCallResult {
  value: unknown;
  images: ExternalMcpImage[];
}

export interface PooledMcpClient {
  client: Client;
  server: McpServer;
  tools: ExternalMcpTool[] | null;
  activeCalls: number;
  lastUsedAt: number;
  closed: boolean;
}

type PooledClient = PooledMcpClient;

const CONNECT_TIMEOUT_MS = 20_000;
const STDIO_IDLE_MS = 5 * 60_000;
const REAP_INTERVAL_MS = 60_000;
const MAX_TOOLS_PER_SERVER = 1000;

// Pools lazy MCP client connections for external servers configured in Patterm,
// caches their tool catalogues, and refreshes OAuth headers transparently.
export class McpHubService {
  private readonly clients = new Map<string, PooledClient>();
  private readonly connecting = new Map<string, Promise<PooledClient>>();
  private readonly catalogues = new Map<string, ExternalMcpTool[]>();
  private readonly listing = new Map<string, Promise<ExternalMcpTool[]>>();
  // Replaced connections, closed once their last call finishes.
  private readonly retired = new Set<PooledClient>();
  private readonly reaper: NodeJS.Timeout;

  constructor(
    private readonly registry: McpServerRegistry,
    private readonly oauth: Pick<McpOAuthService, 'headers'>,
    private readonly options: {
      env?: NodeJS.ProcessEnv;
      onCatalogChanged?: (serverId: string) => void;
      log?: (event: string, data: Record<string, unknown>) => void;
      connectTimeoutMs?: number;
      stdioIdleMs?: number;
    } = {}
  ) {
    const idleMs = options.stdioIdleMs ?? STDIO_IDLE_MS;
    this.reaper = setInterval(() => {
      const cutoff = Date.now() - idleMs;
      for (const [id, entry] of [...this.clients.entries()]) {
        if (entry.server.transport === 'stdio' && entry.activeCalls === 0 && entry.lastUsedAt < cutoff) {
          void this.closeClient(id, entry);
        }
      }
      for (const entry of this.retired) {
        if (entry.activeCalls === 0) {
          this.retired.delete(entry);
          void this.closeClient(entry.server.id, entry);
        }
      }
    }, Math.min(REAP_INTERVAL_MS, Math.max(1000, Math.floor(idleMs / 2))));
    this.reaper.unref();
  }

  cachedTools(serverId: string): ExternalMcpTool[] | null {
    return this.catalogues.get(serverId) ?? null;
  }

  async listTools(serverId: string, options: { refresh?: boolean } = {}): Promise<ExternalMcpTool[]> {
    const existing = this.clients.get(serverId);
    if (!options.refresh && existing && !existing.closed && existing.tools) {
      return existing.tools;
    }
    const inflight = this.listing.get(serverId);
    if (inflight && !options.refresh) return inflight;
    const work = this.fetchTools(serverId).finally(() => {
      if (this.listing.get(serverId) === work) this.listing.delete(serverId);
    });
    this.listing.set(serverId, work);
    return work;
  }

  // Acquires a live connection and guarantees the returned tool descriptor
  // (including its annotations) came from that exact connection.
  async prepareCall(
    serverId: string,
    toolName: string
  ): Promise<{ entry: PooledMcpClient; tool: ExternalMcpTool | null; available: string[] }> {
    const entry = await this.getClient(serverId);
    entry.lastUsedAt = Date.now();
    const tools = entry.tools ?? await this.fetchToolsOn(serverId, entry);
    const tool = tools.find((candidate) => candidate.name === toolName) ?? null;
    return { entry, tool, available: tools.map((candidate) => candidate.name) };
  }

  async dispatchCall(
    entry: PooledMcpClient,
    toolName: string,
    args: Record<string, unknown>,
    signal?: AbortSignal
  ): Promise<ExternalMcpCallResult> {
    if (entry.closed) {
      throw new Error(`${entry.server.name} disconnected before ${toolName} could run`);
    }
    entry.lastUsedAt = Date.now();
    try {
      const response = await entry.client.callTool(
        { name: toolName, arguments: args },
        signal ? { signal } : undefined
      );
      entry.lastUsedAt = Date.now();
      return parseCallToolResponse(response, entry.server.name, toolName);
    } catch (error) {
      if (entry.closed || isTransportClosedError(error)) {
        await this.closeClient(entry.server.id, entry);
      }
      throw error;
    }
  }

  async callTool(serverId: string, toolName: string, args: Record<string, unknown>, signal?: AbortSignal): Promise<ExternalMcpCallResult> {
    const entry = await this.getClient(serverId);
    return this.dispatchCall(entry, toolName, args, signal);
  }

  invalidate(serverId: string): void {
    this.catalogues.delete(serverId);
    this.listing.delete(serverId);
    const existing = this.clients.get(serverId);
    if (existing) void this.closeClient(serverId, existing);
  }

  // Sends new calls to a fresh connection and lets calls in flight finish on
  // the old one, for a server whose open connection is out of date.
  retire(serverId: string): void {
    this.catalogues.delete(serverId);
    this.listing.delete(serverId);
    const existing = this.clients.get(serverId);
    if (!existing) return;
    this.clients.delete(serverId);
    if (existing.activeCalls === 0) void this.closeClient(serverId, existing);
    else this.retired.add(existing);
  }

  async dispose(): Promise<void> {
    clearInterval(this.reaper);
    const closing = [...this.clients.entries(), ...[...this.retired].map((entry) => [entry.server.id, entry] as const)]
      .map(([id, entry]) => this.closeClient(id, entry));
    this.clients.clear();
    this.retired.clear();
    this.connecting.clear();
    this.catalogues.clear();
    this.listing.clear();
    await Promise.allSettled(closing);
  }

  private async fetchTools(serverId: string): Promise<ExternalMcpTool[]> {
    const entry = await this.getClient(serverId);
    return this.fetchToolsOn(serverId, entry);
  }

  private async fetchToolsOn(serverId: string, entry: PooledClient): Promise<ExternalMcpTool[]> {
    entry.lastUsedAt = Date.now();
    const tools: ExternalMcpTool[] = [];
    let cursor: string | undefined;
    try {
      do {
        const page = await entry.client.listTools(cursor ? { cursor } : {});
        for (const tool of page.tools) {
          tools.push({
            name: tool.name,
            description: tool.description ?? '',
            inputSchema: (tool.inputSchema && typeof tool.inputSchema === 'object'
              ? tool.inputSchema
              : { type: 'object' }) as Record<string, unknown>,
            ...(tool.annotations ? { annotations: cleanAnnotations(tool.annotations) } : {})
          });
        }
        cursor = page.nextCursor;
      } while (cursor && tools.length < MAX_TOOLS_PER_SERVER);
      entry.lastUsedAt = Date.now();
      if (!entry.closed) {
        entry.tools = tools;
        this.catalogues.set(serverId, tools);
      }
      return tools;
    } catch (error) {
      if (entry.closed || isTransportClosedError(error)) {
        await this.closeClient(serverId, entry);
      }
      throw error;
    }
  }

  private async getClient(serverId: string): Promise<PooledClient> {
    const existing = this.clients.get(serverId);
    if (existing && !existing.closed) return existing;
    const inflight = this.connecting.get(serverId);
    if (inflight) return inflight;
    const work = this.connect(serverId).finally(() => {
      if (this.connecting.get(serverId) === work) this.connecting.delete(serverId);
    });
    this.connecting.set(serverId, work);
    return work;
  }

  private async connect(serverId: string): Promise<PooledClient> {
    const server = this.registry.get(serverId);
    if (!server.enabled) throw new Error(`MCP server ${server.name} is disabled`);
    const client = new Client(
      { name: 'patterm-hub', version: '0.1.0' },
      {
        listChanged: {
          tools: {
            autoRefresh: false,
            onChanged: () => {
              const current = this.clients.get(serverId);
              if (current) current.tools = null;
              this.catalogues.delete(serverId);
              this.options.onCatalogChanged?.(serverId);
            }
          }
        }
      }
    );
    let stderr = '';
    const transport = server.transport === 'http'
      ? this.httpTransport(server)
      : this.stdioTransport(server, (chunk) => { stderr = (stderr + chunk).slice(-2000); });
    const entry: PooledClient = { client, server, tools: null, activeCalls: 0, lastUsedAt: Date.now(), closed: false };
    client.onclose = () => {
      entry.closed = true;
      entry.tools = null;
      if (this.clients.get(serverId) === entry) {
        this.clients.delete(serverId);
        this.catalogues.delete(serverId);
      }
    };
    const timeoutMs = this.options.connectTimeoutMs ?? CONNECT_TIMEOUT_MS;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        client.connect(transport),
        new Promise<never>((_resolve, reject) => {
          timer = setTimeout(() => reject(new Error(`${server.name} did not answer within ${Math.round(timeoutMs / 1000)} seconds`)), timeoutMs);
        })
      ]);
      this.clients.set(serverId, entry);
      this.options.log?.('hub.connected', { serverId, name: server.name, transport: server.transport });
      return entry;
    } catch (error) {
      entry.closed = true;
      await client.close().catch(() => undefined);
      const message = error instanceof Error ? error.message : String(error);
      const detail = stderr.trim().split('\n').slice(-3).join('\n');
      throw new Error(detail ? `${server.name}: ${message}\n${detail}` : `${server.name}: ${message}`);
    } finally {
      if (timer) clearTimeout(timer);
    }
  }

  private httpTransport(server: McpHttpServer): StreamableHTTPClientTransport {
    const withHeaders = (init: RequestInit | undefined, headers: Record<string, string>): RequestInit => {
      const merged = new Headers(init?.headers);
      for (const [key, value] of Object.entries(headers)) merged.set(key, value);
      return { ...init, headers: merged };
    };
    return new StreamableHTTPClientTransport(new URL(server.url), {
      fetch: async (input, init) => {
        let headers = await this.oauth.headers(server.id);
        let response = await fetch(input, withHeaders(init, headers));
        const token = headers.Authorization;
        if (response.status === 401 && token) {
          headers = await this.oauth.headers(server.id, token.replace(/^Bearer\s+/i, ''));
          if (headers.Authorization && headers.Authorization !== token) {
            response = await fetch(input, withHeaders(init, headers));
          }
        }
        return response;
      }
    });
  }

  private stdioTransport(server: Extract<McpServer, { transport: 'stdio' }>, onStderr: (chunk: string) => void): StdioClientTransport {
    const baseEnv = stringEnv(this.options.env ?? process.env);
    const mergedEnv = withEnv(baseEnv, server.env);
    const run = resolveCommand(server.command, server.args, mergedEnv);
    const transport = new StdioClientTransport({
      command: run.command,
      args: run.args,
      env: stringEnv(mergedEnv),
      stderr: 'pipe'
    });
    transport.stderr?.on('data', (chunk: Buffer) => onStderr(chunk.toString('utf8')));
    return transport;
  }

  private async closeClient(serverId: string, entry: PooledClient): Promise<void> {
    entry.closed = true;
    entry.tools = null;
    if (this.clients.get(serverId) === entry) {
      this.clients.delete(serverId);
      this.catalogues.delete(serverId);
    }
    await entry.client.close().catch(() => undefined);
  }
}

function cleanAnnotations(raw: Record<string, unknown>): McpToolAnnotations {
  const result: McpToolAnnotations = {};
  if (typeof raw.readOnlyHint === 'boolean') result.readOnlyHint = raw.readOnlyHint;
  if (typeof raw.destructiveHint === 'boolean') result.destructiveHint = raw.destructiveHint;
  if (typeof raw.idempotentHint === 'boolean') result.idempotentHint = raw.idempotentHint;
  if (typeof raw.openWorldHint === 'boolean') result.openWorldHint = raw.openWorldHint;
  return result;
}

function parseCallToolResponse(raw: unknown, serverName: string, toolName: string): ExternalMcpCallResult {
  const response = (raw && typeof raw === 'object' ? raw : {}) as {
    content?: unknown[];
    structuredContent?: unknown;
    isError?: boolean;
  };
  const blocks = Array.isArray(response.content) ? response.content : [];
  const texts: string[] = [];
  const images: ExternalMcpImage[] = [];
  const other: unknown[] = [];

  for (const block of blocks) {
    if (!block || typeof block !== 'object') continue;
    const item = block as Record<string, unknown>;
    if (item.type === 'text' && typeof item.text === 'string') {
      texts.push(item.text);
    } else if (item.type === 'image' && typeof item.data === 'string' && typeof item.mimeType === 'string') {
      images.push({ data: item.data, mimeType: item.mimeType });
    } else {
      other.push(item);
    }
  }

  if (response.isError) {
    const message = texts.join('\n').trim() || `${serverName}.${toolName} returned an error`;
    throw new Error(message);
  }

  if (response.structuredContent !== undefined) {
    return { value: response.structuredContent, images };
  }

  if (texts.length === 1 && other.length === 0) {
    const text = texts[0]!;
    const trimmed = text.trim();
    if ((trimmed.startsWith('{') && trimmed.endsWith('}')) || (trimmed.startsWith('[') && trimmed.endsWith(']'))) {
      try {
        return { value: JSON.parse(trimmed), images };
      } catch {
        // Fall through to plain text.
      }
    }
    return { value: text, images };
  }

  if (texts.length > 0 && other.length === 0) {
    return { value: texts.join('\n'), images };
  }

  if (texts.length === 0 && other.length === 0 && images.length > 0) {
    return { value: { images: images.length }, images };
  }

  return { value: blocks, images };
}

function isTransportClosedError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /closed|eof|broken pipe|disconnected|ECONNRESET|EPIPE|not connected/i.test(message);
}

function stringEnv(env: NodeJS.ProcessEnv): Record<string, string> {
  return Object.fromEntries(Object.entries(env).filter((entry): entry is [string, string] => typeof entry[1] === 'string'));
}
