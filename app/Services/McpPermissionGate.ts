import { randomUUID } from 'node:crypto';
import type { McpToolAnnotations } from '../MCP/ToolRegistry';
import type { McpServerRegistry, McpToolPolicy } from './McpServerRegistry';
import type { IntegratedPermission } from './TranscriptProjection';

export const PATTERM_SERVER_KEY = 'patterm';
export const MCP_PERMISSION_ID_PREFIX = 'patterm_mcp_perm_';

export class McpToolPermissionError extends Error {
  readonly code: 'denied' | 'approval_unavailable' | 'cancelled';

  constructor(code: 'denied' | 'approval_unavailable' | 'cancelled', message: string) {
    super(message);
    this.name = 'McpToolPermissionError';
    this.code = code;
  }
}

export interface McpPermissionCheck {
  serverKey: string;
  serverName: string;
  toolName: string;
  description?: string | undefined;
  annotations?: McpToolAnnotations | undefined;
  args: unknown;
  processId: string | null;
  signal?: AbortSignal | undefined;
  onWaitingChange?: ((waiting: boolean) => void) | undefined;
}

interface PendingEntry {
  id: string;
  processId: string;
  serverKey: string;
  serverName: string;
  toolName: string;
  permission: IntegratedPermission;
  resolve: () => void;
  reject: (error: Error) => void;
  cleanup: () => void;
}

// Smart defaults for code-mode tool calls:
// - Patterm peripheral tools: non-destructive allowed, destructive asks.
// - External MCP servers: readOnlyHint (non-destructive) allowed, everything
//   else (writes, destructive, unannotated) asks.
export function defaultToolPolicy(serverKey: string, annotations?: McpToolAnnotations): 'allow' | 'ask' {
  if (serverKey === PATTERM_SERVER_KEY) {
    return annotations?.destructiveHint === true ? 'ask' : 'allow';
  }
  if (annotations?.readOnlyHint === true && annotations?.destructiveHint !== true) {
    return 'allow';
  }
  return 'ask';
}

export class McpPermissionGate {
  private readonly pending = new Map<string, PendingEntry>();
  private readonly byProcess = new Map<string, Set<string>>();

  constructor(
    private readonly registry: Pick<McpServerRegistry, 'getToolPermission' | 'setToolPermission'>,
    private readonly options: {
      onChanged?: (processId: string) => void;
      onRuleSaved?: (serverKey: string, toolName: string, policy: McpToolPolicy) => void;
    } = {}
  ) {}

  handles(requestId: string): boolean {
    return requestId.startsWith(MCP_PERMISSION_ID_PREFIX);
  }

  effectivePolicy(serverKey: string, toolName: string, annotations?: McpToolAnnotations): McpToolPolicy {
    const saved = this.registry.getToolPermission(serverKey, toolName);
    return saved ?? defaultToolPolicy(serverKey, annotations);
  }

  pendingFor(processId: string): IntegratedPermission[] {
    const ids = this.byProcess.get(processId);
    if (!ids?.size) return [];
    const list: IntegratedPermission[] = [];
    for (const id of ids) {
      const entry = this.pending.get(id);
      if (entry) list.push(entry.permission);
    }
    return list;
  }

  async authorize(check: McpPermissionCheck): Promise<void> {
    const policy = this.effectivePolicy(check.serverKey, check.toolName, check.annotations);
    if (policy === 'allow') return;
    if (policy === 'deny') {
      throw new McpToolPermissionError('denied', `Tool ${check.serverName}.${check.toolName} is blocked by your MCP tool permission settings.`);
    }
    if (!check.processId) {
      throw new McpToolPermissionError(
        'approval_unavailable',
        `Tool ${check.serverName}.${check.toolName} requires approval. Allow it in Settings → MCP servers first.`
      );
    }
    if (check.signal?.aborted) {
      throw new McpToolPermissionError('cancelled', `Approval for ${check.serverName}.${check.toolName} was cancelled.`);
    }

    const id = `${MCP_PERMISSION_ID_PREFIX}${randomUUID()}`;
    const permission = buildPermissionCard(id, check);
    return new Promise<void>((resolve, reject) => {
      const onAbort = () => {
        this.remove(id);
        check.onWaitingChange?.(false);
        reject(new McpToolPermissionError('cancelled', `Approval for ${check.serverName}.${check.toolName} was cancelled.`));
      };
      const cleanup = () => {
        check.signal?.removeEventListener('abort', onAbort);
        check.onWaitingChange?.(false);
      };
      const entry: PendingEntry = {
        id,
        processId: check.processId!,
        serverKey: check.serverKey,
        serverName: check.serverName,
        toolName: check.toolName,
        permission,
        resolve: () => { cleanup(); resolve(); },
        reject: (error) => { cleanup(); reject(error); },
        cleanup
      };
      this.pending.set(id, entry);
      let set = this.byProcess.get(entry.processId);
      if (!set) {
        set = new Set();
        this.byProcess.set(entry.processId, set);
      }
      set.add(id);
      check.signal?.addEventListener('abort', onAbort, { once: true });
      check.onWaitingChange?.(true);
      this.options.onChanged?.(entry.processId);
    });
  }

  reply(processId: string, requestId: string, decision: 'once' | 'always' | 'reject', message?: string): boolean {
    const entry = this.pending.get(requestId);
    if (!entry || entry.processId !== processId) return false;
    this.remove(requestId);
    if (decision === 'reject') {
      const reason = message?.trim();
      entry.reject(new McpToolPermissionError(
        'denied',
        reason
          ? `User denied ${entry.serverName}.${entry.toolName}: ${reason}`
          : `User denied ${entry.serverName}.${entry.toolName}.`
      ));
      return true;
    }
    if (decision === 'always') {
      this.registry.setToolPermission(entry.serverKey, entry.toolName, 'allow');
      this.options.onRuleSaved?.(entry.serverKey, entry.toolName, 'allow');
    }
    entry.resolve();
    return true;
  }

  cancelForProcess(processId: string): void {
    const ids = this.byProcess.get(processId);
    if (!ids?.size) return;
    for (const id of [...ids]) {
      const entry = this.pending.get(id);
      if (!entry) continue;
      this.remove(id);
      entry.reject(new McpToolPermissionError('cancelled', `Approval for ${entry.serverName}.${entry.toolName} was cancelled.`));
    }
  }

  dispose(): void {
    for (const processId of [...this.byProcess.keys()]) {
      this.cancelForProcess(processId);
    }
  }

  private remove(requestId: string): void {
    const entry = this.pending.get(requestId);
    if (!entry) return;
    this.pending.delete(requestId);
    const set = this.byProcess.get(entry.processId);
    if (set) {
      set.delete(requestId);
      if (!set.size) this.byProcess.delete(entry.processId);
    }
    this.options.onChanged?.(entry.processId);
  }
}

function buildPermissionCard(id: string, check: McpPermissionCheck): IntegratedPermission {
  const hint = check.annotations?.destructiveHint
    ? `Destructive tool on ${check.serverName}`
    : check.annotations?.readOnlyHint === false
      ? `Write tool on ${check.serverName}`
      : `Tool on ${check.serverName}`;
  const firstSentence = (check.description ?? '').trim().split(/(?<=\.)\s/)[0] ?? '';
  const detail = firstSentence ? `${hint} — ${firstSentence}` : hint;
  return {
    id,
    action: `${check.serverName}.${check.toolName}`,
    toolKind: 'mcp',
    resources: formatArgSummary(check.args),
    once: true,
    always: true,
    alwaysLabel: 'Always allow',
    onceLabel: 'Allow once',
    rejectLabel: 'Deny',
    detail,
    feedback: true
  };
}

function formatArgSummary(args: unknown): string[] {
  if (!args || typeof args !== 'object' || Array.isArray(args)) return [];
  const entries = Object.entries(args as Record<string, unknown>);
  if (!entries.length) return [];
  return entries.slice(0, 6).map(([key, value]) => {
    const text = typeof value === 'string' ? value : JSON.stringify(value);
    const compact = (text ?? '').replace(/\s+/g, ' ').trim();
    const preview = compact.length > 100 ? `${compact.slice(0, 99)}…` : compact;
    return `${key}: ${preview}`;
  });
}
