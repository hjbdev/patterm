import { HistoryDatabaseService } from '../HistoryDatabaseService';
import { AgentHistoryReadService } from './AgentHistoryReadService';
import { runHistorySearch, type HistorySearchWorkerEvent, type HistorySearchWorkerRequest } from './HistoryKeywordSearch';

interface ParentPort {
  on(event: 'message', listener: (event: { data: unknown }) => void): void;
  postMessage(message: unknown): void;
}

// Answers history searches on its own read-only connection, one at a time,
// so a slow search never holds the app's main thread.
function startWorker(): void {
  const parentPort = (process as NodeJS.Process & { parentPort?: ParentPort }).parentPort;
  const send = (event: HistorySearchWorkerEvent) => {
    if (parentPort) parentPort.postMessage(event);
    // A send after the parent has gone is dropped rather than thrown.
    else if (process.connected) process.send?.(event, () => undefined);
  };
  let read: AgentHistoryReadService | null = null;
  const handle = (request: HistorySearchWorkerRequest) => {
    if (request.type === 'start') {
      const database = new HistoryDatabaseService(request.appDataPath, { mode: 'read', busyTimeoutMs: 250 });
      try {
        database.initialize({ migrate: false });
      } catch {
        // The first search retries opening it and reports what went wrong.
      }
      read = new AgentHistoryReadService(database, request.quietReplies ?? undefined);
      return;
    }
    try {
      if (!read) throw new Error('the history search worker has not started');
      send({ type: 'result', id: request.id, value: runHistorySearch(read, request) });
    } catch (error) {
      send({ type: 'result', id: request.id, error: error instanceof Error ? error.message : String(error) });
    }
  };
  if (parentPort) {
    parentPort.on('message', (event) => handle(event.data as HistorySearchWorkerRequest));
  } else {
    process.on('message', (message) => handle(message as HistorySearchWorkerRequest));
    process.once('disconnect', () => process.exit(0));
  }
}

if (require.main === module) startWorker();
