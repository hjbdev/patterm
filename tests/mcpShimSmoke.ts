import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { Client as LegacyClient } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport as LegacyTransport } from '@modelcontextprotocol/sdk/client/stdio.js';
import { ToolListChangedNotificationSchema } from '@modelcontextprotocol/sdk/types.js';
import { Client } from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import { buildSync } from 'esbuild';
import { ipcPath } from '../app/Platform/Ipc';

import { removeTree } from './fixtures/TempTree';
const descriptors: Array<{ name: string; namespace: string; description: string; inputSchema: Record<string, unknown>; changes?: string[]; usageNotes?: string[] }> = [
  { name: 'whoami', namespace: 'cli.meta', description: 'Return caller identity.', inputSchema: { $schema: 'http://json-schema.org/draft-07/schema#', type: 'object', additionalProperties: false, properties: {}, required: [] } },
  { name: 'spawn_process', namespace: 'cli.process', description: 'Start a process.', inputSchema: { type: 'object', properties: { argv: { type: 'array', items: { type: 'string' } } } } },
  { name: 'todo_create', namespace: 'todo', description: 'Create a todo.', inputSchema: { type: 'object', properties: { title: { type: 'string', minLength: 1 } }, required: ['title'] } },
  { name: 'help', namespace: 'meta', description: 'Describe a tool.', inputSchema: { type: 'object', properties: { tool: { type: 'string' } }, required: ['tool'] } }
];

async function main(): Promise<void> {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-shim-'));
  const socketPath = path.join(directory, 'mcp.sock');
  const executable = path.join(directory, 'shim.cjs');
  let catalogue = descriptors;
  const calls: Array<{ tool: string; args: unknown; version: number }> = [];
  const sockets = new Set<net.Socket>();
  let receiveInterrupted!: (socket: net.Socket) => void;
  const received = new Promise<net.Socket>((resolve) => { receiveInterrupted = resolve; });
  let execTarget: { command: string; args: string[]; env: Record<string, string> } | null = null;
  const registry = net.createServer((socket) => {
    sockets.add(socket);
    socket.once('close', () => sockets.delete(socket));
    // A shim that exits mid catalogue refresh resets its connection.
    socket.on('error', () => {});
    socket.setEncoding('utf8');
    let buffer = '';
    socket.on('data', (chunk) => {
      buffer += chunk;
      if (!buffer.includes('\n')) return;
      const request = JSON.parse(buffer.split('\n')[0]!) as { op?: string; tool?: string; args?: unknown; version: number; identity?: string };
      assert.equal(request.version, 2, 'new shims identify direct public requests');
      if (request.op === 'catalog') socket.end(`${JSON.stringify({ result: catalogue })}\n`);
      else if (request.op === 'mcp-exec') socket.end(`${JSON.stringify({ result: execTarget })}\n`);
      else {
        calls.push({ tool: request.tool!, args: request.args, version: request.version });
        if (request.tool === 'spawn_process') receiveInterrupted(socket);
        else socket.end(`${JSON.stringify({ result: { connected: true, tool: request.tool, args: request.args } })}\n`);
      }
    });
  });
  const listen = () => new Promise<void>((resolve, reject) => {
    registry.once('error', reject);
    registry.listen(ipcPath(socketPath), () => { registry.off('error', reject); resolve(); });
  });
  const close = () => new Promise<void>((resolve, reject) => {
    for (const socket of sockets) socket.destroy();
    registry.close((error) => error ? reject(error) : resolve());
  });

  const modern = new Client({ name: 'shim-modern-test', version: '1' }, { versionNegotiation: { mode: { pin: '2026-07-28' } } });
  const modernTransport = new StdioClientTransport({ command: process.execPath, args: [executable], env: { PATTERM_MCP_SOCKET: socketPath, PATTERM_MCP_CATALOGUE_REFRESH_MS: '100' }, stderr: 'pipe' });
  const legacy = new LegacyClient({ name: 'shim-legacy-test', version: '1' });
  const legacyTransport = new LegacyTransport({ command: process.execPath, args: [executable], env: { PATTERM_MCP_SOCKET: socketPath, PATTERM_MCP_CATALOGUE_REFRESH_MS: '100' }, stderr: 'pipe' });
  try {
    buildSync({ entryPoints: ['mcp/shim.ts'], outfile: executable, bundle: true, platform: 'node', format: 'cjs' });
    await listen();
    await modern.connect(modernTransport);
    assert.equal(modern.getProtocolEra(), 'modern', 'modern clients use the 2026-07-28 protocol');
    const list = await modern.listTools();
    assert.deepEqual(list.tools.map(({ name }) => name), descriptors.map(({ name }) => name), 'every public registry tool is directly listed');
    assert.deepEqual(list.tools.find(({ name }) => name === 'todo_create')?.inputSchema.required, ['title']);
    assert.deepEqual(list.tools.find(({ name }) => name === 'whoami')?.inputSchema, { type: 'object', additionalProperties: false }, 'listed schemas leave out $schema and empty lists but keep their constraints');
    const created = await modern.callTool({ name: 'todo_create', arguments: { title: 'Direct MCP' } });
    assert.equal(created.isError, undefined);
    assert.match(JSON.stringify(created), /Direct MCP/);
    const missing = await modern.callTool({ name: 'todo_create', arguments: {} });
    assert.equal(missing.isError, true, 'advertised schemas validate before forwarding');
    assert.equal(calls.some(({ tool, args }) => tool === 'todo_create' && !Object.keys(args as object).length), false);

    // --mcp-exec starts a server with environment Patterm holds. On Windows a
    // batch file runs through cmd.exe, and closing stdin ends the server's
    // whole tree; POSIX forwards signals instead.
    const serverScript = path.join(directory, 'exec-server.js');
    fs.writeFileSync(serverScript, [
      "process.stdout.write(JSON.stringify({ argv: process.argv.slice(2), secret: process.env.EXEC_SECRET, pid: process.pid }) + '\\n');",
      "process.stdin.on('data', (chunk) => process.stdout.write('echo:' + chunk));",
      // Outlive stdin, like a server that ignores EOF.
      'setInterval(() => {}, 1000);',
      ''
    ].join('\n'));
    const serverArgs = ['two words', 'a&b'];
    const serverEnv = { EXEC_SECRET: 'held by patterm' };
    if (process.platform === 'win32') {
      const batch = path.join(directory, 'exec server.cmd');
      fs.writeFileSync(batch, `@"${process.execPath}" "${serverScript}" %*\r\n`);
      execTarget = { command: batch, args: serverArgs, env: serverEnv };
    } else {
      execTarget = { command: process.execPath, args: [serverScript, ...serverArgs], env: serverEnv };
    }
    const execShim = spawn(process.execPath, [executable, '--mcp-exec', 'srv_exec'], { env: { ...process.env, PATTERM_MCP_SOCKET: socketPath, PATTERM_MCP_IDENTITY: 'mcp_exec' } });
    const execExited = new Promise<void>((resolve) => execShim.once('exit', () => resolve()));
    let execOutput = '';
    execShim.stdout.setEncoding('utf8');
    execShim.stdout.on('data', (chunk: string) => { execOutput += chunk; });
    const execLine = async (pattern: RegExp): Promise<string> => {
      const deadline = Date.now() + 10_000;
      while (!pattern.test(execOutput) && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 50));
      const match = pattern.exec(execOutput);
      assert.ok(match, `exec server output matches ${pattern}: ${execOutput}`);
      return match[0];
    };
    const started = JSON.parse(await execLine(/^\{.*\}$/m)) as { argv: string[]; secret: string; pid: number };
    assert.deepEqual(started.argv, serverArgs, 'arguments reach the server unchanged');
    assert.equal(started.secret, 'held by patterm', 'the server gets the environment from Patterm');
    execShim.stdin.write('ping\n');
    await execLine(/^echo:ping$/m);
    if (process.platform === 'win32') execShim.stdin.end();
    else execShim.kill('SIGTERM');
    await execExited;
    const alive = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };
    const serverDeadline = Date.now() + 5_000;
    while (alive(started.pid) && Date.now() < serverDeadline) await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal(alive(started.pid), false, 'the server ends with the shim');

    const pid = modernTransport.pid;
    const initial = await modern.callTool({ name: 'whoami', arguments: {} }, { timeout: 2_000 });
    assert.notEqual(initial.isError, true, 'a complete response succeeds when its socket closes');
    const interrupted = modern.callTool({ name: 'spawn_process', arguments: { argv: ['sleep', '10'] } }, { timeout: 2_000 });
    await received;
    await close();
    const failure = await interrupted;
    assert.equal(failure.isError, true, 'a registry disconnect returns an explicit MCP failure');
    assert.match(JSON.stringify(failure), /command may have run and was not retried/);
    await listen();
    const recovered = await modern.callTool({ name: 'whoami', arguments: {} }, { timeout: 2_000 });
    assert.notEqual(recovered.isError, true, 'the next request reconnects to the restarted registry');
    assert.equal(modernTransport.pid, pid, 'recovery keeps the same shim process');
    assert.deepEqual(calls.map(({ tool }) => tool), ['todo_create', 'whoami', 'spawn_process', 'whoami']);

    await legacy.connect(legacyTransport);
    assert.deepEqual((await legacy.listTools()).tools.map(({ name }) => name), descriptors.map(({ name }) => name), 'legacy initialize clients see the same direct tools');
    assert.notEqual((await legacy.callTool({ name: 'whoami', arguments: {} })).isError, true);

    // A redeployed app's catalogue reaches running shims. Clients that honour
    // tools/list_changed re-list; others get a one-time note on their next
    // tool response, even one the SDK rejects.
    let listChanged = 0;
    legacy.setNotificationHandler(ToolListChangedNotificationSchema, () => { listChanged += 1; });
    const announced = async (count: number) => {
      const deadline = Date.now() + 5_000;
      while (listChanged < count && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 50));
      assert.ok(listChanged >= count, 'the shim announces a changed catalogue');
      // Past the refresh that sent it and the re-list grace period.
      await new Promise((resolve) => setTimeout(resolve, 300));
    };
    const texts = (result: unknown) => ((result as { content: Array<{ text: string }> }).content).map(({ text }) => text);
    catalogue = descriptors.filter(({ name }) => name !== 'help').map((tool) =>
      tool.name === 'todo_create' ? { ...tool, inputSchema: { type: 'object', properties: { title: { type: 'string' }, priority: { type: 'number' } }, required: ['title', 'priority'] } }
        : tool.name === 'spawn_process' ? { ...tool, changes: ['context'] } : tool);
    await announced(1);
    const rejectedCall = await legacy.callTool({ name: 'todo_create', arguments: { title: 'Old schema' } });
    assert.equal(rejectedCall.isError, true, 'a call the new schema refuses still fails');
    assert.match(texts(rejectedCall).at(-1)!, /\(changed: todo_create; removed: help\)\. This session cannot see the changes/, 'and carries the note; unadvertised fields are not changes');
    assert.equal(texts(await legacy.callTool({ name: 'whoami', arguments: {} })).length, 1, 'the note is not repeated');

    const seen = listChanged;
    catalogue = [
      ...catalogue.map((tool) => tool.name === 'whoami' ? { ...tool, description: 'Return caller identity and role.' } : tool),
      { name: 'routine_schedule_once', namespace: 'routine', description: 'Run a routine once.', inputSchema: { type: 'object', properties: { at: { type: 'string' } }, required: ['at'] } }
    ];
    await announced(seen + 1);
    await assert.rejects(legacy.callTool({ name: 'help', arguments: { tool: 'whoami' } }),
      /new: routine_schedule_once; changed: whoami, todo_create; removed: help/, 'a call to a removed tool carries the next note');

    const relisted = await modern.listTools();
    assert.deepEqual(relisted.tools.map(({ name }) => name), catalogue.map(({ name }) => name), 'a re-list sees added and removed tools');
    assert.equal(relisted.tools.find(({ name }) => name === 'whoami')?.description, 'Return caller identity and role.', 'and changed descriptions');
    assert.equal(texts(await modern.callTool({ name: 'routine_schedule_once', arguments: { at: 'tomorrow' } })).length, 1, 'a client that re-listed gets no note');
    assert.equal((await modern.callTool({ name: 'routine_schedule_once', arguments: {} })).isError, true, 'new tools validate against their schema');
    assert.deepEqual(calls.at(-1), { tool: 'routine_schedule_once', args: { at: 'tomorrow' }, version: 2 });

    // Harnesses without native code mode declare core tools in full, plus help
    // and execute to discover and run peripheral Patterm tools and external MCP
    // servers. Packaged builds use the native shim, so it gets the same checks
    // whenever it has been built. Not on Windows: this test registry closes the
    // pipe after each reply, which the native shim's second request there
    // reports as a disconnect. Patterm's registry keeps the connection open.
    catalogue = [
      ...descriptors.map((tool) => tool.name === 'spawn_process' ? { ...tool, usageNotes: ['Kept in full.'] } : tool),
      { name: 'execute', namespace: 'meta', description: 'Run JS in Patterm code mode.', inputSchema: { type: 'object', properties: { code: { type: 'string' } }, required: ['code'] } }
    ];
    const native = path.resolve('target', process.env.PATTERM_NATIVE_PROFILE ?? 'debug', process.platform === 'win32' ? 'patterm-mcp.exe' : 'patterm-mcp');
    const shims: Array<[string, string, string[]]> = [['JS', process.execPath, [executable]], ...(process.platform !== 'win32' && fs.existsSync(native) ? [['native', native, []] as [string, string, string[]]] : [])];
    if (shims.length === 1) console.log('mcp shim smoke: native shim not built, code mode checked on the JS shim only');
    for (const [label, command, args] of shims) {
      const codeMode = new Client({ name: `shim-codemode-${label}`, version: '1' });
      try {
        await codeMode.connect(new StdioClientTransport({ command, args, env: { PATTERM_MCP_SOCKET: socketPath, PATTERM_MCP_CODEMODE: '1' }, stderr: 'pipe' }));
        const listed = await codeMode.listTools();
        // The deprecated JS shim keeps its older core list.
        const core = [...(label === 'JS' ? ['whoami'] : []), 'spawn_process', 'help', 'execute'];
        assert.deepEqual(listed.tools.map(({ name }) => name), core, `the ${label} code-mode shim declares core tools, help and execute (and retires call)`);
        assert.match(listed.tools.find(({ name }) => name === 'spawn_process')!.description!, /Kept in full\./, `${label} core tools keep their usage notes`);
        assert.match(listed.tools.find(({ name }) => name === 'help')!.description!, /run them with execute/);
        const viaExecute = await codeMode.callTool({ name: 'execute', arguments: { code: 'return await patterm.todo_create({ title: "Through code mode" })' } });
        assert.notEqual(viaExecute.isError, true, `${label} execute succeeds: ${JSON.stringify(viaExecute.content)}`);
        assert.deepEqual(calls.at(-1), { tool: 'execute', args: { code: 'return await patterm.todo_create({ title: "Through code mode" })' }, version: 2 }, `${label} execute forwards to the registry`);
        assert.equal((await codeMode.callTool({ name: 'execute', arguments: {} })).isError, true, `${label} execute requires code`);
      } finally {
        await codeMode.close();
      }
    }
  } finally {
    await modern.close();
    await legacy.close();
    if (registry.listening) await close();
    removeTree(directory);
  }
}

void main().then(() => console.log('mcp shim smoke ok')).catch((error: unknown) => {
  console.error(error);
  process.exitCode = 1;
});
