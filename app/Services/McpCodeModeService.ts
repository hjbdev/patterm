import { Host, HostFailure, Runtime } from 'psychoscript';
import type { ChangeTopic } from './ChangeTopics';
import type { McpCallContext, McpToolAnnotations, McpToolDescriptor, McpToolRegistry } from '../MCP/ToolRegistry';
import { figureIdFromToken, HTML_RENDER_TOOL, type CodeModeFigureRef } from './HtmlFigure';
import type { ExternalMcpImage, ExternalMcpTool, McpHubService } from './McpHubService';
import { McpToolPermissionError, PATTERM_SERVER_KEY, type McpPermissionGate } from './McpPermissionGate';
import type { McpServer, McpServerRegistry, McpToolPolicy } from './McpServerRegistry';

export const DEFAULT_EXECUTE_TIMEOUT_SECONDS = 60;
export const MAX_EXECUTE_TIMEOUT_SECONDS = 300;
const MAX_OUTPUT_BYTES = 128_000;
const DISCOVERY_TIMEOUT_MS = 10_000;

export interface CodeModeCaller {
  harness: string | null;
  processId: string | null;
}

export interface CodeModeToolSummary {
  server: string;
  namespace: string;
  name: string;
  signature: string;
  description: string;
  policy: McpToolPolicy;
  annotations?: McpToolAnnotations;
}

export interface CodeModeNamespaceInfo {
  server: string;
  namespace: string;
  tools_cached: number | null;
  ok?: boolean | undefined;
  error?: string | undefined;
}

export interface CodeModeCallTrace {
  server: string;
  tool: string;
  ok: boolean;
  ms: number;
  error?: string | undefined;
}

export interface CodeModeExecuteResult {
  ok: boolean;
  figures?: CodeModeFigureRef[] | undefined;
  value?: unknown;
  logs?: string[] | undefined;
  warnings?: string[] | undefined;
  error?: { kind: string; message: string; suggestions?: string[] | undefined } | undefined;
  calls: CodeModeCallTrace[];
  mcp_images?: ExternalMcpImage[] | undefined;
}

const RESERVED_GLOBALS = new Set([
  'patterm', 'Object', 'Array', 'String', 'Number', 'BigInt', 'Boolean', 'Symbol', 'Math', 'JSON',
  'Date', 'RegExp', 'Map', 'Set', 'WeakMap', 'WeakSet', 'Promise', 'Error', 'TypeError', 'RangeError',
  'SyntaxError', 'ReferenceError', 'URIError', 'EvalError', 'AggregateError', 'URL', 'URLSearchParams',
  'Headers', 'TextEncoder', 'TextDecoder', 'Uint8Array', 'ArrayBuffer', 'Buffer', 'console', 'crypto',
  'atob', 'btoa', 'structuredClone', 'Infinity', 'NaN', 'undefined', 'globalThis', 'isNaN', 'isFinite',
  'parseInt', 'parseFloat', 'encodeURI', 'decodeURI', 'encodeURIComponent', 'decodeURIComponent',
  'break', 'case', 'catch', 'class', 'const', 'continue', 'debugger', 'default', 'delete', 'do', 'else',
  'enum', 'export', 'extends', 'false', 'finally', 'for', 'function', 'if', 'import', 'in', 'instanceof',
  'let', 'new', 'null', 'return', 'super', 'switch', 'this', 'throw', 'true', 'try', 'typeof', 'var',
  'void', 'while', 'with', 'yield', 'await', 'async', 'static', 'arguments', 'eval'
]);

export function toNamespaceIdentifier(name: string, used: Set<string>): string {
  let base = name.replace(/[^A-Za-z0-9_$]+/g, '_').replace(/^_+|_+$/g, '');
  if (!base || /^[0-9]/.test(base)) base = `mcp_${base || 'server'}`;
  if (RESERVED_GLOBALS.has(base)) base = `${base}_mcp`;
  let candidate = base;
  let index = 2;
  while (used.has(candidate) || RESERVED_GLOBALS.has(candidate)) {
    candidate = `${base}_${index++}`;
  }
  used.add(candidate);
  return candidate;
}

interface ResolvedServer {
  server: McpServer;
  namespace: string;
}

export class McpCodeModeService {
  constructor(
    private readonly toolRegistry: McpToolRegistry,
    private readonly serverRegistry: McpServerRegistry,
    private readonly hub: McpHubService,
    private readonly permissions: McpPermissionGate,
    private readonly resolveCaller: (context: McpCallContext) => CodeModeCaller,
    private readonly notifyChanged?: (topics: readonly ChangeTopic[]) => void
  ) {}

  serversFor(context: McpCallContext): ResolvedServer[] {
    const caller = this.resolveCaller(context);
    const used = new Set<string>(['patterm']);
    return this.serverRegistry.forHarnessCodeMode(caller.harness).map((server) => ({
      server,
      namespace: toNamespaceIdentifier(server.name, used)
    }));
  }

  namespaceListFor(context: McpCallContext): string[] {
    return ['patterm', ...this.serversFor(context).map((entry) => entry.namespace)];
  }

  async help(input: { tool?: string | undefined; server?: string | undefined; query?: string | undefined }, context: McpCallContext): Promise<unknown> {
    const servers = this.serversFor(context);
    const findServer = (name: string): ResolvedServer | undefined => {
      const lower = name.toLowerCase();
      return servers.find((entry) => entry.server.name.toLowerCase() === lower || entry.namespace.toLowerCase() === lower);
    };

    if (input.tool) {
      const rawTool = input.tool.trim();
      const dot = rawTool.indexOf('.');
      const targetServer = input.server?.trim() || (dot > 0 ? rawTool.slice(0, dot) : '');
      const targetTool = dot > 0 && !input.server ? rawTool.slice(dot + 1) : rawTool;

      if (!targetServer || targetServer.toLowerCase() === PATTERM_SERVER_KEY) {
        try {
          const descriptor = this.toolRegistry.helpPublic(targetTool, context);
          const policy = this.permissions.effectivePolicy(PATTERM_SERVER_KEY, descriptor.name, descriptor.annotations);
          return {
            ...descriptor,
            server: PATTERM_SERVER_KEY,
            namespace: PATTERM_SERVER_KEY,
            signature: formatToolSignature(PATTERM_SERVER_KEY, descriptor.name, descriptor.inputSchema),
            policy
          };
        } catch (error) {
          if (targetServer) throw error;
          // Fall through to search external servers if caller omitted server prefix.
          for (const entry of servers) {
            const tools = await this.safeListTools(entry.server.id);
            const match = tools.tools?.find((tool) => tool.name === targetTool);
            if (match) return this.describeExternalTool(entry, match);
          }
          throw error;
        }
      }

      const entry = findServer(targetServer);
      if (!entry) throw new Error(`Unknown MCP server: ${targetServer}`);
      const tools = await this.hub.listTools(entry.server.id);
      const match = tools.find((tool) => tool.name === targetTool);
      if (!match) throw new Error(`Unknown tool ${targetTool} on MCP server ${entry.server.name}`);
      return this.describeExternalTool(entry, match);
    }

    const words = (input.query ?? '').toLowerCase().split(/\s+/).filter(Boolean);
    const matches = (serverName: string, namespace: string, name: string, description: string): boolean => {
      if (!words.length) return true;
      const haystack = `${serverName} ${namespace} ${name} ${description}`.toLowerCase();
      return words.every((word) => haystack.includes(word));
    };

    const serverFilter = input.server?.trim();
    if (serverFilter) {
      if (serverFilter.toLowerCase() === PATTERM_SERVER_KEY) {
        return {
          server: PATTERM_SERVER_KEY,
          namespace: PATTERM_SERVER_KEY,
          tools: this.pattermTools(context)
            .filter((tool) => matches(PATTERM_SERVER_KEY, PATTERM_SERVER_KEY, tool.name, tool.description))
            .map((tool) => this.summarizePattermTool(tool))
        };
      }
      const entry = findServer(serverFilter);
      if (!entry) throw new Error(`Unknown MCP server: ${serverFilter}`);
      const tools = await this.hub.listTools(entry.server.id);
      return {
        server: entry.server.name,
        namespace: entry.namespace,
        tools: tools
          .filter((tool) => matches(entry.server.name, entry.namespace, tool.name, tool.description))
          .map((tool) => this.summarizeExternalTool(entry, tool))
      };
    }

    const pattermTools = this.pattermTools(context)
      .filter((tool) => matches(PATTERM_SERVER_KEY, PATTERM_SERVER_KEY, tool.name, tool.description))
      .map((tool) => this.summarizePattermTool(tool));

    if (!words.length) {
      // Fast overview without blocking on every external MCP server; include
      // cached tool counts so agents can drill in with help({ server }) or
      // search across all servers with help({ query }).
      const namespaces: CodeModeNamespaceInfo[] = [
        { server: PATTERM_SERVER_KEY, namespace: PATTERM_SERVER_KEY, tools_cached: pattermTools.length },
        ...servers.map((entry) => ({
          server: entry.server.name,
          namespace: entry.namespace,
          tools_cached: this.hub.cachedTools(entry.server.id)?.length ?? null
        }))
      ];
      return { namespaces, tools: pattermTools };
    }

    // With a query, inspect external servers in parallel (bounded timeout) so
    // agents can find tools across all MCP servers in one call.
    const externalResults = await Promise.all(servers.map(async (entry) => {
      const listed = await this.safeListTools(entry.server.id);
      if (!listed.tools) {
        return {
          info: { server: entry.server.name, namespace: entry.namespace, tools_cached: null, ok: false, error: listed.error } satisfies CodeModeNamespaceInfo,
          tools: [] as CodeModeToolSummary[]
        };
      }
      return {
        info: { server: entry.server.name, namespace: entry.namespace, tools_cached: listed.tools.length, ok: true } satisfies CodeModeNamespaceInfo,
        tools: listed.tools
          .filter((tool) => matches(entry.server.name, entry.namespace, tool.name, tool.description))
          .map((tool) => this.summarizeExternalTool(entry, tool))
      };
    }));

    return {
      namespaces: [
        { server: PATTERM_SERVER_KEY, namespace: PATTERM_SERVER_KEY, tools_cached: pattermTools.length, ok: true },
        ...externalResults.map((result) => result.info)
      ],
      tools: [...pattermTools, ...externalResults.flatMap((result) => result.tools)]
    };
  }

  async execute(
    input: { code: string; timeout_seconds?: number | undefined },
    context: McpCallContext,
    outerSignal?: AbortSignal
  ): Promise<CodeModeExecuteResult> {
    const caller = this.resolveCaller(context);
    const timeoutSeconds = Math.min(MAX_EXECUTE_TIMEOUT_SECONDS, Math.max(1, input.timeout_seconds ?? DEFAULT_EXECUTE_TIMEOUT_SECONDS));
    const servers = this.serversFor(context);
    const pattermTools = new Map(this.pattermTools(context).map((tool) => [tool.name, tool]));
    const calls: CodeModeCallTrace[] = [];
    const figures: CodeModeFigureRef[] = [];
    const images: ExternalMcpImage[] = [];

    const controller = new AbortController();
    const timer = createPauseableTimeout(timeoutSeconds * 1000, () => {
      controller.abort(new Error(`Code execution timed out after ${timeoutSeconds} seconds.`));
    });
    const onOuterAbort = () => controller.abort(outerSignal?.reason ?? new Error('Execution cancelled.'));
    if (outerSignal?.aborted) onOuterAbort();
    else outerSignal?.addEventListener('abort', onOuterAbort, { once: true });

    let waitingApprovals = 0;
    const onWaitingChange = (waiting: boolean) => {
      waitingApprovals = Math.max(0, waitingApprovals + (waiting ? 1 : -1));
      if (waitingApprovals > 0) timer.pause();
      else timer.resume();
    };

    const makePattermNamespace = () => {
      const names = [...pattermTools.keys()];
      return Host.namespace({
        keys: (segments) => (segments.length === 0 ? names : []),
        resolve: (segments) => {
          if (segments.length !== 1) {
            return Host.missing(`patterm.${segments.join('.')} is not a tool`, suggestNames(segments[0] ?? '', names));
          }
          const toolName = segments[0]!;
          const descriptor = pattermTools.get(toolName);
          if (!descriptor) {
            return Host.missing(`Unknown Patterm tool patterm.${toolName}`, suggestNames(toolName, names));
          }
          return Host.fn(async (rawArgs, call) => {
            const args = normalizeToolArgs(rawArgs, `patterm.${toolName}`);
            const started = performance.now();
            try {
              await this.permissions.authorize({
                serverKey: PATTERM_SERVER_KEY,
                serverName: PATTERM_SERVER_KEY,
                toolName,
                description: descriptor.description,
                annotations: descriptor.annotations,
                args,
                processId: caller.processId,
                signal: call.signal,
                onWaitingChange
              });
              const result = await this.toolRegistry.callPublic(toolName, args, context);
              const topics = this.toolRegistry.changedTopics(toolName);
              if (topics.length) this.notifyChanged?.(topics);
              calls.push({ server: PATTERM_SERVER_KEY, tool: toolName, ok: true, ms: Math.round(performance.now() - started) });
              const cleaned = toolName === HTML_RENDER_TOOL ? extractRenderedFigure(result, figures) : result;
              return extractMcpImages(cleaned, images);
            } catch (error) {
              const message = error instanceof Error ? error.message : String(error);
              calls.push({ server: PATTERM_SERVER_KEY, tool: toolName, ok: false, ms: Math.round(performance.now() - started), error: message });
              if (error instanceof McpToolPermissionError) throw Host.fail('PermissionDenied', message);
              throw Host.fail('ToolError', message);
            }
          }, { type: 'async' });
        }
      });
    };

    const makeExternalNamespace = (entry: ResolvedServer) => Host.namespace({
      keys: (segments) => {
        if (segments.length !== 0) return [];
        return (this.hub.cachedTools(entry.server.id) ?? []).map((tool) => tool.name);
      },
      resolve: (segments) => {
        if (segments.length !== 1) {
          const cached = (this.hub.cachedTools(entry.server.id) ?? []).map((tool) => tool.name);
          return Host.missing(`${entry.namespace}.${segments.join('.')} is not a tool`, suggestNames(segments[0] ?? '', cached));
        }
        const toolName = segments[0]!;
        return Host.fn(async (rawArgs, call) => {
          const args = normalizeToolArgs(rawArgs, `${entry.namespace}.${toolName}`);
          const started = performance.now();
          try {
            const prepared = await this.hub.prepareCall(entry.server.id, toolName);
            const descriptor = prepared.tool;
            if (!descriptor) {
              const suggestions = suggestNames(toolName, prepared.available);
              throw Host.fail('UnknownTool', `Unknown tool ${entry.namespace}.${toolName}`, suggestions);
            }
            prepared.entry.activeCalls += 1;
            let result;
            try {
              await this.permissions.authorize({
                serverKey: entry.server.id,
                serverName: entry.server.name,
                toolName,
                description: descriptor.description,
                annotations: descriptor.annotations,
                args,
                processId: caller.processId,
                signal: call.signal,
                onWaitingChange
              });
              result = await this.hub.dispatchCall(prepared.entry, toolName, args, call.signal);
            } finally {
              prepared.entry.activeCalls = Math.max(0, prepared.entry.activeCalls - 1);
              prepared.entry.lastUsedAt = Date.now();
            }
            if (result.images.length) images.push(...result.images);
            calls.push({ server: entry.server.name, tool: toolName, ok: true, ms: Math.round(performance.now() - started) });
            return result.value;
          } catch (error) {
            const message = error instanceof Error ? error.message : String(error);
            calls.push({ server: entry.server.name, tool: toolName, ok: false, ms: Math.round(performance.now() - started), error: message });
            if (error instanceof HostFailure) throw error;
            if (error instanceof McpToolPermissionError) throw Host.fail('PermissionDenied', message);
            throw Host.fail('ToolError', message);
          }
        }, { type: 'async' });
      }
    });

    const runtime = Runtime.make({
      limits: { maxOutputBytes: MAX_OUTPUT_BYTES },
      translate: { functions: 'drop', promises: 'await' },
      globals: () => {
        const globals: Record<string, unknown> = { patterm: makePattermNamespace() };
        for (const entry of servers) {
          globals[entry.namespace] = makeExternalNamespace(entry);
        }
        return globals;
      }
    });

    try {
      const outcome = await runtime.execute(input.code, { signal: controller.signal });
      const logs = outcome.logs?.length ? [...outcome.logs] : undefined;
      if (outcome.ok) {
        const warnings = outcome.warnings?.length ? outcome.warnings.map((warning) => warning.message) : undefined;
        return {
          ok: true,
          ...(figures.length ? { figures } : {}),
          value: outcome.value,
          ...(logs ? { logs } : {}),
          ...(warnings ? { warnings } : {}),
          calls,
          ...(images.length ? { mcp_images: images } : {})
        };
      }
      return {
        ok: false,
        ...(figures.length ? { figures } : {}),
        error: {
          kind: outcome.error.kind,
          message: outcome.error.message,
          ...(outcome.error.suggestions?.length ? { suggestions: [...outcome.error.suggestions] } : {})
        },
        ...(logs ? { logs } : {}),
        calls,
        ...(images.length ? { mcp_images: images } : {})
      };
    } catch (error) {
      if (controller.signal.aborted) {
        const reason = controller.signal.reason;
        const message = reason instanceof Error ? reason.message : String(reason || 'Code execution cancelled.');
        return {
          ok: false,
          ...(figures.length ? { figures } : {}),
          error: { kind: 'TimeoutOrCancelled', message },
          calls,
          ...(images.length ? { mcp_images: images } : {})
        };
      }
      return {
        ok: false,
        ...(figures.length ? { figures } : {}),
        error: { kind: 'ExecutionFailure', message: error instanceof Error ? error.message : String(error) },
        calls,
        ...(images.length ? { mcp_images: images } : {})
      };
    } finally {
      timer.clear();
      outerSignal?.removeEventListener('abort', onOuterAbort);
    }
  }

  private pattermTools(context: McpCallContext): McpToolDescriptor[] {
    return this.toolRegistry.publicTools(context).filter((tool) => tool.name !== 'execute');
  }

  private summarizePattermTool(tool: McpToolDescriptor): CodeModeToolSummary {
    return {
      server: PATTERM_SERVER_KEY,
      namespace: PATTERM_SERVER_KEY,
      name: tool.name,
      signature: formatToolSignature(PATTERM_SERVER_KEY, tool.name, tool.inputSchema),
      description: firstSentence(tool.description),
      policy: this.permissions.effectivePolicy(PATTERM_SERVER_KEY, tool.name, tool.annotations),
      ...(tool.annotations ? { annotations: tool.annotations } : {})
    };
  }

  private summarizeExternalTool(entry: ResolvedServer, tool: ExternalMcpTool): CodeModeToolSummary {
    return {
      server: entry.server.name,
      namespace: entry.namespace,
      name: tool.name,
      signature: formatToolSignature(entry.namespace, tool.name, tool.inputSchema),
      description: firstSentence(tool.description),
      policy: this.permissions.effectivePolicy(entry.server.id, tool.name, tool.annotations),
      ...(tool.annotations ? { annotations: tool.annotations } : {})
    };
  }

  private describeExternalTool(entry: ResolvedServer, tool: ExternalMcpTool) {
    return {
      server: entry.server.name,
      namespace: entry.namespace,
      name: tool.name,
      description: tool.description,
      inputSchema: tool.inputSchema,
      signature: formatToolSignature(entry.namespace, tool.name, tool.inputSchema),
      ...(tool.annotations ? { annotations: tool.annotations } : {}),
      policy: this.permissions.effectivePolicy(entry.server.id, tool.name, tool.annotations)
    };
  }

  private async safeListTools(serverId: string): Promise<{ tools: ExternalMcpTool[] | null; error?: string }> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const tools = await Promise.race([
        this.hub.listTools(serverId),
        new Promise<never>((_resolve, reject) => {
          timer = setTimeout(() => reject(new Error('Timed out listing tools')), DISCOVERY_TIMEOUT_MS);
        })
      ]);
      return { tools };
    } catch (error) {
      return { tools: null, error: error instanceof Error ? error.message : String(error) };
    } finally {
      if (timer) clearTimeout(timer);
    }
  }
}

const JS_IDENT = /^[A-Za-z_$][A-Za-z0-9_$]*$/;

export function formatToolSignature(namespace: string, toolName: string, schema: Record<string, unknown>): string {
  const properties = (schema.properties && typeof schema.properties === 'object' && !Array.isArray(schema.properties)
    ? schema.properties
    : {}) as Record<string, Record<string, unknown>>;
  const required = new Set(Array.isArray(schema.required) ? schema.required.filter((entry): entry is string => typeof entry === 'string') : []);
  const call = JS_IDENT.test(toolName) ? `${namespace}.${toolName}` : `${namespace}[${JSON.stringify(toolName)}]`;
  const entries = Object.entries(properties);
  if (!entries.length) return `${call}()`;
  const fields = entries.slice(0, 12).map(([key, prop]) => `${key}${required.has(key) ? '' : '?'}: ${schemaType(prop)}`);
  const suffix = entries.length > 12 ? ', ...' : '';
  return `${call}({ ${fields.join(', ')}${suffix} })`;
}

function schemaType(prop: unknown): string {
  if (!prop || typeof prop !== 'object') return 'unknown';
  const record = prop as Record<string, unknown>;
  if (Array.isArray(record.enum) && record.enum.length) {
    return record.enum.slice(0, 6).map((value) => JSON.stringify(value)).join(' | ') + (record.enum.length > 6 ? ' | ...' : '');
  }
  if (Array.isArray(record.type)) {
    return record.type.join(' | ');
  }
  if (record.type === 'array') {
    return `${schemaType(record.items)}[]`;
  }
  if (typeof record.type === 'string') return record.type;
  if (Array.isArray(record.anyOf) && record.anyOf.length) {
    return record.anyOf.slice(0, 4).map(schemaType).join(' | ');
  }
  if (Array.isArray(record.oneOf) && record.oneOf.length) {
    return record.oneOf.slice(0, 4).map(schemaType).join(' | ');
  }
  return 'unknown';
}

function firstSentence(text: string): string {
  return text.trim().split(/(?<=\.)\s/)[0] ?? '';
}

function normalizeToolArgs(rawArgs: readonly unknown[], label: string): Record<string, unknown> {
  if (rawArgs.length === 0 || rawArgs[0] === undefined) return {};
  if (rawArgs.length > 1 || !rawArgs[0] || typeof rawArgs[0] !== 'object' || Array.isArray(rawArgs[0])) {
    throw Host.fail('InvalidArguments', `${label} expects a single arguments object, e.g. ${label}({ ... })`);
  }
  return rawArgs[0] as Record<string, unknown>;
}

const FIGURE_SHA256 = /^[0-9a-f]{64}$/;

function extractRenderedFigure(result: unknown, sink: CodeModeFigureRef[]): unknown {
  if (!result || typeof result !== 'object' || Array.isArray(result)) return result;
  const record = result as Record<string, unknown>;
  if (typeof record.sha256 !== 'string' || !FIGURE_SHA256.test(record.sha256)) return result;
  const id = typeof record.ref === 'string' ? figureIdFromToken(record.ref) : null;
  if (id) {
    const existing = sink.findIndex((entry) => entry.id === id);
    if (existing >= 0) sink.splice(existing, 1);
    sink.push({ id, sha256: record.sha256 });
  }
  const { sha256: _sha256, ...rest } = record;
  return rest;
}

function extractMcpImages(result: unknown, sink: ExternalMcpImage[]): unknown {
  if (!result || typeof result !== 'object' || Array.isArray(result)) return result;
  const record = result as Record<string, unknown>;
  if (!Array.isArray(record.mcp_images)) return result;
  const { mcp_images, ...rest } = record;
  for (const item of mcp_images) {
    if (item && typeof item === 'object' && typeof (item as { data?: unknown }).data === 'string' && typeof (item as { mimeType?: unknown }).mimeType === 'string') {
      sink.push({ data: (item as { data: string }).data, mimeType: (item as { mimeType: string }).mimeType });
    }
  }
  return rest;
}

function suggestNames(target: string, candidates: string[]): string[] {
  const lower = target.toLowerCase();
  if (!lower) return candidates.slice(0, 5);
  return candidates
    .filter((name) => name.toLowerCase().includes(lower) || lower.includes(name.toLowerCase()))
    .slice(0, 5);
}

function createPauseableTimeout(ms: number, onTimeout: () => void) {
  let remaining = ms;
  let startedAt = Date.now();
  let paused = false;
  let timer: ReturnType<typeof setTimeout> | null = setTimeout(onTimeout, remaining);
  return {
    pause() {
      if (paused || !timer) return;
      paused = true;
      clearTimeout(timer);
      timer = null;
      remaining = Math.max(0, remaining - (Date.now() - startedAt));
    },
    resume() {
      if (!paused) return;
      paused = false;
      startedAt = Date.now();
      timer = setTimeout(onTimeout, remaining);
    },
    clear() {
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
      paused = true;
    }
  };
}
