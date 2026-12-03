import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import https from 'node:https';

const host = '127.0.0.1';
const resourceOrigin = `http://${host}:47130`;
const authOrigin = `http://${host}:47131`;
const loopback = `http://${host}:47132/callback`;
const web = 'https://patterm-spike.invalid/oauth/mcp/callback';
const documentUrl = `https://${host}:47133/client-metadata.json`;
const profiles = Object.fromEntries(['dcr', 'cimd', 'fallback', 'fallback-no-dcr'].map(name => [name, {
  name, registrations: 0, rejected: 0, document: 0, authorise: 0, exchange: 0,
  refresh: 0, init: 0, list: 0, calls: 0, unauthenticated: 0, rejectedToken: 0
}]));
const json = (res, status, value, headers = {}) => {
  res.writeHead(status, { 'content-type': 'application/json', ...headers });
  res.end(JSON.stringify(value));
};
const empty = (res, status, headers) => res.writeHead(status, headers).end();
async function body(req) {
  let text = '';
  for await (const part of req) text += part;
  return text;
}
function checked(handler) {
  return async (req, res) => {
    try { await handler(req, res); }
    catch (error) {
      // Only mock data enters this process.
      console.error(error);
      if (!res.headersSent) json(res, 500, { error: 'mock assertion failed' });
      else res.destroy();
      process.exitCode = 1;
    }
  };
}
function fetchDocument() {
  return new Promise((resolve, reject) => {
    https.get(documentUrl, { ca: certificate }, async response => {
      try {
        assert.equal(response.statusCode, 200);
        resolve(JSON.parse(await body(response)));
      } catch (error) { reject(error); }
    }).on('error', reject);
  });
}

const resource = createServer(checked(async (req, res) => {
  const match = /^\/(protected|mcp)\/(dcr|cimd|fallback|fallback-no-dcr)$/.exec(req.url);
  if (!match) return empty(res, 404);
  const [, route, name] = match;
  const p = profiles[name];
  const resourceUrl = resourceOrigin + '/mcp/' + name;
  if (route === 'protected') {
    console.log(`${name} protected resource metadata (challenge URL)`);
    return json(res, 200, { resource: resourceUrl, authorization_servers: [authOrigin + '/' + name], scopes_supported: ['resource-only'] });
  }
  if (!req.headers.authorization) {
    p.unauthenticated++;
    return empty(res, 401, { 'www-authenticate': `Bearer resource_metadata="${resourceOrigin}/protected/${name}", scope="read write"` });
  }
  const access = req.headers.authorization;
  const sessionHeaders = { 'mcp-session-id': `spike-${name}` };
  if (req.method === 'GET') return empty(res, 405);
  if (req.method === 'DELETE') return empty(res, 204);
  assert.equal(req.method, 'POST');
  const message = JSON.parse(await body(req));
  if (message.method === 'tools/call' && name === 'dcr' && access === 'Bearer dcr-first') {
    p.rejectedToken++;
    return empty(res, 401, { 'www-authenticate': 'Bearer error="invalid_token"' });
  }
  assert.equal(access, `Bearer ${name}-${p.refresh ? 'second' : 'first'}`);
  if (message.method !== 'initialize') assert.equal(req.headers['mcp-session-id'], sessionHeaders['mcp-session-id']);
  const reply = result => ({ jsonrpc: '2.0', id: message.id, result });
  switch (message.method) {
    case 'initialize':
      p.init++;
      return json(res, 200, reply({ protocolVersion: '2025-11-25', serverInfo: { name: 'mock', version: '1' }, capabilities: { tools: {} } }), sessionHeaders);
    case 'notifications/initialized': return empty(res, 202);
    case 'tools/list':
      p.list++;
      return json(res, 200, reply({ tools: [{ name: 'echo', inputSchema: { type: 'object' } }] }));
    case 'tools/call':
      assert.equal(message.params.name, 'echo');
      p.calls++;
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      return res.end('event: message\ndata: ' + JSON.stringify(reply({ content: [{ type: 'text', text: 'ok' }] })) + '\n\n');
    default: throw new Error('unexpected MCP method');
  }
}));

const authorization = createServer(checked(async (req, res) => {
  const url = new URL(req.url, authOrigin);
  const [, part, second, third] = url.pathname.split('/');
  const name = part === '.well-known' ? third : second === '.well-known' ? part : second;
  const p = profiles[name];
  if (!p) return empty(res, 404);
  const issuer = authOrigin + '/' + name;
  const resourceUrl = resourceOrigin + '/mcp/' + name;
  const clientId = name === 'dcr' ? 'mock-dynamic-client' : documentUrl;
  const metadata = {
    issuer, authorization_endpoint: authOrigin + '/authorize/' + name, token_endpoint: authOrigin + '/token/' + name,
    ...(['cimd', 'fallback-no-dcr'].includes(name) ? {} : { registration_endpoint: authOrigin + '/register/' + name }),
    client_id_metadata_document_supported: name !== 'dcr',
    code_challenge_methods_supported: ['S256'], response_types_supported: ['code'],
    authorization_response_iss_parameter_supported: true,
    scopes_supported: ['as-only', 'offline_access']
  };
  if (url.pathname === '/.well-known/oauth-authorization-server/' + name) {
    console.log(`${name} RFC 8414 ${name === 'cimd' ? '404' : '200'}`);
    return name === 'cimd' ? empty(res, 404) : json(res, 200, metadata);
  }
  if (url.pathname === '/.well-known/openid-configuration/' + name || url.pathname === '/' + name + '/.well-known/openid-configuration') {
    console.log(`${name} OIDC 200`);
    return json(res, 200, metadata);
  }
  if (part === 'register') {
    assert.equal(req.method, 'POST');
    const registration = JSON.parse(await body(req));
    p.registrations++;
    assert.equal(registration.token_endpoint_auth_method, 'none');
    assert.deepEqual(registration.grant_types, ['authorization_code', 'refresh_token']);
    assert.equal(registration.scope, 'read write offline_access');
    if (name === 'fallback') {
      p.rejected++;
      assert.deepEqual(registration.redirect_uris, [web]);
      assert.equal(registration.application_type, 'web');
      return json(res, 400, { error: 'invalid_redirect_uri' });
    }
    assert.equal(name, 'dcr');
    assert.equal(registration.application_type, 'native');
    assert.deepEqual(registration.redirect_uris, [loopback]);
    return json(res, 201, { client_id: clientId, redirect_uris: [loopback] });
  }
  if (part === 'authorize') {
    p.authorise++;
    const q = url.searchParams;
    assert.equal(q.get('client_id'), clientId);
    assert.equal(q.get('redirect_uri'), loopback);
    assert.equal(q.get('response_type'), 'code');
    assert.equal(q.get('resource'), resourceUrl);
    assert.equal(q.get('scope'), 'read write offline_access');
    assert.equal(q.get('code_challenge_method'), 'S256');
    assert.match(q.get('code_challenge'), /^[A-Za-z0-9_-]{43}$/);
    assert.ok(q.get('state'));
    p.challenge = q.get('code_challenge');
    if (name !== 'dcr') {
      const doc = await fetchDocument();
      assert.equal(doc.client_id, clientId);
      assert.equal(doc.token_endpoint_auth_method, 'none');
      assert.ok(doc.redirect_uris.includes(`http://${host}/callback`));
      p.document++;
    }
    const callback = new URL(loopback);
    callback.search = new URLSearchParams({ code: name + '-code', state: q.get('state'), iss: issuer });
    return empty(res, 302, { location: callback.href });
  }
  if (part === 'token') {
    const form = new URLSearchParams(await body(req));
    assert.equal(form.get('client_id'), clientId);
    assert.equal(form.get('resource'), resourceUrl);
    if (form.get('grant_type') === 'refresh_token') {
      assert.equal(name, 'dcr');
      assert.equal(form.get('refresh_token'), 'dcr-refresh-original');
      p.refresh++;
      return json(res, 200, { access_token: 'dcr-second', refresh_token: 'dcr-refresh-rotated', token_type: 'Bearer', expires_in: 3600 });
    }
    assert.equal(form.get('grant_type'), 'authorization_code');
    assert.equal(form.get('redirect_uri'), loopback);
    assert.equal(form.get('code'), name + '-code');
    assert.equal(createHash('sha256').update(form.get('code_verifier')).digest('base64url'), p.challenge);
    p.exchange++;
    return json(res, 200, { access_token: name + '-first', refresh_token: name + '-refresh-original', token_type: 'Bearer', expires_in: 3600, scope: 'read write offline_access' });
  }
  if (part === 'evidence') {
    const { challenge, name: profile, ...counters } = p;
    return json(res, 200, counters);
  }
  return empty(res, 404);
}));
const callback = createServer((req, res) => {
  if (new URL(req.url, loopback).pathname !== '/callback') return empty(res, 404);
  // The driver then hands this exact callback URL to the SDK, as a UI would.
  return empty(res, 204);
});
const certificate = readFileSync(process.argv[2]);
const document = https.createServer({ cert: certificate, key: readFileSync(process.argv[3]) }, (req, res) => {
  if (req.url !== '/client-metadata.json') return empty(res, 404);
  json(res, 200, { client_id: documentUrl, client_name: 'Spike', redirect_uris: [`http://${host}/callback`], grant_types: ['authorization_code', 'refresh_token'], response_types: ['code'], token_endpoint_auth_method: 'none', application_type: 'native' });
});
await Promise.all([[resource, 47130], [authorization, 47131], [callback, 47132], [document, 47133]].map(([server, port]) => new Promise(resolve => server.listen(port, host, resolve))));
console.log('READY');
