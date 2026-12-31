// Shared MCP Apps (io.modelcontextprotocol/ui, 2026-01-26) Host runtime.
// Used both by the standalone `/mcp-apps/{sha256}` page and by Rune WebAssembly
// inline/fullscreen figure overlays.

const PROTOCOL_VERSION = '2026-01-26';
const MIN_HEIGHT = 120;
const MAX_HEIGHT = 1200;

const PATTERM_THEME_VARIABLES = {
  '--color-background-primary': '#09090b',
  '--color-background-secondary': '#111113',
  '--color-background-tertiary': '#18181b',
  '--color-background-inverse': '#fafafa',
  '--color-background-ghost': 'rgba(255, 255, 255, 0.04)',
  '--color-background-info': 'rgba(59, 130, 246, 0.14)',
  '--color-background-danger': 'rgba(239, 68, 68, 0.14)',
  '--color-background-success': 'rgba(34, 197, 94, 0.14)',
  '--color-background-warning': 'rgba(234, 179, 8, 0.14)',
  '--color-text-primary': '#fafafa',
  '--color-text-secondary': '#a1a1aa',
  '--color-text-tertiary': '#71717a',
  '--color-text-inverse': '#09090b',
  '--color-text-info': '#93c5fd',
  '--color-text-danger': '#fca5a5',
  '--color-text-success': '#86efac',
  '--color-text-warning': '#fde047',
  '--color-border-primary': '#27272a',
  '--color-border-secondary': '#3f3f46',
  '--color-border-tertiary': '#1f1f23',
  '--color-ring-primary': '#3b82f6',
  '--font-sans': 'system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
  '--font-mono': 'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace',
  '--border-radius-sm': '6px',
  '--border-radius-md': '8px',
  '--border-radius-lg': '10px',
};

function hostQuery(host) {
  return host ? `?host=${encodeURIComponent(host)}` : '';
}

function allowAttr(permissions) {
  if (!permissions || typeof permissions !== 'object') return '';
  const list = [];
  if (permissions.camera) list.push('camera');
  if (permissions.microphone) list.push('microphone');
  if (permissions.geolocation) list.push('geolocation');
  if (permissions.clipboardWrite) list.push('clipboard-write');
  return list.join('; ');
}

function safeExternalUrl(raw) {
  if (typeof raw !== 'string') return null;
  try {
    const parsed = new URL(raw);
    if (parsed.protocol === 'https:' || parsed.protocol === 'http:') {
      return parsed.href;
    }
  } catch {
    return null;
  }
  return null;
}

function extractMessageText(params) {
  if (!params || typeof params !== 'object') return '';
  const content = params.content;
  if (typeof content === 'string') return content.trim();
  if (Array.isArray(content)) {
    return content
      .map((block) => {
        if (!block || typeof block !== 'object') return '';
        if (block.type === 'text' && typeof block.text === 'string') return block.text;
        return '';
      })
      .filter(Boolean)
      .join('\n')
      .trim();
  }
  if (typeof params.text === 'string') return params.text.trim();
  return '';
}

export function cspSummary(csp) {
  if (!csp || typeof csp !== 'object') return 'Sandboxed · No network';
  const connect = Array.isArray(csp.connectDomains) ? csp.connectDomains : [];
  const resources = Array.isArray(csp.resourceDomains) ? csp.resourceDomains : [];
  const frames = Array.isArray(csp.frameDomains) ? csp.frameDomains : [];
  const total = connect.length + resources.length + frames.length;
  if (total === 0) return 'Sandboxed · No network';
  const parts = [];
  if (connect.length > 0) parts.push(`connect: ${connect.length}`);
  if (resources.length > 0) parts.push(`assets: ${resources.length}`);
  if (frames.length > 0) parts.push(`frames: ${frames.length}`);
  return `Sandboxed · ${parts.join(', ')}`;
}

/**
 * Mounts a sandboxed MCP App iframe inside `container` and runs the full
 * JSON-RPC 2.0 `2026-01-26` host bridge.
 */
export function mountMcpApp(container, figure, options = {}) {
  const host = options.host || null;
  const query = hostQuery(host);
  let displayMode = options.displayMode === 'fullscreen' ? 'fullscreen' : 'inline';
  let initialized = false;
  let tornDown = false;
  let nextHostRpcId = 1;
  const pendingHostRpc = new Map();

  const iframe = document.createElement('iframe');
  // Opaque-origin sandbox: never allow-same-origin, allow-popups, or allow-top-navigation.
  iframe.setAttribute('sandbox', 'allow-scripts allow-forms');
  const allow = allowAttr(figure.permissions);
  if (allow) iframe.setAttribute('allow', allow);
  iframe.setAttribute('title', figure.title || 'MCP App');
  iframe.style.border = '0';
  iframe.style.width = '100%';
  iframe.style.height = '100%';
  iframe.style.display = 'block';
  iframe.style.background = 'transparent';
  iframe.src = `/mcp-app-frame/${encodeURIComponent(figure.sha256)}${query}`;

  container.textContent = '';
  container.appendChild(iframe);

  function post(msg) {
    if (tornDown || !iframe.contentWindow) return;
    iframe.contentWindow.postMessage(msg, '*');
  }

  function respond(id, result) {
    if (id === undefined || id === null) return;
    post({ jsonrpc: '2.0', id, result });
  }

  function respondError(id, code, message) {
    if (id === undefined || id === null) return;
    post({ jsonrpc: '2.0', id, error: { code, message } });
  }

  function buildHostContext() {
    const rect = container.getBoundingClientRect();
    return {
      theme: 'dark',
      locale: navigator.language || 'en-US',
      timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
      platform: 'web',
      displayMode,
      availableDisplayModes: ['inline', 'fullscreen'],
      containerDimensions: {
        width: Math.max(240, Math.round(rect.width || 640)),
        maxHeight: displayMode === 'fullscreen' ? window.innerHeight : MAX_HEIGHT,
      },
      toolInfo: {
        tool: {
          name: figure.toolName,
          description: figure.toolDescription || '',
          inputSchema: { type: 'object' },
          _meta: { ui: { resourceUri: figure.resourceUri } },
        },
      },
      styles: {
        variables: PATTERM_THEME_VARIABLES,
      },
    };
  }

  function sendHostContextChanged() {
    if (!initialized) return;
    post({
      jsonrpc: '2.0',
      method: 'ui/notifications/host-context-changed',
      params: buildHostContext(),
    });
  }

  async function proxyToolCall(params) {
    const name = params && typeof params.name === 'string' ? params.name : '';
    const args = params && params.arguments && typeof params.arguments === 'object' ? params.arguments : {};
    const url = `/api/mcp-apps/${encodeURIComponent(figure.sha256)}/tools/call${query}`;

    async function send(confirmed) {
      const res = await fetch(url, {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ name, arguments: args, confirmed }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        throw new Error(data.message || `Tool call refused (HTTP ${res.status})`);
      }
      return data;
    }

    let reply = await send(false);
    if (reply && reply.status === 'confirmation_required') {
      if (typeof options.onConfirmToolCall !== 'function') {
        throw new Error(`Tool ${reply.server_name}.${reply.tool_name} requires owner approval.`);
      }
      const ok = await options.onConfirmToolCall({
        serverName: reply.server_name,
        toolName: reply.tool_name,
        description: reply.description || '',
        hint: reply.hint || '',
        arguments: reply.arguments || {},
      });
      if (!ok) {
        throw new Error('Tool call cancelled by user.');
      }
      reply = await send(true);
    }
    if (reply && reply.status === 'ok') {
      return reply.result;
    }
    throw new Error('Unexpected tool call response');
  }

  async function proxyResourceRead(params) {
    const uri = params && typeof params.uri === 'string' ? params.uri : '';
    const url = `/api/mcp-apps/${encodeURIComponent(figure.sha256)}/resources/read${query}`;
    const res = await fetch(url, {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ uri }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      throw new Error(data.message || `Resource read refused (HTTP ${res.status})`);
    }
    return { contents: Array.isArray(data.contents) ? data.contents : [] };
  }

  async function handleMessage(event) {
    if (tornDown || event.source !== iframe.contentWindow) return;
    const msg = event.data;
    if (!msg || typeof msg !== 'object' || msg.jsonrpc !== '2.0') return;

    // Reply to a host-initiated JSON-RPC request (e.g. ui/resource-teardown).
    if (!msg.method && msg.id !== undefined && pendingHostRpc.has(msg.id)) {
      const resolve = pendingHostRpc.get(msg.id);
      pendingHostRpc.delete(msg.id);
      resolve(msg);
      return;
    }

    const { id, method, params } = msg;
    if (typeof method !== 'string') return;

    switch (method) {
      case 'ui/notifications/sandbox-proxy-ready': {
        post({
          jsonrpc: '2.0',
          method: 'ui/notifications/sandbox-resource-ready',
          params: {
            html: figure.html || '',
            allow,
          },
        });
        return;
      }

      case 'ui/initialize': {
        respond(id, {
          protocolVersion: PROTOCOL_VERSION,
          hostInfo: { name: 'Patterm', version: '0.10.0' },
          hostCapabilities: {
            openLinks: {},
            serverTools: {},
            serverResources: {},
            logging: {},
            message: { text: {} },
            updateModelContext: { text: {} },
            sandbox: {},
          },
          hostContext: buildHostContext(),
        });
        return;
      }

      case 'ui/notifications/initialized': {
        if (initialized) return;
        initialized = true;
        post({
          jsonrpc: '2.0',
          method: 'ui/notifications/tool-input',
          params: {
            arguments: figure.toolInput && typeof figure.toolInput === 'object' ? figure.toolInput : {},
          },
        });
        if (figure.toolResult && typeof figure.toolResult === 'object') {
          post({
            jsonrpc: '2.0',
            method: 'ui/notifications/tool-result',
            params: figure.toolResult,
          });
        }
        return;
      }

      case 'ui/notifications/size-changed':
      case 'ui/size-change': {
        const rawHeight = params && typeof params.height === 'number' ? params.height : null;
        if (rawHeight !== null && Number.isFinite(rawHeight)) {
          const clamped = Math.max(MIN_HEIGHT, Math.min(MAX_HEIGHT, Math.ceil(rawHeight)));
          if (typeof options.onSizeChanged === 'function') {
            options.onSizeChanged(clamped);
          }
        }
        return;
      }

      case 'ui/request-display-mode': {
        const requested = params && typeof params.mode === 'string' ? params.mode : 'inline';
        const nextMode = requested === 'fullscreen' ? 'fullscreen' : 'inline';
        displayMode = nextMode;
        if (typeof options.onDisplayModeChanged === 'function') {
          options.onDisplayModeChanged(displayMode);
        }
        respond(id, { mode: displayMode });
        sendHostContextChanged();
        return;
      }

      case 'ui/open-link': {
        const url = safeExternalUrl(params && params.url);
        if (!url) {
          respond(id, { isError: true });
          return;
        }
        if (typeof options.onOpenLink === 'function') {
          const allowed = await options.onOpenLink(url);
          respond(id, allowed ? {} : { isError: true });
        } else {
          window.open(url, '_blank', 'noopener,noreferrer');
          respond(id, {});
        }
        return;
      }

      case 'ui/message': {
        const text = extractMessageText(params);
        if (!text) {
          respond(id, { isError: true });
          return;
        }
        if (typeof options.onMessage === 'function') {
          const accepted = await options.onMessage(text, params);
          respond(id, accepted ? {} : { isError: true });
        } else {
          respond(id, { isError: true });
        }
        return;
      }

      case 'ui/update-model-context': {
        if (typeof options.onModelContext === 'function') {
          options.onModelContext(params || {});
        }
        respond(id, {});
        return;
      }

      case 'tools/call': {
        try {
          const result = await proxyToolCall(params);
          respond(id, result);
        } catch (err) {
          respondError(id, -32000, err && err.message ? err.message : 'Tool call failed');
        }
        return;
      }

      case 'resources/read': {
        try {
          const result = await proxyResourceRead(params);
          respond(id, result);
        } catch (err) {
          respondError(id, -32000, err && err.message ? err.message : 'Resource read failed');
        }
        return;
      }

      case 'notifications/message': {
        const level = params && typeof params.level === 'string' ? params.level : 'info';
        console.debug('[mcp-app]', figure.toolName, level, params && params.data);
        return;
      }

      case 'ping': {
        respond(id, {});
        return;
      }

      default: {
        if (id !== undefined && id !== null) {
          respondError(id, -32601, `Unsupported method: ${method}`);
        }
      }
    }
  }

  window.addEventListener('message', handleMessage);

  return {
    setDisplayMode(mode) {
      const next = mode === 'fullscreen' ? 'fullscreen' : 'inline';
      if (next !== displayMode) {
        displayMode = next;
        sendHostContextChanged();
      }
    },
    async destroy() {
      if (tornDown) return;
      if (initialized && iframe.contentWindow) {
        const id = nextHostRpcId++;
        const done = new Promise((resolve) => {
          pendingHostRpc.set(id, resolve);
          setTimeout(() => {
            if (pendingHostRpc.delete(id)) resolve(null);
          }, 250);
        });
        post({ jsonrpc: '2.0', id, method: 'ui/resource-teardown', params: {} });
        await done;
      }
      tornDown = true;
      window.removeEventListener('message', handleMessage);
      pendingHostRpc.clear();
      iframe.remove();
    },
  };
}

// Expose globally for Rune WASM inline overlays without dynamic import overhead.
window.__pattermMcpApp = { mountMcpApp, cspSummary };

// Standalone page bootstrap (`/mcp-apps/{sha256}`).
async function bootStandalone() {
  const stage = document.getElementById('app-stage');
  if (!stage) return;

  const titleEl = document.getElementById('app-title');
  const serverEl = document.getElementById('app-server');
  const cspEl = document.getElementById('app-csp');
  const sourceEl = document.getElementById('app-source');
  const mainEl = document.getElementById('app-main');
  const btnSource = document.getElementById('btn-source');
  const btnFullscreen = document.getElementById('btn-fullscreen');
  const confirmEl = document.getElementById('app-confirm');
  const confirmTitle = document.getElementById('confirm-title');
  const confirmBody = document.getElementById('confirm-body');
  const confirmOk = document.getElementById('confirm-ok');
  const confirmCancel = document.getElementById('confirm-cancel');

  const match = location.pathname.match(/^\/mcp-apps\/([0-9a-f]{64})$/);
  if (!match) {
    stage.innerHTML = '<div class="error">Invalid MCP App address.</div>';
    return;
  }
  const sha256 = match[1];
  const params = new URLSearchParams(location.search);
  const host = params.get('host');
  const embed = params.get('embed') === '1';
  const query = hostQuery(host);
  if (embed) {
    document.body.classList.add('embed');
  }

  // Optional native bridge installed by Desktop CEF OSR (via main-frame
  // `on_load_start`) or Android WebView (via origin-restricted, main-frame
  // `WebMessagePort`, never reachable from the opaque-origin guest).
  function nativeBridge() {
    return window.__pattermNativeBridge || null;
  }
  let expectedAndroidPortNonce = null;
  let pendingAndroidHeight = null;
  if (embed) {
    window.__pattermExpectAndroidPort = (nonce) => {
      expectedAndroidPortNonce =
        typeof nonce === 'string' && nonce.length >= 16 ? nonce : null;
    };
    window.addEventListener('message', (ev) => {
      if (
        window.__pattermNativeBridge ||
        ev.source !== null ||
        !expectedAndroidPortNonce ||
        ev.data !== expectedAndroidPortNonce ||
        !ev.ports ||
        !ev.ports[0]
      ) {
        return;
      }
      expectedAndroidPortNonce = null;
      const port = ev.ports[0];
      port.start();
      const send = (payload) => port.postMessage(JSON.stringify(payload));
      window.__pattermNativeBridge = Object.freeze({
        onSizeChanged(height) {
          send({ kind: 'size_changed', height: Number(height) || 0 });
        },
        onDisplayModeChanged(mode) {
          send({ kind: 'display_mode', fullscreen: mode === 'fullscreen' });
        },
        onMessage(text, token) {
          send({ kind: 'message', text: String(text || ''), token: Number(token) || 0 });
        },
        onOpenLink(url) {
          send({ kind: 'open_link', url: String(url || '') });
        },
        onTeardownComplete() {
          send({ kind: 'teardown_complete' });
        },
      });
      if (pendingAndroidHeight !== null) {
        const h = pendingAndroidHeight;
        pendingAndroidHeight = null;
        window.__pattermNativeBridge.onSizeChanged(h);
      }
    });
  }
  const nativeMessageWaiters = new Map();
  let nextNativeMessageToken = 1;
  window.__pattermNativeResolveMessage = (token, accepted) => {
    const resolve = nativeMessageWaiters.get(token);
    if (resolve) {
      nativeMessageWaiters.delete(token);
      resolve(Boolean(accepted));
    }
  };

  let figure;
  try {
    const res = await fetch(`/api/mcp-apps/${sha256}${query}`, { credentials: 'same-origin' });
    if (!res.ok) {
      const err = await res.json().catch(() => ({}));
      throw new Error(err.message || `Could not load MCP App (HTTP ${res.status})`);
    }
    figure = await res.json();
  } catch (err) {
    titleEl.textContent = 'MCP App unavailable';
    stage.innerHTML = '';
    const box = document.createElement('div');
    box.className = 'error';
    box.textContent = err && err.message ? err.message : 'Could not load MCP App.';
    stage.appendChild(box);
    return;
  }

  document.title = `${figure.title} · Patterm`;
  titleEl.textContent = figure.title;
  serverEl.textContent = host ? `${figure.serverName} · ${host}` : figure.serverName;
  cspEl.textContent = cspSummary(figure.csp);
  sourceEl.textContent = [
    `Resource: ${figure.resourceUri}`,
    `Server: ${figure.serverName} · Tool: ${figure.toolName}`,
    `CSP: ${JSON.stringify(figure.csp, null, 2)}`,
    `Tool input: ${JSON.stringify(figure.toolInput, null, 2)}`,
    '',
    figure.html,
  ].join('\n');

  let pendingConfirm = null;
  function askConfirm(title, body, okLabel) {
    if (pendingConfirm) pendingConfirm(false);
    confirmTitle.textContent = title;
    confirmBody.textContent = body;
    confirmOk.textContent = okLabel;
    confirmEl.classList.add('visible');
    return new Promise((resolve) => {
      pendingConfirm = (result) => {
        confirmEl.classList.remove('visible');
        pendingConfirm = null;
        resolve(result);
      };
    });
  }
  confirmOk.addEventListener('click', () => pendingConfirm && pendingConfirm(true));
  confirmCancel.addEventListener('click', () => pendingConfirm && pendingConfirm(false));

  let fullscreen = false;
  let sourceOpen = false;
  let mounted = null;

  function applyFullscreen(next) {
    fullscreen = next;
    if (!embed) {
      mainEl.classList.toggle('fullscreen', fullscreen);
      btnFullscreen.textContent = fullscreen ? 'Exit fullscreen' : 'Fullscreen';
    }
    if (mounted) mounted.setDisplayMode(fullscreen ? 'fullscreen' : 'inline');
  }

  window.__pattermNativeSetDisplayMode = (mode) => {
    applyFullscreen(mode === 'fullscreen');
  };
  window.__pattermNativeTeardown = async () => {
    for (const [, resolve] of nativeMessageWaiters) resolve(false);
    nativeMessageWaiters.clear();
    if (mounted) {
      await mounted.destroy();
      mounted = null;
    }
    const bridge = nativeBridge();
    if (bridge && typeof bridge.onTeardownComplete === 'function') {
      bridge.onTeardownComplete();
    }
  };

  btnSource.addEventListener('click', () => {
    sourceOpen = !sourceOpen;
    sourceEl.classList.toggle('visible', sourceOpen);
    stage.style.display = sourceOpen ? 'none' : 'block';
    btnSource.textContent = sourceOpen ? 'App' : 'Source';
  });

  btnFullscreen.addEventListener('click', () => applyFullscreen(!fullscreen));

  mounted = mountMcpApp(stage, figure, {
    host,
    displayMode: 'inline',
    onSizeChanged(height) {
      const bridge = nativeBridge();
      if (embed && bridge && typeof bridge.onSizeChanged === 'function') {
        bridge.onSizeChanged(height);
      } else if (embed) {
        pendingAndroidHeight = height;
      } else if (!fullscreen && !embed) {
        stage.style.height = `${height}px`;
      }
    },
    onDisplayModeChanged(mode) {
      const bridge = nativeBridge();
      if (embed && bridge && typeof bridge.onDisplayModeChanged === 'function') {
        bridge.onDisplayModeChanged(mode);
      }
      applyFullscreen(mode === 'fullscreen');
    },
    onOpenLink(url) {
      const bridge = nativeBridge();
      if (embed && bridge && typeof bridge.onOpenLink === 'function') {
        bridge.onOpenLink(url);
        return true;
      }
      window.open(url, '_blank', 'noopener,noreferrer');
      return true;
    },
    onConfirmToolCall(req) {
      return askConfirm(
        `Allow ${req.serverName}.${req.toolName}?`,
        `${req.hint}${req.description ? `\n${req.description}` : ''}\n\nArguments:\n${JSON.stringify(req.arguments, null, 2)}`,
        'Allow tool call',
      );
    },
    onMessage(text) {
      const bridge = nativeBridge();
      if (embed && bridge && typeof bridge.onMessage === 'function') {
        const token = nextNativeMessageToken++;
        return new Promise((resolve) => {
          nativeMessageWaiters.set(token, resolve);
          bridge.onMessage(text, token);
        });
      }
      return askConfirm(
        'App requested a chat message (copy from standalone view)',
        text,
        'Copy message',
      ).then((ok) => {
        if (ok && navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(text).catch(() => {});
        }
        return ok;
      });
    },
  });

  window.addEventListener('pagehide', () => {
    if (mounted) mounted.destroy();
  });
}

if (document.getElementById('app-stage')) {
  bootStandalone();
}
