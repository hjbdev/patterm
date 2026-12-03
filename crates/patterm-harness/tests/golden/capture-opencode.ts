// Captures tests/goldens/opencode/projection.json from today's TypeScript
// service. It runs the real OpenCodeServerService against a fake daemon that
// answers from tests/fixtures/opencode/projection.json and streams each
// step's events, then records the row events the service emitted and the
// snapshot, in the shape the Rust projection serves.
//
// From the repository root:
//   node_modules/.bin/esbuild crates/patterm-harness/tests/golden/capture-opencode.ts \
//     --bundle --platform=node --format=cjs --outfile=<scratch>/capture-opencode.js
//   node <scratch>/capture-opencode.js

import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import type { AddressInfo } from 'node:net';
import { OpenCodeServerService } from '../../../../app/Services/OpenCodeServerService';
import { DatabaseService } from '../../../../app/Services/DatabaseService';
import { TranscriptImageStore } from '../../../../app/Services/TranscriptImageStore';
import { contractSnapshot, crate, loadFixture, mask, writeGolden } from './contract';

type JsonRecord = Record<string, unknown>;

async function main(): Promise<void> {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-golden-opencode-'));
  try {
    const fixture = loadFixture(path.join(crate, 'tests/fixtures/opencode/projection.json'), scratch);
    const daemon = fake(fixture);
    await new Promise<void>((resolve) => daemon.server.listen(0, '127.0.0.1', resolve));
    const port = (daemon.server.address() as AddressInfo).port;
    fs.mkdirSync(path.join(scratch, 'state/opencode'), { recursive: true });
    fs.writeFileSync(path.join(scratch, 'state/opencode/service.json'), JSON.stringify({
      url: `http://127.0.0.1:${port}`, password: 'fixture', pid: process.pid, version: '2.0.0'
    }));

    const database = new DatabaseService(path.join(scratch, 'data'));
    database.initialize();
    const now = new Date().toISOString();
    database.connection.prepare('insert into projects (id,name,path,created_at,updated_at) values (?,?,?,?,?)').run('project_test', 'Test', scratch, now, now);
    database.connection.prepare(`insert into processes (id,project_id,kind,name,status,cwd,argv,created_at,updated_at) values ('process_test','project_test','agent','OpenCode','running',?,?,?,?)`)
      .run(scratch, JSON.stringify(['opencode']), now, now);
    database.connection.prepare(`insert into sessions (id,project_id,process_id,harness,interface_mode,mcp_identity,resume_id,started_at,session_role,resume_status,created_by_actor)
      values ('session_test','project_test','process_test','opencode','integrated','identity_test',?,?,'orchestrator','found','user')`)
      .run(fixture.session, now);

    const service = new OpenCodeServerService(database, { ...process.env, XDG_STATE_HOME: path.join(scratch, 'state') }, {
      images: new TranscriptImageStore(path.join(scratch, 'images')),
      settleMs: 30
    });
    const processId = 'process_test';
    const emitted: JsonRecord[] = [];
    const release = await service.subscribe(processId, (event) => emitted.push(event as unknown as JsonRecord));

    const steps: JsonRecord[] = [];
    for (const [index, step] of (fixture.steps as JsonRecord[]).entries()) {
      Object.assign(daemon.routes, step.routes ?? {});
      const from = emitted.length;
      const sentinel = `sentinel_${index}`;
      for (const event of step.events as JsonRecord[]) daemon.send(event);
      daemon.send({ type: 'session.inbox.enqueued', data: { sessionID: fixture.session, inboxID: sentinel, item: { type: 'user', payload: { text: sentinel } } } });
      await until(() => emitted.slice(from).some((event) => (event.message as JsonRecord | undefined)?.id === sentinel));
      // Activity settles, and lookups for subagent events finish.
      await sleep(250);
      const events = emitted.slice(from).flatMap((event) => rowEvent(event, sentinel));
      const snapshot = await service.conversation(processId) as unknown as JsonRecord;
      const controls = await service.controls(processId);
      steps.push({ name: step.name, events, snapshot: contractSnapshot(snapshot, controls) });
    }
    const older = [];
    for (const cursor of fixture.older as string[]) {
      const page = await service.olderMessages(processId, cursor);
      older.push({ cursor, page: { messages: (page.messages as JsonRecord).data, ...(page.cursor ? { cursor: page.cursor } : {}) } });
    }
    const taskOutputs = [];
    for (const task of fixture.taskOutputs as string[]) taskOutputs.push({ task, output: await service.taskOutput(processId, task) });

    release();
    daemon.close();
    writeGolden(path.join(crate, 'tests/goldens/opencode/projection.json'), mask({ steps, older, taskOutputs }, scratch));
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true });
  }
}

// Row changes only: status, pending and turn events follow the stream's
// timing, which the two implementations schedule differently.
function rowEvent(event: JsonRecord, sentinel: string): JsonRecord[] {
  if (event.kind === 'replace') {
    const message = event.message as JsonRecord;
    return message.id === sentinel ? [] : [{ kind: 'replace', message }];
  }
  if (event.kind === 'append') {
    return [{ kind: 'append', id: event.id, delta: event.delta, messageKind: event.messageKind, ...(event.parentId ? { parentId: event.parentId } : {}) }];
  }
  return [];
}

// The daemon: routes by `METHOD path`, or `METHOD path#cursor=<cursor>` for a
// page read; anything else answers `{"data":{}}`.
function fake(fixture: JsonRecord): { server: http.Server; routes: JsonRecord; send(event: JsonRecord): void; close(): void } {
  const routes: JsonRecord = { ...(fixture.routes as JsonRecord) };
  const streams = new Set<http.ServerResponse>();
  const server = http.createServer((request, response) => {
    const url = new URL(request.url ?? '/', 'http://fake');
    if (url.pathname === '/api/info') return json(response, { version: '2.0.0', pid: process.pid });
    if (url.pathname === '/api/event') {
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      streams.add(response);
      // The daemon announces the connection first.
      response.write(`data: ${JSON.stringify({ type: 'server.connected', data: {} })}\n\n`);
      response.on('close', () => streams.delete(response));
      return;
    }
    request.resume();
    request.on('end', () => {
      const key = `${request.method} ${url.pathname}`;
      const cursor = url.searchParams.get('cursor');
      const routed = (cursor ? routes[`${key}#cursor=${cursor}`] : undefined) ?? routes[key];
      json(response, routed ?? { data: {} });
    });
  });
  return {
    server,
    routes,
    send: (event) => { for (const stream of streams) stream.write(`data: ${JSON.stringify(event)}\n\n`); },
    close: () => { for (const stream of streams) stream.end(); server.closeAllConnections(); server.close(); }
  };
}

function json(response: http.ServerResponse, value: unknown): void {
  response.writeHead(200, { 'content-type': 'application/json' });
  response.end(JSON.stringify(value));
}

async function until(check: () => boolean): Promise<void> {
  for (let waited = 0; !check(); waited += 10) {
    if (waited > 5_000) throw new Error('the step did not finish');
    await sleep(10);
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

void main().catch((error: unknown) => {
  console.error(error);
  process.exitCode = 1;
});
