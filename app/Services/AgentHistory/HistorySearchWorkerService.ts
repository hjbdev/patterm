import path from 'node:path';
import type { DebugLogService } from '../DebugLogService';
import { launchUtilityProcessWorker, type HistoryImportWorkerLauncher, type HistoryImportWorkerProcess } from './AgentHistoryImportQueueService';
import type { AgentHistoryReadService } from './AgentHistoryReadService';
import {
  runHistorySearch,
  type HistoryKeywordSearch,
  type HistorySearchCall,
  type HistorySearchWorkerEvent,
  type HistorySearchWorkerRequest
} from './HistoryKeywordSearch';

// A search still running after this long is abandoned and its worker replaced.
const SEARCH_TIMEOUT_MS = 60_000;
// The worker stops after this long without a search and starts again on the next.
const IDLE_STOP_MS = 5 * 60_000;

export interface HistorySearchWorkerServiceOptions {
  appDataPath: string;
  quietReplies?: string | undefined;
  // Answers on this thread when no worker can start.
  fallback: AgentHistoryReadService;
  launchWorker?: HistoryImportWorkerLauncher | undefined;
  workerPath?: string;
  debugLog?: Pick<DebugLogService, 'write'> | null;
  timeoutMs?: number;
  idleMs?: number;
}

interface PendingSearch {
  id: number;
  call: HistorySearchCall;
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout | null;
}

// Runs history's full-text searches in a worker process. SQLite calls are
// synchronous, so a search on the main thread holds every other request, such
// as closing an agent, until it finishes. Searches run one at a time, in order.
export class HistorySearchWorkerService implements HistoryKeywordSearch {
  private worker: HistoryImportWorkerProcess | null = null;
  private current: PendingSearch | null = null;
  private readonly queue: PendingSearch[] = [];
  private nextId = 1;
  private idleTimer: NodeJS.Timeout | null = null;
  private unavailable = false;
  private disposed = false;

  constructor(private readonly options: HistorySearchWorkerServiceOptions) {}

  artifacts(input: Parameters<HistoryKeywordSearch['artifacts']>[0]) {
    return this.call({ method: 'artifacts', input }) as ReturnType<HistoryKeywordSearch['artifacts']>;
  }

  messages(input: Parameters<HistoryKeywordSearch['messages']>[0]) {
    return this.call({ method: 'messages', input }) as ReturnType<HistoryKeywordSearch['messages']>;
  }

  conversations(input: Parameters<HistoryKeywordSearch['conversations']>[0], sessions: Parameters<HistoryKeywordSearch['conversations']>[1] = []) {
    return this.call({ method: 'conversations', input, sessions: [...sessions] }) as ReturnType<HistoryKeywordSearch['conversations']>;
  }

  dispose(): void {
    this.disposed = true;
    if (this.idleTimer) clearTimeout(this.idleTimer);
    this.idleTimer = null;
    const stopped = new Error('History search has stopped');
    for (const pending of [this.current, ...this.queue.splice(0)]) {
      if (!pending) continue;
      if (pending.timer) clearTimeout(pending.timer);
      pending.reject(stopped);
    }
    this.current = null;
    this.stopWorker();
  }

  private call(call: HistorySearchCall): Promise<unknown> {
    if (this.disposed) return Promise.reject(new Error('History search has stopped'));
    return new Promise((resolve, reject) => {
      this.queue.push({ id: this.nextId++, call, resolve, reject, timer: null });
      this.next();
    });
  }

  private next(): void {
    while (!this.current && !this.disposed) {
      const pending = this.queue.shift();
      if (!pending) {
        this.scheduleIdleStop();
        return;
      }
      if (this.idleTimer) clearTimeout(this.idleTimer);
      this.idleTimer = null;
      const worker = this.ensureWorker();
      if (!worker) {
        try {
          pending.resolve(runHistorySearch(this.options.fallback, pending.call));
        } catch (error) {
          pending.reject(error instanceof Error ? error : new Error(String(error)));
        }
        continue;
      }
      this.current = pending;
      pending.timer = setTimeout(() => this.timedOut(pending), this.options.timeoutMs ?? SEARCH_TIMEOUT_MS);
      try {
        worker.postMessage({ type: 'search', id: pending.id, ...pending.call } satisfies HistorySearchWorkerRequest);
      } catch (error) {
        this.stopWorker();
        this.finish(pending, { error: errorMessage(error) });
      }
    }
  }

  private ensureWorker(): HistoryImportWorkerProcess | null {
    if (this.worker) return this.worker;
    if (this.unavailable) return null;
    const launch = this.options.launchWorker ?? ((workerPath: string) => launchUtilityProcessWorker(workerPath, 'Patterm History Search'));
    let worker: HistoryImportWorkerProcess;
    try {
      worker = launch(this.options.workerPath ?? path.join(__dirname, 'HistorySearchWorker.js'));
    } catch (error) {
      this.unavailable = true;
      this.options.debugLog?.write('history', 'search_worker.unavailable', { error: errorMessage(error) });
      return null;
    }
    this.worker = worker;
    worker.on('message', (message: unknown) => this.onEvent(worker, message as HistorySearchWorkerEvent));
    worker.on('error', (error: unknown) => this.options.debugLog?.write('history', 'search_worker.error', { error: errorMessage(error) }));
    worker.once('exit', (code: unknown, signal: unknown) => this.onExit(worker, signal ?? code));
    worker.postMessage({ type: 'start', appDataPath: this.options.appDataPath, quietReplies: this.options.quietReplies ?? null } satisfies HistorySearchWorkerRequest);
    return worker;
  }

  private onEvent(worker: HistoryImportWorkerProcess, event: HistorySearchWorkerEvent): void {
    if (worker !== this.worker || event?.type !== 'result') return;
    const pending = this.current;
    if (!pending || pending.id !== event.id) return;
    this.finish(pending, event);
  }

  private onExit(worker: HistoryImportWorkerProcess, reason: unknown): void {
    if (worker !== this.worker) return;
    this.worker = null;
    this.options.debugLog?.write('history', 'search_worker.exited', { reason: String(reason) });
    if (this.current) this.finish(this.current, { error: `the history search worker stopped (${String(reason)})` });
  }

  private timedOut(pending: PendingSearch): void {
    if (this.current !== pending) return;
    this.options.debugLog?.write('history', 'search_worker.timeout', { method: pending.call.method });
    this.stopWorker();
    this.finish(pending, { error: 'History search took too long' });
  }

  private finish(pending: PendingSearch, result: { value?: unknown; error?: string }): void {
    if (pending.timer) clearTimeout(pending.timer);
    if (this.current === pending) this.current = null;
    if (result.error !== undefined) pending.reject(new Error(result.error));
    else pending.resolve(result.value);
    this.next();
  }

  private scheduleIdleStop(): void {
    if (this.idleTimer || !this.worker) return;
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null;
      if (!this.current && this.queue.length === 0) this.stopWorker();
    }, this.options.idleMs ?? IDLE_STOP_MS);
    this.idleTimer.unref?.();
  }

  private stopWorker(): void {
    const worker = this.worker;
    this.worker = null;
    worker?.kill();
  }
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
