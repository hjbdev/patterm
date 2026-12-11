import { DEFAULT_CHANGE_TOPICS, type ChangeTopic } from '../Services/ChangeTopics';

export type McpToolAnnotations = {
  readOnlyHint?: boolean;
  destructiveHint?: boolean;
  idempotentHint?: boolean;
  openWorldHint?: boolean;
};

export interface McpToolDescriptor {
  name: string;
  namespace: string;
  description: string;
  inputSchema: Record<string, unknown>;
  usageNotes?: string[];
  // MCP tool hints. Harnesses and Patterm's code-mode gate honour them.
  annotations?: McpToolAnnotations;
  hidden?: boolean;
  // Client-visible data a successful call can change. Reads declare none.
  // Tools that omit it count as changing workbench and context data.
  changes?: readonly ChangeTopic[];
  // Why the tool is off for this caller, or null while it is on. An
  // unavailable tool leaves the caller's catalog and rejects its calls.
  unavailable?: (context: McpCallContext) => string | null;
  // Optional caller-specific description override for dynamic catalogues.
  describe?: (context: McpCallContext) => string;
}

export interface McpCallContext {
  identity?: string | null;
  signal?: AbortSignal;
  // A call made for an agent on a paired host, scoped to the local project
  // linked with that agent's project. `agent` names the calling agent, on
  // its own host, for calls that record who made them.
  remote?: { host_id: string; host_name: string; project_id: string; agent?: { session_id: string; process_id: string | null; name: string } };
}

// Routes a public call elsewhere, such as to another host, or returns null
// to run it here.
export type McpCallRouter = (toolName: string, args: unknown, context: McpCallContext) => Promise<unknown> | null;

// Agents call through the socket; Patterm's UI, routines, and internals call
// directly; paired hosts call for their agents.
export type McpCaller = 'agent' | 'app' | 'remote';
export type McpCallObserver = (call: { tool: string; namespace: string; caller: McpCaller; context: McpCallContext; ok: boolean; ms: number }) => void;

export type McpToolHandler = (args: unknown, context: McpCallContext) => Promise<unknown> | unknown;

const READ_ONLY_TOOL_NAMES = new Set([
  'list_processes',
  'get_process_status',
  'get_project_status',
  'get_process_output',
  'get_conversation_output',
  'search_conversation_history',
  'search_output',
  'wait_for_pattern',
  'get_process_ports',
  'timer_list',
  'whoami',
  'help',
  'search',
  'session_context',
  'history_sources',
  'history_import_status',
  'history_list',
  'history_get',
  'project_list',
  'project_get',
  'terminal_process_output',
  'terminal_process_search',
  'terminal_process_selection_text',
  'harness_list',
  'worktree_list',
  'diff_current',
  'diff_file',
  'harness_presets',
  'harness_models',
  'todo_list',
  'todo_get',
  'scratchpad_list',
  'scratchpad_get',
  'notification_list',
  'status_label_list',
  'template_list',
  'template_get',
  'routine_list',
  'routine_get',
  'routine_runs',
  'routine_log',
  'list_decisions',
  'secret_list',
  'assistant_memory_read',
  'assistant_memory_search',
  'assistant_overview',
  'assistant_focus',
  'assistant_project_list',
  'host_read',
  'html_preview',
  'memory_review_activity'
]);

const DESTRUCTIVE_TOOL_NAMES = new Set([
  'todo_delete',
  'scratchpad_delete',
  'worktree_abandon',
  'worktree_detach',
  'reference_detach',
  'stop_process',
  'close_process',
  'restart_process',
  'send_input',
  'timer_cancel',
  'routine_delete',
  'secret_run',
  'secret_write'
]);

export function effectiveToolAnnotations(descriptor: Pick<McpToolDescriptor, 'name' | 'annotations'>): McpToolAnnotations {
  const base: McpToolAnnotations = descriptor.annotations ? { ...descriptor.annotations } : {};
  if (base.destructiveHint === undefined) {
    base.destructiveHint = DESTRUCTIVE_TOOL_NAMES.has(descriptor.name);
  }
  if (base.readOnlyHint === undefined) {
    base.readOnlyHint = !base.destructiveHint && READ_ONLY_TOOL_NAMES.has(descriptor.name);
  }
  return base;
}

const TOOL_NAME = /^[a-z][a-z0-9]*(?:_[a-z0-9]+)*$/;

interface RegisteredTool {
  descriptor: McpToolDescriptor;
  handler: McpToolHandler;
}

export class McpToolRegistry {
  private readonly tools = new Map<string, RegisteredTool>();
  private router: McpCallRouter | null = null;
  private checkCaller: ((context: McpCallContext) => void) | null = null;
  private observer: McpCallObserver | null = null;

  setRouter(router: McpCallRouter): void {
    this.router = router;
  }

  // Runs before every public call, so no tool can skip checking its caller.
  setCallerCheck(check: (context: McpCallContext) => void): void {
    this.checkCaller = check;
  }

  // Every tool name is snake_case, so harnesses that cannot pass dots show
  // the name agents call and pass to help.
  register(descriptor: McpToolDescriptor, handler: McpToolHandler): void {
    if (!TOOL_NAME.test(descriptor.name)) throw new Error(`MCP tool ${descriptor.name} must be snake_case`);
    if (this.tools.has(descriptor.name)) throw new Error(`duplicate MCP tool ${descriptor.name}`);
    this.tools.set(descriptor.name, { descriptor, handler });
  }

  // Without a caller, every public tool is listed.
  publicTools(context?: McpCallContext): McpToolDescriptor[] {
    return [...this.tools.values()].map(({ descriptor }) => descriptor).filter(({ hidden, unavailable }) => !hidden && !(context && unavailable?.(context)))
      .map(({ unavailable: _unavailable, describe, ...descriptor }) => ({
        ...descriptor,
        ...(describe && context ? { description: describe(context) } : {}),
        annotations: effectiveToolAnnotations(descriptor)
      }))
      .sort((a, b) => a.name.localeCompare(b.name, 'en'));
  }

  setInputSchema(name: string, inputSchema: Record<string, unknown>): void {
    const tool = this.tools.get(name);
    if (!tool) throw new Error(`unknown MCP tool ${name}`);
    tool.descriptor.inputSchema = inputSchema;
  }

  help(toolName: string) {
    const tool = this.tools.get(toolName);
    if (!tool) {
      throw new Error(`unknown MCP tool ${toolName}`);
    }

    const { unavailable: _unavailable, describe: _describe, ...descriptor } = tool.descriptor;
    return { ...descriptor, annotations: effectiveToolAnnotations(descriptor) };
  }

  // A tool unavailable to the caller is refused, as its calls are. Without
  // a caller, as for publicTools, every public tool is described.
  helpPublic(toolName: string, context?: McpCallContext): McpToolDescriptor {
    const tool = this.publicTool(toolName);
    const reason = context && tool.descriptor.unavailable?.(context);
    if (reason) throw new Error(reason);
    const { unavailable: _unavailable, describe: _describe, ...descriptor } = tool.descriptor;
    return { ...descriptor, annotations: effectiveToolAnnotations(descriptor) };
  }

  // Hears every completed call, for usage telemetry. It sees names only.
  setObserver(observer: McpCallObserver): void {
    this.observer = observer;
  }

  async callPublic(toolName: string, args: unknown, context: McpCallContext = {}): Promise<unknown> {
    const tool = this.publicTool(toolName);
    const reason = tool.descriptor.unavailable?.(context);
    if (reason) throw new Error(reason);
    this.checkCaller?.(context);
    return await this.observed(tool.descriptor, 'agent', context, () => this.router?.(tool.descriptor.name, args, context) ?? tool.handler(args, context));
  }

  async call(toolName: string, args: unknown, context: McpCallContext = {}) {
    const tool = this.tools.get(toolName);
    if (!tool) {
      throw new Error(`unknown MCP tool ${toolName}`);
    }

    return await this.observed(tool.descriptor, context.remote ? 'remote' : 'app', context, () => tool.handler(args, context));
  }

  toolNames(): string[] {
    return [...this.tools.keys()];
  }

  private async observed(descriptor: McpToolDescriptor, caller: McpCaller, context: McpCallContext, run: () => unknown): Promise<unknown> {
    if (!this.observer) return await run();
    const started = performance.now();
    let ok = false;
    try {
      const result = await run();
      ok = true;
      return result;
    } finally {
      try { this.observer({ tool: descriptor.name, namespace: descriptor.namespace, caller, context, ok, ms: performance.now() - started }); }
      catch { /* Telemetry never fails a call. */ }
    }
  }

  // The topics clients must update after a successful call. Calls ignore their
  // arguments and results, so a write that changes nothing still reports them.
  changedTopics(toolName: string): readonly ChangeTopic[] {
    const tool = this.tools.get(toolName);
    if (!tool) return [];
    return tool.descriptor.changes ?? (READ_ONLY_TOOL_NAMES.has(tool.descriptor.name) ? [] : DEFAULT_CHANGE_TOPICS);
  }

  private publicTool(name: string): RegisteredTool {
    const tool = this.tools.get(name);
    if (!tool || tool.descriptor.hidden) {
      throw new Error(`unknown MCP tool ${name}`);
    }
    return tool;
  }
}
