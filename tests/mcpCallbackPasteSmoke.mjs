import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';
import { createRequire } from 'node:module';
import path from 'node:path';

async function load() {
  const output = path.resolve('dist/tests/mcp-callback-paste-fixture.cjs');
  await build({
    entryPoints: [path.resolve('resources/js/lib/mcpCallbackPaste.ts')],
    outfile: output, bundle: true, platform: 'node', format: 'cjs',
    plugins: [{ name: 'sonner-stub', setup(builder) {
      builder.onResolve({ filter: /^vue-sonner$/ }, () => ({ path: 'vue-sonner', namespace: 'stub' }));
      builder.onLoad({ filter: /.*/, namespace: 'stub' }, () => ({ contents: 'export const toast = { success: (message) => globalThis.toasts.push(message) };' }));
    } }]
  });
  return createRequire(import.meta.url)(output);
}

const flush = () => new Promise((resolve) => setImmediate(resolve));

test('only single loopback callback addresses with a code and state match', async () => {
  const { isMcpCallbackPaste } = await load();
  for (const text of [
    'http://127.0.0.1:33418/callback?code=abc&state=xyz',
    '  http://localhost:8080/oauth/callback?state=xyz&code=abc\n',
    'http://[::1]:9000/cb?error=access_denied&state=xyz'
  ]) assert.equal(isMcpCallbackPaste(text), true, text);
  for (const text of [
    'hello world',
    'https://127.0.0.1:33418/callback?code=abc&state=xyz',
    'http://127.0.0.1:33418/callback?code=abc',
    'http://example.com:80/callback?code=abc&state=xyz',
    'http://127.0.0.1/callback?code=abc&state=xyz',
    'http://127.0.0.1:1/callback?code=abc&state=xyz and more',
    'http://127.0.0.1:1/a?code=1&state=2\nhttp://127.0.0.1:1/a?code=1&state=2'
  ]) assert.equal(isMcpCallbackPaste(text), false, text);
});

test('handled pastes toast; unhandled or failed pastes fall back to a normal paste', async () => {
  const { interceptMcpCallbackPaste } = await load();
  const url = 'http://127.0.0.1:33418/callback?code=abc&state=xyz';
  const fallback = [];
  const fallbacks = () => [...fallback];

  // A TypeScript-served page or Electron has no typed route: the signed-in
  // TypeScript server's hidden action handles the paste.
  const legacyCalls = [];
  let legacyReply = async () => ({ handled: true, kind: 'patterm', name: 'linear' });
  let typedCalls = 0;
  globalThis.toasts = [];
  globalThis.window = { patterm: { typedApi: false, call: async (tool, args) => { legacyCalls.push([tool, args]); return legacyReply(); } } };
  globalThis.fetch = async () => { typedCalls++; throw new Error('the typed route must not run'); };

  assert.equal(interceptMcpCallbackPaste('plain text', (text) => fallback.push(text)), false);
  assert.equal(legacyCalls.length, 0);

  assert.equal(interceptMcpCallbackPaste(` ${url} `, (text) => fallback.push(text)), true);
  await flush();
  assert.deepEqual(legacyCalls[0], ['mcp_callback_paste', { url }], 'the legacy shape uses the hidden action');
  assert.deepEqual(globalThis.toasts, ['Signed in to linear']);
  assert.equal(typedCalls, 0, 'an unmarked page never touches the typed route');

  legacyReply = async () => ({ handled: false });
  interceptMcpCallbackPaste(url, (text) => fallback.push(text));
  await flush();
  legacyReply = async () => { throw new Error('offline'); };
  interceptMcpCallbackPaste(url, (text) => fallback.push(text));
  await flush();
  assert.deepEqual(fallbacks(), [url, url], 'an unhandled or failed legacy call pastes normally');
  assert.equal(legacyCalls.length, 3, 'every legacy paste uses the hidden action once');
  assert.equal(typedCalls, 0, 'a failed legacy call never retries through the typed route');

  // A Rust page advertises the typed route and answers with handled/name.
  const rustCalls = [];
  let rustReply = { handled: true, name: 'linear' };
  let request = null;
  globalThis.toasts = [];
  fallback.length = 0;
  globalThis.window = { patterm: { typedApi: true, call: async (tool, args) => { rustCalls.push([tool, args]); throw new Error('the hidden action must not run'); } } };
  globalThis.fetch = async (path, init) => { request = { path, init }; return { ok: true, status: 200, json: async () => rustReply }; };

  interceptMcpCallbackPaste(url, (text) => fallback.push(text));
  await flush();
  assert.equal(rustCalls.length, 0, 'a Rust page never calls the hidden action');
  assert.equal(request.path, '/api/mcp-sign-in/paste');
  assert.deepEqual(JSON.parse(request.init.body), { url }, 'the typed route sends the pasted address');
  assert.deepEqual(globalThis.toasts, ['Signed in to linear']);

  rustReply = { handled: false, name: null };
  interceptMcpCallbackPaste(url, (text) => fallback.push(text));
  await flush();
  assert.deepEqual(fallbacks(), [url], 'an unhandled Rust reply pastes normally');

  globalThis.fetch = async () => ({ ok: false, status: 503, json: async () => ({ message: 'offline' }) });
  interceptMcpCallbackPaste(url, (text) => fallback.push(text));
  await flush();
  assert.deepEqual(fallbacks(), [url, url], 'a failed typed call pastes normally');
  assert.equal(rustCalls.length, 0, 'a failed typed call never retries through the hidden action');
});
