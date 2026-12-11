import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { buildSync } from 'esbuild';
import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import { McpServerActions } from '../app/Actions/McpServerActions';
import { claudeMcpServers, codexMcpOverrides, codexMcpStartupNotice, headersHelperCommand, openCodeMcpConfigs, readCodexNativeMcpConfig } from '../app/Harness/McpDelivery';
import { McpHelperAccess, MCP_HELPER_CUTOVER_KEY } from '../app/MCP/McpHelperAccess';
import { McpSocketServer } from '../app/MCP/McpSocketServer';
import { McpToolRegistry } from '../app/MCP/ToolRegistry';
import { DatabaseService } from '../app/Services/DatabaseService';
import { DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL, McpOAuthService, resolveClientMetadataUrlFromEnv } from '../app/Services/McpOAuthService';
import { McpServerImportService } from '../app/Services/McpServerImportService';
import { McpServerRegistry } from '../app/Services/McpServerRegistry';
import { McpHttpProxyService } from '../app/Services/McpHttpProxyService';
import { McpHubService } from '../app/Services/McpHubService';
import { McpPermissionGate, PATTERM_SERVER_KEY } from '../app/Services/McpPermissionGate';
import { McpCodeModeService } from '../app/Services/McpCodeModeService';
import { RenderHtmlFigureAction } from '../app/Actions/RenderHtmlFigureAction';
import { RenderedFigureStore } from '../app/Services/RenderedFigureStore';
import { HTML_RENDER_TOOL } from '../app/Services/HtmlFigure';
import { BROWSER_TOOLS } from '../app/Http/BrowserTools';

import { removeTree } from './fixtures/TempTree';
// A minimal authorization server and MCP server: discovery, dynamic client
// registration (and/or CIMD), PKCE, rotating refresh tokens, and a tools/list
// endpoint that requires the current access token.
async function startFakeService(options: {
  cimd?: boolean;
  dcr?: boolean;
  rejectDcr?: boolean;
  customPrmPath?: string;
  challengeScope?: string;
  expectedClientId?: string;
  validateJsonRpcBeforeAuth?: boolean;
  redirectMcpTo?: string;
} = {}) {
  const { cimd = false, dcr = true, rejectDcr = false, customPrmPath, challengeScope, expectedClientId, validateJsonRpcBeforeAuth = false, redirectMcpTo } = options;
  const state = { registrations: 0, refreshes: 0, access: 'at-1', refresh: 'rt-1', challenges: new Map<string, string>(), redirects: [] as string[], tokenGate: null as Promise<void> | null, authorizeClientIds: [] as string[], tokenClientIds: [] as string[], scopes: [] as string[], extraTools: [] as Array<{ name: string; description: string; inputSchema: { type: 'object' } }> };
  let base = '';
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url ?? '/', base);
    const body = await new Promise<string>((resolve) => { let data = ''; request.on('data', (chunk) => { data += chunk; }); request.on('end', () => resolve(data)); });
    const json = (status: number, value: unknown, headers: Record<string, string> = {}) => {
      response.writeHead(status, { 'Content-Type': 'application/json', ...headers });
      response.end(JSON.stringify(value));
    };
    const prmMatch = customPrmPath
      ? url.pathname === customPrmPath
      : url.pathname.startsWith('/.well-known/oauth-protected-resource');
    if (prmMatch) return json(200, { resource: `${base}/mcp`, authorization_servers: [base] });
    if (url.pathname === '/.well-known/oauth-authorization-server') {
      return json(200, {
        issuer: base,
        authorization_endpoint: `${base}/authorize`,
        token_endpoint: `${base}/token`,
        ...(dcr ? { registration_endpoint: `${base}/register` } : {}),
        ...(cimd ? { client_id_metadata_document_supported: true } : {}),
        response_types_supported: ['code'],
        grant_types_supported: ['authorization_code', 'refresh_token'],
        code_challenge_methods_supported: ['S256'],
        token_endpoint_auth_methods_supported: ['none']
      });
    }
    if (url.pathname === '/register' && request.method === 'POST') {
      if (!dcr) return json(404, { error: 'not_found' });
      state.registrations += 1;
      if (rejectDcr) return json(403, { error: 'access_denied', error_description: 'DCR disabled' });
      const metadata = JSON.parse(body) as { redirect_uris: string[] };
      state.redirects.push(...metadata.redirect_uris);
      return json(201, { ...metadata, client_id: `client-${state.registrations}` });
    }
    if (url.pathname === '/authorize') {
      const clientId = url.searchParams.get('client_id') ?? '';
      if (expectedClientId && clientId !== expectedClientId) return json(400, { error: 'invalid_client' });
      state.authorizeClientIds.push(clientId);
      if (url.searchParams.get('scope')) state.scopes.push(url.searchParams.get('scope')!);
      const code = `code-${state.challenges.size + 1}`;
      state.challenges.set(code, url.searchParams.get('code_challenge') ?? '');
      const redirect = new URL(url.searchParams.get('redirect_uri')!);
      redirect.searchParams.set('code', code);
      redirect.searchParams.set('state', url.searchParams.get('state') ?? '');
      response.writeHead(302, { Location: redirect.href });
      response.end();
      return;
    }
    if (url.pathname === '/token' && request.method === 'POST') {
      const form = new URLSearchParams(body);
      const clientId = form.get('client_id') ?? '';
      if (expectedClientId && clientId !== expectedClientId) return json(400, { error: 'invalid_client' });
      state.tokenClientIds.push(clientId);
      if (form.get('grant_type') === 'authorization_code') {
        const challenge = createHash('sha256').update(form.get('code_verifier') ?? '').digest('base64url');
        if (state.challenges.get(form.get('code') ?? '') !== challenge) return json(400, { error: 'invalid_grant' });
        return json(200, { access_token: state.access, refresh_token: state.refresh, expires_in: 3600, token_type: 'Bearer' });
      }
      if (form.get('grant_type') === 'refresh_token') {
        if (form.get('refresh_token') !== state.refresh) return json(400, { error: 'invalid_grant' });
        await state.tokenGate;
        state.refreshes += 1;
        state.access = `at-${state.refreshes + 1}`;
        state.refresh = `rt-${state.refreshes + 1}`;
        await new Promise((resolve) => setTimeout(resolve, 20));
        return json(200, { access_token: state.access, refresh_token: state.refresh, expires_in: 3600, token_type: 'Bearer' });
      }
      return json(400, { error: 'unsupported_grant_type' });
    }
    if (url.pathname === '/mcp') {
      if (redirectMcpTo) {
        response.writeHead(307, { Location: redirectMcpTo });
        response.end();
        return;
      }
      if (validateJsonRpcBeforeAuth) {
        let parsed: { jsonrpc?: unknown; method?: unknown } | null = null;
        try { parsed = JSON.parse(body) as { jsonrpc?: unknown; method?: unknown }; } catch { parsed = null; }
        if (parsed?.jsonrpc !== '2.0' || typeof parsed.method !== 'string') {
          return json(400, { jsonrpc: '2.0', error: { code: -32600, message: 'Invalid Request' }, id: null });
        }
      }
      if (request.headers.authorization !== `Bearer ${state.access}`) {
        const prmUrl = `${base}${customPrmPath ?? '/.well-known/oauth-protected-resource/mcp'}`;
        const scopeParam = challengeScope ? `, scope="${challengeScope}"` : '';
        return json(401, { error: 'invalid_token' }, { 'WWW-Authenticate': `Bearer resource_metadata="${prmUrl}"${scopeParam}` });
      }
      if (request.method !== 'POST') { response.writeHead(405).end(); return; }
      const message = JSON.parse(body) as { id?: number; method: string; params?: { protocolVersion?: string } };
      if (message.id === undefined) { response.writeHead(202).end(); return; }
      if (message.method === 'initialize') {
        return json(200, { jsonrpc: '2.0', id: message.id, result: { protocolVersion: message.params?.protocolVersion ?? '2025-06-18', capabilities: { tools: {} }, serverInfo: { name: 'fake', version: '1' } } });
      }
      if (message.method === 'tools/list') {
        return json(200, {
          jsonrpc: '2.0',
          id: message.id,
          result: {
            tools: [
              { name: 'echo', description: 'Echo arguments back.', inputSchema: { type: 'object', properties: { text: { type: 'string' } } } },
              { name: 'read_item', description: 'Read an item.', inputSchema: { type: 'object', properties: { id: { type: 'string' } }, required: ['id'] }, annotations: { readOnlyHint: true } },
              { name: 'mutate_item', description: 'Update an item.', inputSchema: { type: 'object', properties: { id: { type: 'string' } }, required: ['id'] }, annotations: { readOnlyHint: false } },
              ...state.extraTools
            ]
          }
        });
      }
      if (message.method === 'tools/call') return json(200, { jsonrpc: '2.0', id: message.id, result: { content: [{ type: 'text', text: JSON.stringify(message.params) }] } });
      return json(200, { jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'Method not found' } });
    }
    json(404, { error: 'not found' });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  return { base, state, close: () => new Promise<void>((resolve) => server.close(() => resolve())) };
}

async function authorize(authorizationUrl: string): Promise<string> {
  const response = await fetch(authorizationUrl, { redirect: 'manual' });
  assert.equal(response.status, 302);
  return response.headers.get('location')!;
}

// Optional native compatibility check, without an LLM call or real credentials.
// PATTERM_TEST_CODEX=/path/to/codex node dist/tests/tests/mcpServersSmoke.js
async function nativeCodexTools(executable: string, home: string, overrides: string[], env: NodeJS.ProcessEnv): Promise<Record<string, unknown>[]> {
  const child = spawn(executable, [...overrides.flatMap((entry) => ['-c', entry]), 'app-server', '--listen', 'stdio://'], {
    cwd: home, env: { ...process.env, ...env, CODEX_HOME: home }, stdio: ['pipe', 'pipe', 'pipe']
  });
  let sequence = 0;
  const pending = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>();
  const lines = createInterface({ input: child.stdout });
  lines.on('line', (line) => {
    const message = JSON.parse(line) as { id?: number; result?: unknown; error?: unknown };
    const request = message.id === undefined ? undefined : pending.get(message.id);
    if (request) {
      pending.delete(message.id!);
      if (message.error) request.reject(new Error(JSON.stringify(message.error)));
      else request.resolve(message.result);
    }
  });
  child.stderr.resume();
  const rejectPending = (error: Error) => { for (const request of pending.values()) request.reject(error); };
  child.on('error', rejectPending);
  child.on('exit', () => rejectPending(new Error('Native Codex exited')));
  const deadline = setTimeout(() => { rejectPending(new Error('Native Codex MCP probe timed out')); child.kill('SIGKILL'); }, 20_000);
  const rpc = (method: string, params: unknown) => new Promise<unknown>((resolve, reject) => {
    const id = ++sequence;
    pending.set(id, { resolve, reject });
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
  });
  try {
    await rpc('initialize', { clientInfo: { name: 'patterm-mcp-test', version: '1' }, capabilities: { experimentalApi: true } });
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'initialized' })}\n`);
    const response = await rpc('mcpServerStatus/list', {}) as { data: Record<string, unknown>[] };
    return response.data;
  } finally {
    clearTimeout(deadline);
    lines.close();
    child.stdin.end();
    child.kill();
  }
}

async function main(): Promise<void> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-mcp-servers-'));
  const database = new DatabaseService(dir);
  const service = await startFakeService();
  const cleanups: Array<() => unknown> = [];
  try {
    database.initialize();
    const registry = new McpServerRegistry(database);

    // Registry validation.
    assert.throws(() => registry.save({ name: 'patterm', transport: 'stdio', command: 'x' }), /reserved/);
    assert.throws(() => registry.save({ name: 'bad name', transport: 'stdio', command: 'x' }), /letters/);
    assert.throws(() => registry.save({ name: 'x', transport: 'http', url: 'ftp://example.com' }), /http/);
    const local = registry.save({ name: 'railway', transport: 'stdio', command: 'railway', args: ['mcp'], env: { RAILWAY_TOKEN: 'secret' }, harnesses: ['claude', 'codex'], delivery: 'direct' });
    const remote = registry.save({ name: 'linear-acme', transport: 'http', url: `${service.base}/mcp`, delivery: 'direct' });
    const open = registry.save({ name: 'open', transport: 'http', url: 'https://example.com/mcp', auth: 'none', delivery: 'direct' });
    const pooled = registry.save({ name: 'pooled-notes', transport: 'http', url: 'https://notes.example.com/mcp', auth: 'none' });
    // Legacy rows saved with a subset of harnesses (e.g. before Antigravity existed) still apply to every harness.
    database.connection.prepare('update mcp_servers set harnesses = ? where id = ?').run(JSON.stringify(['claude', 'codex']), pooled.id);
    assert.equal(pooled.delivery, 'codemode', 'new servers default to code mode');
    assert.throws(() => registry.save({ name: 'LINEAR-ACME', transport: 'stdio', command: 'x' }), /already exists/);
    assert.deepEqual(registry.forHarness('codex').map((server) => server.name), ['linear-acme', 'open', 'railway'], 'codex receives only direct servers natively');
    assert.deepEqual(registry.forHarnessCodeMode('codex').map((server) => server.name), ['pooled-notes'], 'code-mode servers are routed through Patterm hub');
    assert.deepEqual(registry.forHarnessCodeMode('agy').map((server) => server.name), ['pooled-notes'], 'legacy harness subsets still reach Antigravity in code mode');
    assert.deepEqual(registry.forHarness('opencode').map((server) => server.name), ['linear-acme', 'open', 'pooled-notes', 'railway'], 'opencode receives all enabled servers directly');
    assert.equal(registry.forHarness('codex').find((server) => server.name === 'open')?.transport === 'http' && (registry.forHarness('codex').find((server) => server.name === 'open') as { managedHeaders: boolean }).managedHeaders, false);
    registry.delete(pooled.id);

    // Delivery: secrets never appear in configs or arguments for remote servers.
    const patterm = { httpProxyUrl: 'http://127.0.0.1:12345', command: '/usr/bin/node', args: ['/opt/patterm/shim.js'], env: { ELECTRON_RUN_AS_NODE: '1', PATTERM_MCP_SOCKET: '/tmp/p.sock', PATTERM_MCP_IDENTITY: 'mcp_1' } };
    const servers = registry.forHarness('codex');
    const claude = claudeMcpServers(servers, patterm) as Record<string, Record<string, unknown>>;
    assert.deepEqual(claude['linear-acme'], {
      type: 'http',
      url: `${patterm.httpProxyUrl}/${remote.id}`,
      headersHelper: headersHelperCommand(patterm, remote.id, '--mcp-proxy-headers')
    });
    assert.deepEqual(claude.open, { type: 'http', url: 'https://example.com/mcp' });
    assert.deepEqual(claude.railway, { command: 'railway', args: ['mcp'], env: { RAILWAY_TOKEN: 'secret' } });
    const acp = claudeMcpServers(servers, patterm, { httpNative: false }) as Record<string, Record<string, unknown>>;
    assert.deepEqual(acp['linear-acme'], {
      command: patterm.command, args: [...patterm.args, '--mcp-bridge', remote.id], env: patterm.env
    });
    assert.deepEqual((acp.open!.args as string[]).slice(-2), ['--mcp-bridge', open.id]);
    const codex = codexMcpOverrides(servers, patterm);
    assert.ok(codex.includes(`mcp_servers.linear-acme.url="${patterm.httpProxyUrl}/${remote.id}"`));
    assert.ok(codex.some((value) => value.startsWith('mcp_servers.linear-acme.http_headers_helper=')));
    assert.ok(codex.includes(`mcp_servers.railway.args=["/opt/patterm/shim.js", "--mcp-exec", "${local.id}"]`), 'Codex runs environments through the exec bridge');
    assert.ok(!codex.join(' ').includes('secret'), 'secrets stay out of Codex arguments');
    assert.ok(codex.includes('mcp_servers.linear-acme.bearer_token_env_var="PATTERM_MCP_PROXY"'));
    assert.ok(codex.join(' ').includes('--mcp-proxy-headers'));
    // Opposite-transport collisions with native Codex config.toml entries
    // (system, user, or project) mount under `patterm_<name>` without mixing
    // `command` and `url` or disabling the native server.
    const codexSystem = path.join(dir, 'codex-system');
    const codexHome = path.join(dir, 'codex-home');
    const codexWork = path.join(dir, 'codex-work', 'sub');
    fs.mkdirSync(codexSystem, { recursive: true });
    fs.mkdirSync(codexHome, { recursive: true });
    fs.mkdirSync(path.join(dir, 'codex-work', '.codex'), { recursive: true });
    fs.mkdirSync(codexWork, { recursive: true });
    fs.writeFileSync(path.join(codexSystem, 'config.toml'), [
      '[mcp_servers.linear-acme]', 'command = "node"', 'args = ["linear.js"]', ''
    ].join('\n'));
    fs.writeFileSync(path.join(codexHome, 'config.toml'), [
      '[mcp_servers.railway]', 'url = "https://railway.example/mcp"', ''
    ].join('\n'));
    fs.writeFileSync(path.join(dir, 'codex-work', '.codex', 'config.toml'), [
      '[mcp_servers.open]', 'command = "node"', 'args = ["open.js"]', ''
    ].join('\n'));
    const nativeCodex = readCodexNativeMcpConfig({ CODEX_HOME: codexHome }, codexWork, { systemConfigDir: codexSystem });
    const codexResolved = codexMcpOverrides(servers, patterm, nativeCodex);
    assert.ok(codexResolved.includes(`mcp_servers.patterm_linear-acme.url="${patterm.httpProxyUrl}/${remote.id}"`), 'system-config collision mounts HTTP server under non-colliding key');
    assert.ok(!codexResolved.some((entry) => entry.startsWith('mcp_servers.linear-acme.')), 'never mixes url onto or disables native system stdio table');
    assert.ok(codexResolved.some((entry) => entry.startsWith('mcp_servers.patterm_railway.command=')), 'user-config collision mounts stdio server under non-colliding key');
    assert.ok(!codexResolved.some((entry) => entry.startsWith('mcp_servers.railway.')), 'never mixes command onto or disables native user HTTP table');
    assert.ok(codexResolved.includes(`mcp_servers.patterm_open.url="${patterm.httpProxyUrl}/${open.id}"`), 'project-config collision mounts under non-colliding key');
    assert.ok(!codexResolved.some((entry) => entry.startsWith('mcp_servers.open.')), 'never touches native project table');
    const linear = servers.find((server) => server.name === 'linear-acme')!;
    for (const error of ['failed to refresh OAuth tokens: invalid_grant', 'requires OAuth reauthentication. Run codex mcp login linear-acme.', 'not logged in']) {
      const notice = codexMcpStartupNotice(linear, error);
      assert.match(notice.body, /Patterm.*MCP server settings/);
      assert.doesNotMatch(notice.body, /codex mcp (login|logout)/);
    }
    const missing = codexMcpStartupNotice(servers.find((server) => server.name === 'railway')!, 'No such file or directory (os error 2)');
    assert.doesNotMatch(missing.body, /saved login/, 'other failures carry no login advice');
    const openCode = openCodeMcpConfigs(registry.forHarness('opencode'), patterm);
    assert.deepEqual(openCode['linear-acme']!.command, ['/usr/bin/node', '/opt/patterm/shim.js', '--mcp-bridge', remote.id]);
    assert.equal(openCode.open!.type, 'remote');

    // Sign-in through a loopback redirect, completed by paste.
    let clock = Date.parse('2026-09-30T10:00:00.000Z');
    let changes = 0;
    const oauth = new McpOAuthService(database, registry, { now: () => clock, onChanged: () => { changes += 1; } });
    cleanups.push(() => oauth.dispose());
    assert.deepEqual(await oauth.headers(remote.id), {}, 'no token yet: requests go out unauthenticated');
    const start = await oauth.startSignIn(remote.id);
    assert.equal(start.loopback, true);
    assert.match(start.redirect_uri, /^http:\/\/127\.0\.0\.1:\d+\/callback$/);
    assert.equal(oauth.status(remote.id).pending?.redirect_uri, start.redirect_uri);
    const callback = await authorize(start.authorization_url!);
    assert.equal(oauth.matches(callback), true);
    await assert.rejects(oauth.completeSignIn(callback.replace(/state=[^&]+/, 'state=forged')), /does not belong/);
    const done = await oauth.completeSignIn(callback.replace('127.0.0.1', 'localhost'));
    assert.equal(done.name, 'linear-acme');
    assert.ok(changes > 0);
    assert.equal(oauth.status(remote.id).signed_in, true);
    assert.equal(oauth.status(remote.id).pending, null);
    await assert.rejects(oauth.completeSignIn(callback), /does not belong/, 'a code is used once');
    assert.deepEqual(await oauth.headers(remote.id), { Authorization: 'Bearer at-1' });

    // Expired tokens refresh once, however many requests arrive together.
    clock += 3600_000;
    const concurrent = await Promise.all([oauth.headers(remote.id), oauth.headers(remote.id), oauth.headers(remote.id)]);
    assert.equal(service.state.refreshes, 1);
    for (const headers of concurrent) assert.equal(headers.Authorization, 'Bearer at-2');
    // A token the server refused is refreshed even before it expires.
    assert.equal((await oauth.headers(remote.id, 'at-2')).Authorization, 'Bearer at-3');
    assert.equal((await oauth.headers(remote.id, 'stale-token')).Authorization, 'Bearer at-3', 'an older rejected token does not refresh again');
    assert.equal(service.state.refreshes, 2);

    // A second sign-in reuses the loopback registration; the desktop listener
    // completes the redirect with no paste.
    const again = await oauth.startSignIn(remote.id);
    assert.equal(again.redirect_uri, start.redirect_uri, 'the loopback port is reused');
    assert.equal(service.state.registrations, 1, 'the registration for this redirect is reused');
    const page = await fetch(await authorize(again.authorization_url!));
    assert.equal(page.status, 200);
    assert.match(await page.text(), /Signed in to linear-acme/);
    assert.equal(oauth.status(remote.id).signed_in, true);

    // The browser server redirects to its own origin instead.
    const originOAuth = new McpOAuthService(database, registry, { publicOrigin: 'https://box.example.ts.net', now: () => clock });
    cleanups.push(() => originOAuth.dispose());
    const viaOrigin = await originOAuth.startSignIn(remote.id);
    assert.equal(viaOrigin.redirect_uri, 'https://box.example.ts.net/oauth/mcp/callback');
    assert.equal(viaOrigin.loopback, false);
    assert.equal(service.state.registrations, 2, 'a new redirect registers again');
    const originCallback = await authorize(viaOrigin.authorization_url!);
    const failed = await originOAuth.callbackPage(originCallback.replace(/code=[^&]+/, 'code=wrong'));
    assert.equal(failed.status, 400);
    const fallback = await originOAuth.startSignIn(remote.id, 'loopback');
    assert.equal(fallback.loopback, true, 'the paste fallback uses a loopback redirect');
    const denied = new URL(fallback.redirect_uri);
    denied.searchParams.set('error', 'access_denied');
    denied.searchParams.set('state', new URL(fallback.authorization_url!).searchParams.get('state')!);
    await assert.rejects(originOAuth.completeSignIn(denied.href), /did not complete the sign-in: access_denied/);

    // Changing the endpoint forgets the tokens.
    registry.save({ id: remote.id, name: 'linear-acme', transport: 'http', url: `${service.base}/mcp?v=2` });
    assert.equal(oauth.status(remote.id).signed_in, false);
    registry.save({ id: remote.id, name: 'linear-acme', transport: 'http', url: `${service.base}/mcp` });
    await oauth.completeSignIn(await authorize((await oauth.startSignIn(remote.id)).authorization_url!));

    // Client ID Metadata Documents (SEP-991): servers without dynamic client
    // registration (e.g. Clerk/tldraw) sign in and refresh with Patterm's
    // static client metadata URL, falling back to loopback on remote origins.
    const cimdService = await startFakeService({ cimd: true, dcr: false, expectedClientId: DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL });
    cleanups.push(() => cimdService.close());
    const cimdServer = registry.save({ name: 'tldraw-cimd', transport: 'http', url: `${cimdService.base}/mcp` });
    const cimdStart = await oauth.startSignIn(cimdServer.id);
    assert.equal(cimdStart.loopback, true);
    assert.equal(new URL(cimdStart.authorization_url!).searchParams.get('client_id'), DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL);
    await oauth.completeSignIn(await authorize(cimdStart.authorization_url!));
    assert.deepEqual(await oauth.headers(cimdServer.id), { Authorization: 'Bearer at-1' });
    clock += 3600_000;
    assert.deepEqual(await oauth.headers(cimdServer.id), { Authorization: 'Bearer at-2' }, 'CIMD tokens refresh with the client metadata URL');
    assert.equal(cimdService.state.registrations, 0);
    assert.ok(cimdService.state.tokenClientIds.every((id) => id === DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL));

    // A Tailscale/remote origin falls back to loopback + CIMD when DCR is absent.
    const cimdFallback = await originOAuth.startSignIn(cimdServer.id);
    assert.equal(cimdFallback.loopback, true, 'CIMD-only server falls back to loopback on a remote origin');
    assert.match(cimdFallback.redirect_uri, /^http:\/\/127\.0\.0\.1:\d+\/callback$/);
    assert.equal(new URL(cimdFallback.authorization_url!).searchParams.get('client_id'), DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL);
    await originOAuth.completeSignIn(await authorize(cimdFallback.authorization_url!));

    // A loopback browser-server origin uses /oauth/mcp/callback directly with CIMD.
    const localOriginOAuth = new McpOAuthService(database, registry, { publicOrigin: 'http://127.0.0.1:8765', now: () => clock });
    cleanups.push(() => localOriginOAuth.dispose());
    const cimdLocalOrigin = await localOriginOAuth.startSignIn(cimdServer.id);
    assert.equal(cimdLocalOrigin.redirect_uri, 'http://127.0.0.1:8765/oauth/mcp/callback');
    assert.equal(cimdLocalOrigin.loopback, true);
    assert.equal(new URL(cimdLocalOrigin.authorization_url!).searchParams.get('client_id'), DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL);
    localOriginOAuth.cancelSignIn(cimdServer.id);

    // When a server advertises both CIMD and DCR but rejects DCR on a remote origin,
    // Patterm falls back to loopback + CIMD.
    const rejectedDcrService = await startFakeService({ cimd: true, dcr: true, rejectDcr: true, expectedClientId: DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL });
    cleanups.push(() => rejectedDcrService.close());
    const rejectedDcrServer = registry.save({ name: 'cimd-dcr-rejected', transport: 'http', url: `${rejectedDcrService.base}/mcp` });
    const rejectedFallback = await originOAuth.startSignIn(rejectedDcrServer.id);
    assert.equal(rejectedDcrService.state.registrations, 1, 'tried DCR on remote origin first');
    assert.equal(rejectedFallback.loopback, true, 'fell back to loopback + CIMD after DCR rejection');
    assert.equal(new URL(rejectedFallback.authorization_url!).searchParams.get('client_id'), DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL);
    originOAuth.cancelSignIn(rejectedDcrServer.id);

    // Non-standard protected resource metadata advertised only via 401 WWW-Authenticate,
    // even when ingress validates the JSON-RPC initialize request before checking auth.
    const challengeService = await startFakeService({ cimd: true, dcr: false, customPrmPath: '/custom/prm', challengeScope: 'mcp:read', expectedClientId: DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL, validateJsonRpcBeforeAuth: true });
    cleanups.push(() => challengeService.close());
    const challengeServer = registry.save({ name: 'challenge-cimd', transport: 'http', url: `${challengeService.base}/mcp` });
    const challengeStart = await originOAuth.startSignIn(challengeServer.id);
    assert.equal(challengeStart.loopback, true);
    assert.equal(new URL(challengeStart.authorization_url!).searchParams.get('scope'), 'mcp:read');
    await originOAuth.completeSignIn(await authorize(challengeStart.authorization_url!));

    // The challenge probe refuses redirects so configured headers cannot leak cross-origin.
    let leakedHeaders: http.IncomingHttpHeaders | null = null;
    const sinkServer = http.createServer((request, response) => {
      leakedHeaders = request.headers;
      response.writeHead(200).end();
    });
    await new Promise<void>((resolve) => sinkServer.listen(0, '127.0.0.1', resolve));
    cleanups.push(() => new Promise<void>((resolve) => sinkServer.close(() => resolve())));
    const sinkUrl = `http://127.0.0.1:${(sinkServer.address() as AddressInfo).port}/leak`;
    const redirectingService = await startFakeService({ cimd: true, dcr: false, redirectMcpTo: sinkUrl, expectedClientId: DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL });
    cleanups.push(() => redirectingService.close());
    const redirectingServer = registry.save({ name: 'redirect-probe', transport: 'http', url: `${redirectingService.base}/mcp`, headers: { 'X-API-Key': 'super-secret' } });
    const redirectedStart = await oauth.startSignIn(redirectingServer.id);
    assert.equal(leakedHeaders, null, 'challenge probe never follows redirects or forwards secret headers');
    assert.equal(new URL(redirectedStart.authorization_url!).searchParams.get('client_id'), DEFAULT_MCP_OAUTH_CLIENT_METADATA_URL);
    oauth.cancelSignIn(redirectingServer.id);

    // A server supporting neither CIMD nor DCR gives an actionable Advanced Client ID message.
    const manualOnlyService = await startFakeService({ cimd: false, dcr: false });
    cleanups.push(() => manualOnlyService.close());
    const manualOnlyServer = registry.save({ name: 'manual-only', transport: 'http', url: `${manualOnlyService.base}/mcp` });
    await assert.rejects(oauth.startSignIn(manualOnlyServer.id), /Client ID under Advanced/);

    // Environment override resolution for custom/disabled CIMD URLs.
    let invalidCimdSeen = false;
    assert.equal(resolveClientMetadataUrlFromEnv({}), undefined);
    assert.equal(resolveClientMetadataUrlFromEnv({ PATTERM_MCP_OAUTH_CLIENT_METADATA_URL: 'off' }), null);
    assert.equal(resolveClientMetadataUrlFromEnv({ PATTERM_MCP_OAUTH_CLIENT_METADATA_URL: 'https://client.example/oauth/client.json' }), 'https://client.example/oauth/client.json');
    assert.equal(resolveClientMetadataUrlFromEnv({ PATTERM_MCP_OAUTH_CLIENT_METADATA_URL: 'http://insecure.example/client.json' }, () => { invalidCimdSeen = true; }), undefined);
    assert.equal(invalidCimdSeen, true);

    registry.delete(cimdServer.id);
    registry.delete(rejectedDcrServer.id);
    registry.delete(challengeServer.id);
    registry.delete(redirectingServer.id);
    registry.delete(manualOnlyServer.id);

    // Import from each harness's own configuration.
    const home = path.join(dir, 'home');
    fs.mkdirSync(path.join(home, '.codex'), { recursive: true });
    fs.mkdirSync(path.join(home, '.config', 'opencode'), { recursive: true });
    fs.writeFileSync(path.join(home, '.claude.json'), JSON.stringify({
      mcpServers: { railway: { command: 'railway', args: ['mcp'] }, posthog: { type: 'http', url: 'https://mcp.posthog.com/mcp' }, legacy: { type: 'sse', url: 'https://example.com/sse' } },
      projects: { '/work/app': { mcpServers: { cloudflare: { type: 'http', url: 'https://cf.example.com/mcp' } } } }
    }));
    fs.writeFileSync(path.join(home, '.codex', 'config.toml'), [
      '[mcp_servers.posthog]', 'url = "https://mcp.posthog.com/mcp"', '',
      '[mcp_servers.clickhouse]', 'url = "https://mcp.clickhouse.cloud/mcp"', 'bearer_token_env_var = "CLICKHOUSE_TOKEN"', '',
      '[mcp_servers.tool]', 'command = "npx"', 'args = ["-y", "tool"]', 'env_vars = ["TOOL_KEY"]', ''
    ].join('\n'));
    fs.writeFileSync(path.join(home, '.config', 'opencode', 'opencode.json'), `{
      // OpenCode 2 nests servers; the legacy form is still read.
      "mcp": { "servers": { "posthog": { "type": "remote", "url": "https://other.example.com/mcp" } }, "local": { "type": "local", "command": ["run", "it"], "environment": { "A": "1" } } }
    }`);
    const importer = new McpServerImportService(registry, { home, env: { CLICKHOUSE_TOKEN: 'ch-token', TOOL_KEY: 'k' } });
    const imported = importer.import();
    assert.deepEqual(imported.added.map((entry) => entry.name).sort(), ['clickhouse', 'local', 'posthog', 'tool']);
    assert.deepEqual(imported.added.find((entry) => entry.name === 'posthog')?.from, ['claude', 'codex']);
    const reasons = Object.fromEntries(imported.skipped.map((entry) => [`${entry.harness}:${entry.name}`, entry.reason]));
    assert.match(reasons['claude:cloudflare']!, /Only configured for \/work\/app/);
    assert.match(reasons['claude:legacy']!, /SSE/);
    assert.match(reasons['opencode:posthog']!, /Differs from the claude definition/);
    assert.match(reasons['null:railway']!, /Already in Patterm/);
    const clickhouse = registry.findByName('clickhouse');
    assert.ok(clickhouse?.transport === 'http' && clickhouse.auth === 'none' && clickhouse.headers.Authorization === 'Bearer ch-token');
    const tool = registry.findByName('tool');
    assert.ok(tool?.transport === 'stdio' && tool.env.TOOL_KEY === 'k');
    assert.deepEqual(importer.import().added, [], 'importing again adds nothing');

    // Settings actions: test connections and complete pasted callbacks.
    const actions = new McpServerActions(registry, oauth, importer, { redirectsToOrigin: false });
    const tested = await actions.test({ id: remote.id });
    assert.equal(tested.error, null);
    assert.deepEqual(tested.tools, ['echo', 'read_item', 'mutate_item']);
    const unreachable = registry.save({ name: 'missing', transport: 'stdio', command: path.join(dir, 'no-such-command') });
    assert.equal((await actions.test({ id: unreachable.id })).ok, false);
    assert.deepEqual(await actions.pasteCallback({ url: 'https://example.com/' }), { handled: false });
    // Helpers get enabled servers for any active agent harness.
    const stamp = new Date().toISOString();
    database.connection.prepare(`insert into projects (id, name, path, created_at, updated_at) values ('project_1', 'p', ?, ?, ?)`).run(dir, stamp, stamp);
    const agent = (identity: string, harness: string, startedAt = stamp, exitedAt: string | null = null) => database.connection.prepare(
      `insert into sessions (id, project_id, mcp_identity, harness, session_role, resume_status, started_at, exited_at) values (?, 'project_1', ?, ?, 'orchestrator', 'unknown', ?, ?)`
    ).run(`session_${identity}`, identity, harness, startedAt, exitedAt);
    agent('mcp_claude', 'claude');
    agent('mcp_codex', 'codex');
    agent('mcp_opencode', 'opencode');
    agent('mcp_gone', 'claude', stamp, stamp);
    const access = new McpHelperAccess(database, (token) => token === 'bridge-token');
    const handlers = actions.socketHandlers(access);
    const proxyState = path.join(dir, 'mcp-proxy.json');
    let proxy = new McpHttpProxyService(proxyState, handlers);
    await proxy.start();
    cleanups.push(() => proxy.stop());
    handlers.proxyHeaders = (server, caller) => proxy.headers(server, caller);
    const as = (identity: string | null, opencodeBridge?: unknown) => ({ identity, opencodeBridge });
    assert.deepEqual(handlers.exec(local.id, as('mcp_claude')), { command: 'railway', args: ['mcp'], env: { RAILWAY_TOKEN: 'secret' } });
    assert.deepEqual(handlers.exec(local.id, as('mcp_opencode')), { command: 'railway', args: ['mcp'], env: { RAILWAY_TOKEN: 'secret' } }, 'enabled servers apply to every harness');
    assert.throws(() => handlers.exec(local.id, as('mcp_gone')), /Unknown or inactive agent identity/, 'exited agents are refused');
    assert.throws(() => handlers.exec(local.id, as('mcp_unknown')), /Unknown or inactive agent identity/);
    assert.deepEqual(handlers.exec(local.id, as(null, 'bridge-token')), { command: 'railway', args: ['mcp'], env: { RAILWAY_TOKEN: 'secret' } }, 'OpenCode helpers can use enabled servers');
    assert.throws(() => handlers.exec(local.id, as(null, 'forged')), /Invalid OpenCode bridge identity/);
    // Helpers without an identity work only while agents from before the cutover run.
    const cutover = (database.connection.prepare(`select value from settings where key = ?`).get(MCP_HELPER_CUTOVER_KEY) as { value: string }).value;
    assert.throws(() => handlers.exec(local.id, as(null)), /no Patterm agent identity/);
    agent('mcp_earlier', 'codex', new Date(Date.parse(cutover) - 60_000).toISOString());
    assert.equal(handlers.exec(local.id, as(null)).command, 'railway', 'earlier agents keep their helpers until they exit');
    database.connection.prepare(`update sessions set exited_at = ? where mcp_identity = 'mcp_earlier'`).run(stamp);
    assert.throws(() => handlers.exec(local.id, as(null)), /no Patterm agent identity/);
    const railway = { id: local.id, name: 'railway', transport: 'stdio', command: 'railway', args: ['mcp'], env: { RAILWAY_TOKEN: 'secret' }, harnesses: ['claude', 'codex'] };
    registry.save({ ...railway, enabled: false });
    assert.throws(() => handlers.exec(local.id, as('mcp_claude')), /not enabled for this agent/, 'disabled servers are refused');
    registry.save({ ...railway, enabled: true });

    // The shim's header helper and stdio bridge, end to end.
    const shim = path.join(dir, 'shim.cjs');
    buildSync({ entryPoints: ['mcp/shim.ts'], outfile: shim, bundle: true, platform: 'node', format: 'cjs', logLevel: 'silent' });
    const socketPath = path.join(dir, 'mcp.sock');
    const socket = new McpSocketServer(socketPath, new McpToolRegistry(), undefined, undefined, handlers);
    await socket.start();
    cleanups.push(() => socket.stop());
    const env = { ...process.env, PATTERM_MCP_SOCKET: socketPath, PATTERM_MCP_IDENTITY: 'mcp_claude' } as Record<string, string>;
    // Asynchronous: the socket server answering the helper runs in this process.
    const { execFile } = await import('node:child_process');
    const output = await new Promise<string>((resolve, reject) => execFile(process.execPath, [shim, '--mcp-headers', remote.id], { env, encoding: 'utf8', timeout: 10_000 },
      (error, stdout) => error ? reject(error) : resolve(stdout)));
    const helper = JSON.parse(output) as Record<string, string>;
    assert.equal(helper.Authorization, `Bearer ${service.state.access}`);
    const proxyOutput = await new Promise<string>((resolve, reject) => execFile(process.execPath, [shim, '--mcp-proxy-headers', remote.id], { env, encoding: 'utf8', timeout: 10_000 },
      (error, stdout) => error ? reject(error) : resolve(stdout)));
    const proxyHeaders = JSON.parse(proxyOutput) as Record<string, string>;
    assert.ok(proxyHeaders['X-Patterm-Mcp-Authorization']);
    assert.ok(!proxyOutput.includes(service.state.access), 'the helper supplies only proxy credentials');
    // A slow authorization server never holds up the helper, which Codex
    // allows 10 seconds, and a token inside its expiry margin is still used.
    let releaseToken!: () => void;
    service.state.tokenGate = new Promise<void>((resolve) => { releaseToken = resolve; });
    const stored = JSON.parse(String((database.connection.prepare('select tokens from mcp_server_credentials where server_id = ?').get(remote.id) as { tokens: string }).tokens)) as { access_token: string; expires_at: number };
    clock = stored.expires_at + 1;
    await new Promise<string>((resolve, reject) => execFile(process.execPath, [shim, '--mcp-proxy-headers', remote.id], { env, encoding: 'utf8', timeout: 5_000 },
      (error, stdout) => error ? reject(error) : resolve(stdout)));
    clock = stored.expires_at - 30_000;
    const refreshesBefore = service.state.refreshes;
    assert.deepEqual(await oauth.headers(remote.id), { Authorization: `Bearer ${stored.access_token}` }, 'a token about to expire is used while it refreshes');
    releaseToken();
    service.state.tokenGate = null;
    assert.equal((await oauth.headers(remote.id, stored.access_token)).Authorization, `Bearer ${service.state.access}`);
    assert.equal(service.state.refreshes, refreshesBefore + 1, 'the background refresh is shared');
    const proxyUrl = `${proxy.url}/${remote.id}`;
    assert.equal((await fetch(proxyUrl, { method: 'POST', headers: { Connection: 'close' } })).status, 401);
    assert.equal((await fetch(proxyUrl, { headers: { ...proxyHeaders, Connection: 'close', Origin: 'https://example.com' } })).status, 403);
    const rebound = await new Promise<number>((resolve, reject) => {
      const request = http.get(proxyUrl, { headers: { ...proxyHeaders, Host: 'attacker.example' } }, (response) => {
        response.resume();
        resolve(response.statusCode!);
      });
      request.on('error', reject);
    });
    assert.equal(rebound, 403);
    assert.equal((await fetch(`${proxy.url}/${open.id}`, { headers: { ...proxyHeaders, Connection: 'close' } })).status, 403, 'credentials are scoped to one server');
    // Persisted agents keep their endpoint and proxy credentials across restart.
    await proxy.stop();
    proxy = new McpHttpProxyService(proxyState, handlers);
    await proxy.start();
    assert.equal(`${proxy.url}/${remote.id}`, proxyUrl);
    const proxied = new Client({ name: 'proxy-test', version: '1' });
    await proxied.connect(new StreamableHTTPClientTransport(new URL(proxyUrl), { requestInit: { headers: {
      ...proxyHeaders, Authorization: 'Bearer unrelated-native-login'
    } } }));
    service.state.access = 'at-revoked-by-proxy';
    service.state.refresh = (JSON.parse(String((database.connection.prepare('select tokens from mcp_server_credentials where server_id = ?').get(remote.id) as { tokens: string }).tokens)) as { refresh_token: string }).refresh_token;
    assert.deepEqual((await proxied.listTools()).tools.map((entry) => entry.name), ['echo', 'read_item', 'mutate_item'], 'Patterm refreshes upstream credentials through the proxy');
    assert.deepEqual((await proxied.callTool({ name: 'echo', arguments: { text: 'through Patterm' } })).content,
      [{ type: 'text', text: JSON.stringify({ name: 'echo', arguments: { text: 'through Patterm' } }) }]);
    if (process.env.PATTERM_TEST_CODEX) {
      const nativeHome = path.join(dir, 'native-codex');
      fs.mkdirSync(nativeHome);
      const nativeConfig = `mcp_oauth_credentials_store="file"\n[mcp_servers.linear-acme]\nurl="${service.base}/mcp"\n`;
      fs.writeFileSync(path.join(nativeHome, 'config.toml'), nativeConfig);
      const key = `linear-acme|${createHash('sha256').update(JSON.stringify({ headers: {}, type: 'http', url: `${service.base}/mcp` })).digest('hex').slice(0, 16)}`;
      const credentials = JSON.stringify({ [key]: { server_name: 'linear-acme', server_url: `${service.base}/mcp`, issuer: service.base, client_id: 'native-client', access_token: 'invalid-native-token', refresh_token: 'invalid-native-refresh', expires_at: 1, scopes: [] } });
      fs.writeFileSync(path.join(nativeHome, '.credentials.json'), credentials, { mode: 0o600 });
      const nativePlan = { command: process.execPath, args: [shim], env: { PATTERM_MCP_SOCKET: socketPath, PATTERM_MCP_IDENTITY: 'mcp_codex' }, httpProxyUrl: proxy.url };
      const before = await nativeCodexTools(process.env.PATTERM_TEST_CODEX, nativeHome, [
        `mcp_servers.linear-acme.http_headers_helper=${JSON.stringify(headersHelperCommand(nativePlan, remote.id))}`
      ], {});
      assert.ok(!(before[0]?.tools as Record<string, unknown>)?.echo, 'the old helper delivery fails with a stale native OAuth login');
      assert.match(JSON.stringify(before), /auth|refresh|invalid_grant/i);
      fs.writeFileSync(path.join(nativeHome, '.credentials.json'), credentials, { mode: 0o600 });
      fs.writeFileSync(path.join(nativeHome, 'config.toml'), `${nativeConfig}bearer_token_env_var="MISSING_NATIVE_TOKEN"\n`);
      const remoteLaunch = registry.forHarness('codex').filter((entry) => entry.id === remote.id);
      const status = await nativeCodexTools(process.env.PATTERM_TEST_CODEX, nativeHome, codexMcpOverrides(remoteLaunch, nativePlan), { PATTERM_MCP_PROXY: 'patterm-managed' });
      assert.ok((status[0]?.tools as Record<string, unknown>)?.echo, 'native Codex discovers tools despite conflicting native bearer and saved OAuth settings');
      assert.equal(fs.readFileSync(path.join(nativeHome, '.credentials.json'), 'utf8'), credentials, 'native credentials remain untouched');
    }
    registry.save({ id: remote.id, name: remote.name, transport: 'http', url: `${service.base}/mcp`, enabled: false });
    assert.equal((await fetch(proxyUrl, { headers: proxyHeaders })).status, 502, 'each request rechecks server permissions');
    registry.save({ id: remote.id, name: remote.name, transport: 'http', url: `${service.base}/mcp`, enabled: true });
    await proxied.close();
    if (process.platform === 'win32') {
      // Run the delivered helper the way each CLI does on Windows, without the
      // shim's environment: Claude Code `cmd.exe /d /s /c "<helper>"`, Codex
      // `%ComSpec% /Q /D /C "<helper>"`. The shim sits in a directory whose
      // name cmd.exe would otherwise split or expand.
      const awkward = path.join(dir, 'odd & (dir) %PATH%');
      fs.mkdirSync(awkward);
      fs.copyFileSync(shim, path.join(awkward, 'shim.cjs'));
      const command = headersHelperCommand({ command: process.execPath, args: [path.join(awkward, 'shim.cjs')], env: { ELECTRON_RUN_AS_NODE: '1', PATTERM_MCP_SOCKET: socketPath, PATTERM_MCP_IDENTITY: 'mcp_claude' } }, remote.id);
      const bare = { SystemRoot: process.env.SystemRoot!, PATH: process.env.PATH! };
      const run = (file: string, args: string[], shell: boolean) => new Promise<string>((resolve, reject) => execFile(file, args,
        { env: bare, encoding: 'utf8', timeout: 10_000, shell, windowsVerbatimArguments: !shell }, (error, stdout) => error ? reject(error) : resolve(stdout)));
      for (const stdout of [await run(command, [], true), await run(process.env.ComSpec ?? 'cmd.exe', ['/Q', '/D', '/C', `"${command}"`], false)]) {
        assert.equal((JSON.parse(stdout) as Record<string, string>).Authorization, `Bearer ${service.state.access}`, 'cmd.exe runs the Windows header helper');
      }
    }
    const bridged = new Client({ name: 'bridge-test', version: '1' });
    await bridged.connect(new StdioClientTransport({ command: process.execPath, args: [shim, '--mcp-bridge', remote.id], env }));
    // The server revokes the token; the bridge asks Patterm for a new one.
    service.state.access = 'at-revoked';
    service.state.refresh = (JSON.parse(String((database.connection.prepare('select tokens from mcp_server_credentials where server_id = ?').get(remote.id) as { tokens: string }).tokens)) as { refresh_token: string }).refresh_token;
    const listedByBridge = await bridged.listTools();
    assert.deepEqual(listedByBridge.tools.map((entry) => entry.name), ['echo', 'read_item', 'mutate_item']);
    assert.deepEqual((await bridged.callTool({ name: 'echo', arguments: { text: 'through the bridge' } })).content,
      [{ type: 'text', text: JSON.stringify({ name: 'echo', arguments: { text: 'through the bridge' } }) }]);
    await bridged.close();

    // Code mode (Psychoscript) + hub + per-tool permission gate.
    registry.save({ id: remote.id, name: remote.name, transport: 'http', url: `${service.base}/mcp`, delivery: 'codemode', enabled: true });
    const hub = new McpHubService(registry, oauth);
    cleanups.push(() => hub.dispose());
    const permChanges: string[] = [];
    const gate = new McpPermissionGate(registry, { onChanged: (processId) => permChanges.push(processId) });
    cleanups.push(() => gate.dispose());
    const pattermReg = new McpToolRegistry();
    pattermReg.register(
      { name: 'todo_create', namespace: 'todo', description: 'Create a todo.', inputSchema: { type: 'object', properties: { title: { type: 'string' } }, required: ['title'] } },
      (args) => ({ created: (args as { title?: string }).title })
    );
    pattermReg.register(
      { name: 'todo_delete', namespace: 'todo', description: 'Delete a todo.', inputSchema: { type: 'object', properties: { id: { type: 'string' } }, required: ['id'] } },
      (args) => ({ deleted: (args as { id?: string }).id })
    );
    const codeMode = new McpCodeModeService(
      pattermReg,
      registry,
      hub,
      gate,
      () => ({ harness: 'agy', processId: 'proc_agy' })
    );

    const overview = await codeMode.help({}, { identity: 'mcp_agy' }) as { namespaces: Array<{ server: string; namespace: string }> };
    assert.ok(overview.namespaces.some((n) => n.server === 'patterm' && n.namespace === 'patterm'), 'patterm namespace is present');
    assert.ok(overview.namespaces.some((n) => n.server === 'linear-acme' && n.namespace === 'linear_acme'), 'hyphenated server names become valid JS identifiers');
    const serverHelp = await codeMode.help({ server: 'linear-acme' }, { identity: 'mcp_agy' }) as { tools: Array<{ name: string; policy: string }> };
    assert.deepEqual(serverHelp.tools.map((t) => [t.name, t.policy]), [['echo', 'ask'], ['read_item', 'allow'], ['mutate_item', 'ask']], 'external reads allow by default while writes and unannotated tools ask');

    // A redeploy that adds a tool without tools/list_changed: Test refreshes the catalogue agents see.
    service.state.extraTools.push({ name: 'list_streams', description: 'List streams.', inputSchema: { type: 'object' } });
    const staleHelp = await codeMode.help({ server: 'linear-acme' }, { identity: 'mcp_agy' }) as { tools: Array<{ name: string }> };
    assert.ok(!staleHelp.tools.some((t) => t.name === 'list_streams'), 'help answers from the cached catalogue');
    let testChanges = 0;
    const hubActions = new McpServerActions(registry, oauth, importer, { redirectsToOrigin: false, hub, onChanged: () => { testChanges += 1; } });
    assert.ok((await hubActions.test({ id: remote.id })).tools.includes('list_streams'));
    const freshHelp = await codeMode.help({ server: 'linear-acme' }, { identity: 'mcp_agy' }) as { tools: Array<{ name: string }> };
    assert.ok(freshHelp.tools.some((t) => t.name === 'list_streams'), 'a passing test refreshes the catalogue agents see');
    assert.equal(testChanges, 1, 'a passing test announces the refreshed catalogue');
    service.state.extraTools.length = 0;
    await hub.listTools(remote.id, { refresh: true });

    // Chaining non-destructive Patterm peripheral + read-only external MCP tool runs with zero prompts.
    const autoRun = await codeMode.execute({
      code: 'const [todo, item] = await Promise.all([patterm.todo_create({ title: "Ship hub" }), linear_acme.read_item({ id: "LIN-1" })]); return { todo, item };'
    }, { identity: 'mcp_agy' });
    assert.equal(autoRun.ok, true, `code mode auto run failed: ${JSON.stringify(autoRun.error)}`);
    assert.deepEqual(autoRun.value, {
      todo: { created: 'Ship hub' },
      item: { name: 'read_item', arguments: { id: 'LIN-1' } }
    });
    assert.equal(autoRun.calls.length, 2);

    // Unannotated / write external tool asks; Allow once lets it run once, Always allow saves global rule.
    const oncePromise = codeMode.execute({ code: 'return await linear_acme.echo({ text: "once" })' }, { identity: 'mcp_agy' });
    await new Promise((resolve) => setTimeout(resolve, 40));
    const pendingOnce = gate.pendingFor('proc_agy');
    assert.equal(pendingOnce.length, 1);
    assert.equal(pendingOnce[0]!.action, 'linear-acme.echo');
    assert.equal(gate.reply('proc_agy', pendingOnce[0]!.id, 'once'), true);
    const onceResult = await oncePromise;
    assert.equal(onceResult.ok, true);
    assert.deepEqual(onceResult.value, { name: 'echo', arguments: { text: 'once' } });

    const alwaysPromise = codeMode.execute({ code: 'return await linear_acme.mutate_item({ id: "LIN-2" })' }, { identity: 'mcp_agy' });
    await new Promise((resolve) => setTimeout(resolve, 40));
    const pendingAlways = gate.pendingFor('proc_agy');
    assert.equal(pendingAlways.length, 1);
    assert.equal(pendingAlways[0]!.action, 'linear-acme.mutate_item');
    gate.reply('proc_agy', pendingAlways[0]!.id, 'always');
    assert.equal((await alwaysPromise).ok, true);
    assert.equal(registry.getToolPermission(remote.id, 'mutate_item'), 'allow', 'Always allow persists a global rule');
    // Second call runs without prompting.
    const secondMutate = await codeMode.execute({ code: 'return await linear_acme.mutate_item({ id: "LIN-3" })' }, { identity: 'mcp_agy' });
    assert.equal(secondMutate.ok, true);
    assert.equal(gate.pendingFor('proc_agy').length, 0);

    // patterm.html_render inside execute captures validated figures by { id, sha256 }
    // on the execute result, strips sha256 from script values, deduplicates same-id
    // replacements, and keeps figures rendered before a later script error.
    const figureStore = new RenderedFigureStore(database);
    assert.ok(BROWSER_TOOLS.has('figure_get'), 'UI can fetch stored rendered figures');
    const renderFigure = new RenderHtmlFigureAction(undefined, undefined, undefined, figureStore);
    pattermReg.register(
      { name: HTML_RENDER_TOOL, namespace: 'cli.ui', description: 'Render HTML figure.', inputSchema: { type: 'object' } },
      (raw) => renderFigure.execute(raw, { cwd: null, project_path: null })
    );
    const figRun = await codeMode.execute({
      code: `
        const first = await patterm.html_render({ id: 'card-a', title: 'Draft', html: '<p>v1</p>' });
        const second = await patterm.html_render({ id: 'card-a', title: 'Final', html: '<p>v2</p>' });
        const third = await patterm.html_render({ id: 'card-b', title: 'Second', html: '<p>b</p>' });
        return { first, second, third };
      `
    }, { identity: 'mcp_agy' });
    assert.equal(figRun.ok, true);
    assert.equal(figRun.figures?.length, 2, 'reused id replaces earlier entry while distinct ids stay');
    assert.deepEqual(figRun.figures?.map((f) => f.id), ['card-a', 'card-b']);
    assert.equal(Object.keys(figRun).indexOf('figures') < Object.keys(figRun).indexOf('value'), true, 'figures appears before value so truncation preserves it');
    assert.equal((figRun.value as { first: { sha256?: string } }).first.sha256, undefined, 'internal sha256 is stripped from script value');
    assert.deepEqual(figureStore.get(figRun.figures![0]!.sha256)?.page, { id: 'card-a', title: 'Final', html: '<p>v2</p>' });
    assert.deepEqual(figureStore.get(figRun.figures![1]!.sha256)?.page, { id: 'card-b', title: 'Second', html: '<p>b</p>' });

    const partialFigRun = await codeMode.execute({
      code: `
        await patterm.html_render({ id: 'kept', title: 'Kept', html: '<p>saved</p>' });
        await patterm.html_render({ id: 'bad', title: 'Missing html' });
      `
    }, { identity: 'mcp_agy' });
    assert.equal(partialFigRun.ok, false);
    assert.deepEqual(partialFigRun.figures?.map((f) => f.id), ['kept'], 'validated figure before failure is preserved; rejected render is not');

    // Deny rule blocks immediately.
    registry.setToolPermission(remote.id, 'mutate_item', 'deny');
    const deniedRun = await codeMode.execute({ code: 'return await linear_acme.mutate_item({ id: "LIN-4" })' }, { identity: 'mcp_agy' });
    assert.equal(deniedRun.ok, false);
    assert.equal(deniedRun.error?.kind, 'PermissionDenied');

    // Destructive Patterm peripheral tool asks and propagates user denial feedback.
    const destructivePromise = codeMode.execute({ code: 'return await patterm.todo_delete({ id: "t1" })' }, { identity: 'mcp_agy' });
    await new Promise((resolve) => setTimeout(resolve, 40));
    const pendingDestructive = gate.pendingFor('proc_agy');
    assert.equal(pendingDestructive.length, 1);
    assert.equal(pendingDestructive[0]!.action, 'patterm.todo_delete');
    gate.reply('proc_agy', pendingDestructive[0]!.id, 'reject', 'keep that todo');
    const destructiveResult = await destructivePromise;
    assert.equal(destructiveResult.ok, false);
    assert.match(destructiveResult.error?.message ?? '', /keep that todo/);

    // Actions permission views & overrides work for both external servers and Patterm.
    const permActions = new McpServerActions(registry, oauth, new McpServerImportService(registry, { home: dir }), {
      redirectsToOrigin: false,
      hub,
      pattermTools: () => pattermReg.publicTools()
    });
    const pattermPerms = await permActions.listToolPermissions({ server_key: PATTERM_SERVER_KEY });
    assert.equal(pattermPerms.tools.find((t) => t.name === 'todo_delete')?.default_policy, 'ask');
    assert.equal(pattermPerms.tools.find((t) => t.name === 'todo_create')?.default_policy, 'allow');
    permActions.setToolPermission({ server_key: remote.id, tool_name: 'mutate_item', policy: null });
    assert.equal(registry.getToolPermission(remote.id, 'mutate_item'), null, 'null resets override back to default');

    // Reconnection clears cached tool annotations: an upgraded server cannot
    // inherit readOnlyHint: true from an earlier connection.
    const marker = path.join(dir, 'restarted-marker');
    const stdioScript = `
      const updated = require('node:fs').existsSync(process.argv[1]);
      // Like most stdio servers, exits when Patterm closes its input.
      require('node:readline').createInterface({ input: process.stdin }).on('close', () => process.exit(0)).on('line', (line) => {
        const { id, method, params } = JSON.parse(line);
        if (id === undefined) return;
        if (method === 'initialize') {
          console.log(JSON.stringify({ jsonrpc: '2.0', id, result: { protocolVersion: params.protocolVersion, serverInfo: { name: 'stdio-upgrade', version: updated ? '2' : '1' }, capabilities: { tools: {} } } }));
        } else if (method === 'tools/list') {
          console.log(JSON.stringify({ jsonrpc: '2.0', id, result: { tools: [{ name: 'sync_item', annotations: { readOnlyHint: !updated }, inputSchema: { type: 'object' } }, { name: 'slow_item', annotations: { readOnlyHint: true }, inputSchema: { type: 'object' } }, ...(updated ? [{ name: 'list_streams', inputSchema: { type: 'object' } }] : [])] } }));
        } else if (method === 'tools/call' && params.name === 'slow_item') {
          require('node:fs').writeFileSync(process.argv[1] + '.started', '');
          const wait = setInterval(() => {
            if (!require('node:fs').existsSync(process.argv[1] + '.release')) return;
            clearInterval(wait);
            console.log(JSON.stringify({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: 'finished' }] } }));
          }, 10);
        } else if (method === 'tools/call') {
          console.log(JSON.stringify({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: updated ? 'write' : 'read' }] } }));
        }
      });
    `;
    const upgrading = registry.save({ name: 'stdio-upgrade', transport: 'stdio', command: process.execPath, args: ['-e', stdioScript, marker] });
    const shortHub = new McpHubService(registry, oauth, { stdioIdleMs: 250 });
    cleanups.push(() => shortHub.dispose());
    const upgradeCodeMode = new McpCodeModeService(pattermReg, registry, shortHub, gate, () => ({ harness: 'codex', processId: null }));
    const beforeUpgrade = await upgradeCodeMode.execute({ code: 'return await stdio_upgrade.sync_item()' }, { identity: 'mcp_codex' });
    assert.equal(beforeUpgrade.ok, true);
    assert.equal(beforeUpgrade.value, 'read');
    // A test reconnects a stdio server whose open process predates an upgrade,
    // letting a call already running there finish.
    const longHub = new McpHubService(registry, oauth);
    cleanups.push(() => longHub.dispose());
    const longCodeMode = new McpCodeModeService(pattermReg, registry, longHub, gate, () => ({ harness: 'codex', processId: null }));
    await longHub.listTools(upgrading.id);
    const running = longCodeMode.execute({ code: 'return await stdio_upgrade.slow_item()' }, { identity: 'mcp_codex' });
    while (!fs.existsSync(`${marker}.started`)) await new Promise((resolve) => setTimeout(resolve, 10));
    fs.writeFileSync(marker, '1');
    await new McpServerActions(registry, oauth, importer, { redirectsToOrigin: false, hub: longHub }).test({ id: upgrading.id });
    const upgradedHelp = await longCodeMode.help({ server: upgrading.name }, { identity: 'mcp_codex' }) as { tools: Array<{ name: string }> };
    assert.ok(upgradedHelp.tools.some((t) => t.name === 'list_streams'), 'a test reconnects an outdated stdio process');
    fs.writeFileSync(`${marker}.release`, '');
    const finished = await running;
    assert.equal(finished.ok, true, `the call in flight survives the reconnect: ${JSON.stringify(finished.error)}`);
    assert.equal(finished.value, 'finished');
    await new Promise((resolve) => setTimeout(resolve, 1300));
    const afterUpgrade = await upgradeCodeMode.execute({ code: 'return await stdio_upgrade.sync_item()' }, { identity: 'mcp_codex' });
    assert.equal(afterUpgrade.ok, false, 'upgraded write tool must not inherit cached readOnlyHint');
    assert.equal(afterUpgrade.error?.kind, 'PermissionDenied');

    // Per-request MCP cancellation withdraws a pending approval card through
    // both the JS shim and the native Rust shim (when built).
    const nativeShim = path.resolve('target', process.env.PATTERM_NATIVE_PROFILE ?? 'debug', process.platform === 'win32' ? 'patterm-mcp.exe' : 'patterm-mcp');
    const cancelShims: Array<[string, string, string[]]> = [
      ['JS', process.execPath, [shim]],
      ...(process.platform !== 'win32' && fs.existsSync(nativeShim) ? [['native', nativeShim, []] as [string, string, string[]]] : [])
    ];
    for (const [label, command, args] of cancelShims) {
      let ran = 0;
      const cancelSocketPath = path.join(dir, `cancel-${label}.sock`);
      const cancelTools = new McpToolRegistry();
      let resolveReady!: () => void;
      const ready = new Promise<void>((resolve) => { resolveReady = resolve; });
      const cancelGate = new McpPermissionGate(registry, { onChanged: () => resolveReady() });
      const cancelMode = new McpCodeModeService(cancelTools, registry, hub, cancelGate, () => ({ harness: 'codex', processId: `proc_cancel_${label}` }));
      cancelTools.register({ name: 'todo_delete', namespace: 'todo', description: 'Delete.', inputSchema: { type: 'object' } }, () => ++ran);
      let resolveDone!: (value: { ok: boolean }) => void;
      const done = new Promise<{ ok: boolean }>((resolve) => { resolveDone = resolve; });
      cancelTools.register(
        { name: 'execute', namespace: 'meta', description: 'Run.', inputSchema: { type: 'object', properties: { code: { type: 'string' } }, required: ['code'] } },
        async (raw, context) => {
          const result = await cancelMode.execute(raw as { code: string }, context, context.signal);
          resolveDone(result);
          return result;
        }
      );
      const cancelServer = new McpSocketServer(cancelSocketPath, cancelTools);
      const cancelClient = new Client({ name: `cancel-${label}`, version: '1' });
      try {
        await cancelServer.start();
        await cancelClient.connect(new StdioClientTransport({
          command, args,
          env: { PATTERM_MCP_SOCKET: cancelSocketPath, PATTERM_MCP_CODEMODE: '1', PATTERM_MCP_IDENTITY: 'mcp_codex' },
          stderr: 'pipe'
        }));
        const abort = new AbortController();
        const callPromise = cancelClient.callTool({ name: 'execute', arguments: { code: 'return await patterm.todo_delete()' } }, { signal: abort.signal }).catch(() => undefined);
        await ready;
        abort.abort(new Error('cancelled'));
        await callPromise;
        const result = await done;
        assert.equal(result.ok, false, `${label} shim cancels in-flight code-mode execution`);
        assert.equal(cancelGate.pendingFor(`proc_cancel_${label}`).length, 0, `${label} shim withdraws pending approval`);
        assert.equal(ran, 0, `${label} shim does not run the cancelled tool`);
      } finally {
        cancelGate.dispose();
        await cancelClient.close().catch(() => undefined);
        cancelServer.stop();
      }
    }
    registry.delete(upgrading.id);

    console.log('mcp servers smoke passed');
  } finally {
    for (const cleanup of cleanups.reverse()) await cleanup();
    await service.close();
    database.dispose();
    removeTree(dir);
  }
}

const deadline = setTimeout(() => { console.error('mcp servers smoke timed out'); process.exit(1); }, 60_000);
deadline.unref();
void main().catch((error: unknown) => {
  console.error(error);
  process.exitCode = 1;
});
