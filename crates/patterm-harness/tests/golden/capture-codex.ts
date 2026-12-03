// Captures tests/goldens/codex/projection.json from today's TypeScript
// service. It runs the real CodexAppServerService against a replay fake
// app-server that answers from tests/fixtures/codex/projection.json and plays
// each step's frames when the service renames the thread to the step's name,
// then records the snapshot in the shape the Rust projection serves.
//
// From the repository root:
//   node_modules/.bin/esbuild crates/patterm-harness/tests/golden/capture-codex.ts \
//     --bundle --platform=node --format=cjs --outfile=<scratch>/capture-codex.js
//   node <scratch>/capture-codex.js

import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { serializeRuntimeState } from '../../../../app/Agents/SessionRuntimeState';
import { CodexAppServerService } from '../../../../app/Services/CodexAppServerService';
import { DatabaseService } from '../../../../app/Services/DatabaseService';
import { TranscriptImageStore } from '../../../../app/Services/TranscriptImageStore';
import { contractSnapshot, crate, loadFixture, mask, writeGolden } from './contract';

type JsonRecord = Record<string, unknown>;

async function main(): Promise<void> {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-golden-codex-'));
  try {
    const fixture = loadFixture(path.join(crate, 'tests/fixtures/codex/projection.json'), scratch);
    const socketPath = path.join(scratch, 'app.sock');
    const server = replay(fixture);
    await new Promise<void>((resolve) => server.listen(socketPath, resolve));

    const database = new DatabaseService(path.join(scratch, 'data'));
    database.initialize();
    const now = new Date().toISOString();
    database.connection.prepare('insert into projects (id,name,path,created_at,updated_at) values (?,?,?,?,?)').run('project_test', 'Test', scratch, now, now);
    database.connection.prepare(`insert into processes (id,project_id,kind,name,status,cwd,argv,created_at,updated_at) values ('process_test','project_test','agent','Codex','running',?,?,?,?)`)
      .run(scratch, JSON.stringify(['codex']), now, now);
    database.connection.prepare(`insert into sessions (id,project_id,process_id,harness,interface_mode,mcp_identity,resume_id,runtime_state,started_at,session_role,resume_status,created_by_actor,model)
      values ('session_test','project_test','process_test','codex','integrated','identity_test',?,?,?,'orchestrator','found','user','gpt-test')`)
      .run(fixture.thread, serializeRuntimeState({ hostKind: 'app-server', executable: 'codex', socketPath, pid: null }), now);

    const service = new CodexAppServerService(database, path.join(scratch, 'run'), process.env, process.execPath, undefined, {
      images: new TranscriptImageStore(path.join(scratch, 'images'))
    });
    const processId = 'process_test';
    await service.subscribe(processId, () => {});
    const client = (service as unknown as { clients: Map<string, { onNotification(handler: (notification: { method: string }) => void): () => void }> }).clients.get(socketPath)!;

    const steps: JsonRecord[] = [];
    for (const step of fixture.steps as JsonRecord[]) {
      if (typeof step.mode === 'string') await service.configure(processId, 'mode', step.mode);
      if ((step.frames as unknown[]).length) {
        const played = new Promise<void>((resolve) => {
          const off = client.onNotification(({ method }) => {
            if (method === 'fake/stepDone') { off(); resolve(); }
          });
        });
        await service.command(processId, 'rename', String(step.name));
        await played;
      }
      const snapshot = await service.conversation(processId) as unknown as JsonRecord;
      const controls = await service.controls(processId);
      steps.push({ name: step.name, snapshot: contractSnapshot(snapshot, controls) });
    }
    const older = [];
    for (const cursor of fixture.older as string[]) {
      const page = await service.olderMessages(processId, cursor);
      older.push({ cursor, page: { messages: (page.messages as JsonRecord).data, ...(page.cursor ? { cursor: page.cursor } : {}) } });
    }
    const taskOutputs = [];
    for (const task of fixture.taskOutputs as string[]) taskOutputs.push({ task, output: await service.taskOutput(processId, task) });

    service.disconnect();
    server.close();
    writeGolden(path.join(crate, 'tests/goldens/codex/projection.json'), mask({ steps, older, taskOutputs }, scratch));
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true });
  }
}

// The app-server side: answers requests from the fixture, and plays a step
// when asked to rename the thread to its name.
function replay(fixture: JsonRecord): net.Server {
  const responses = fixture.responses as JsonRecord;
  const threads = fixture.threads as JsonRecord;
  const items = fixture.items as Record<string, JsonRecord>;
  return net.createServer((socket) => {
    const send = (message: JsonRecord) => socket.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);
    let buffer = '';
    socket.on('data', (chunk) => {
      buffer += chunk.toString();
      for (let newline = buffer.indexOf('\n'); newline >= 0; newline = buffer.indexOf('\n')) {
        const message = JSON.parse(buffer.slice(0, newline)) as JsonRecord;
        buffer = buffer.slice(newline + 1);
        if (typeof message.method !== 'string') continue;
        const params = (message.params ?? {}) as JsonRecord;
        const reply = (result: unknown) => send({ id: message.id, result });
        if (message.method === 'thread/name/set') {
          reply({});
          const step = (fixture.steps as JsonRecord[]).find((candidate) => candidate.name === params.name)!;
          for (const frame of step.frames as JsonRecord[]) send(frame);
          send({ method: 'fake/stepDone', params: {} });
        } else if (message.method === 'thread/items/list') {
          reply(items[String(params.threadId)]?.[String(params.cursor ?? '')] ?? { data: [], nextCursor: null });
        } else if (message.method === 'thread/read') {
          reply({ thread: threads[String(params.threadId)] ?? { id: params.threadId } });
        } else if (message.method in responses) {
          reply(responses[message.method]);
        } else {
          send({ id: message.id, error: { code: -32601, message: `unknown ${message.method}` } });
        }
      }
    });
  });
}

void main().catch((error: unknown) => {
  console.error(error);
  process.exitCode = 1;
});
