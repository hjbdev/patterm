// Shared HTML Figure Host runtime.
// Used by standalone `/figures/{sha256}`, embedded `?embed=1` views inside
// Desktop CEF OSR (`patterm-browser-engine`) and Android WebView, and by
// Rune WebAssembly inline/fullscreen figure overlays.

const MIN_HEIGHT = 120;
const MAX_HEIGHT = 1600;
const FIGURE_ID_RE = /^[A-Za-z0-9_][A-Za-z0-9_-]{0,47}$/;

function hostQuery(host) {
  return host ? `?host=${encodeURIComponent(host)}` : '';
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

function formatAnswerText(id, picks) {
  if (typeof id !== 'string' || !FIGURE_ID_RE.test(id)) return null;
  const list = Array.isArray(picks) ? picks : [picks];
  const valid = [];
  for (const item of list) {
    if (!item || typeof item !== 'object') continue;
    const label = typeof item.label === 'string' ? item.label.trim() : '';
    const value = typeof item.value === 'string' ? item.value.trim() : '';
    if (!label || !value) continue;
    const prefix = typeof item.item === 'string' && item.item.trim() ? item.item.trim() : null;
    valid.push({ item: prefix, label, value });
  }
  if (valid.length === 0) return null;
  if (valid.length === 1 && !valid[0].item) {
    return `Answer to ${id}: ${valid[0].label} (${valid[0].value})`;
  }
  const lines = valid.map((p) =>
    p.item ? `- ${p.item}: ${p.label} (${p.value})` : `- ${p.label} (${p.value})`,
  );
  return `Answer to ${id}:\n${lines.join('\n')}`;
}

/**
 * Mounts a sandboxed HTML figure inside `container` using `/figure-frame`
 * (opaque origin, never `allow-same-origin`).
 */
export function mountHtmlFigure(container, doc, options = {}) {
  const host = options.host || null;
  const query = hostQuery(host);
  let tornDown = false;
  let rendered = false;
  const answers = { ...(options.answers || {}) };
  let canAnswer = options.canAnswer !== false;

  const iframe = document.createElement('iframe');
  // Opaque-origin sandbox: never allow-same-origin, allow-popups, or allow-top-navigation.
  iframe.setAttribute('sandbox', 'allow-scripts allow-forms');
  iframe.setAttribute('title', doc.title || 'HTML Figure');
  iframe.style.border = '0';
  iframe.style.width = '100%';
  iframe.style.height = '100%';
  iframe.style.display = 'block';

  // Fetch any stored local videos outside the opaque sandbox as Blobs.
  const mediaPromise = (async () => {
    const media = {};
    const videos = doc.videos && typeof doc.videos === 'object' ? doc.videos : {};
    await Promise.all(
      Object.entries(videos).map(async ([placeholder, sha]) => {
        if (typeof sha !== 'string' || !/^[0-9a-f]{64}$/.test(sha)) return;
        try {
          const res = await fetch(`/api/figure-video/${sha}${query}`, {
            credentials: 'same-origin',
          });
          if (res.ok) media[placeholder] = await res.blob();
        } catch {
          // Leave missing video placeholder unresolved.
        }
      }),
    );
    return media;
  })();

  function postToFrame(msg) {
    if (tornDown || !iframe.contentWindow) return;
    iframe.contentWindow.postMessage({ source: 'patterm-host', ...msg }, '*');
  }

  function pushState() {
    postToFrame({ type: 'state', answers, canAnswer });
  }

  async function onMessage(event) {
    if (tornDown || event.source !== iframe.contentWindow) return;
    const msg = event.data;
    if (!msg || typeof msg !== 'object' || msg.source !== 'patterm-figure') return;

    if (msg.type === 'ready' && !rendered) {
      rendered = true;
      const media = await mediaPromise;
      if (tornDown) return;
      postToFrame({ type: 'render', html: doc.html || '', media });
      pushState();
      return;
    }

    if (msg.type === 'size') {
      const h = Number(msg.height);
      if (Number.isFinite(h) && h > 0 && typeof options.onSizeChanged === 'function') {
        options.onSizeChanged(Math.max(MIN_HEIGHT, Math.min(MAX_HEIGHT, Math.ceil(h))));
      }
      return;
    }

    if (msg.type === 'open-link') {
      const safe = safeExternalUrl(msg.url);
      if (safe && typeof options.onOpenLink === 'function') {
        options.onOpenLink(safe);
      }
      return;
    }

    if (msg.type === 'answer') {
      const requestId = msg.requestId;
      const text = formatAnswerText(msg.id, msg.picks);
      if (!text) {
        postToFrame({
          type: 'answer-result',
          requestId,
          ok: false,
          error: 'Invalid answer payload',
        });
        return;
      }
      if (!canAnswer || typeof options.onMessage !== 'function') {
        postToFrame({
          type: 'answer-result',
          requestId,
          ok: false,
          error: 'This window cannot send answers',
        });
        return;
      }
      try {
        const accepted = await options.onMessage(text);
        if (accepted) {
          answers[msg.id] = text;
          pushState();
        }
        postToFrame({
          type: 'answer-result',
          requestId,
          ok: Boolean(accepted),
          error: accepted ? undefined : 'Cancelled by user',
        });
      } catch (err) {
        postToFrame({
          type: 'answer-result',
          requestId,
          ok: false,
          error: err && err.message ? err.message : 'The answer was not sent',
        });
      }
    }
  }

  window.addEventListener('message', onMessage);
  iframe.src = '/figure-frame';
  container.innerHTML = '';
  container.appendChild(iframe);

  return {
    iframe,
    setDisplayMode() {
      // HTML figures adapt automatically to container width via ResizeObserver.
    },
    updateState(nextAnswers, nextCanAnswer) {
      if (nextAnswers && typeof nextAnswers === 'object') {
        for (const key of Object.keys(answers)) {
          if (!Object.prototype.hasOwnProperty.call(nextAnswers, key)) {
            delete answers[key];
          }
        }
        Object.assign(answers, nextAnswers);
      }
      if (typeof nextCanAnswer === 'boolean') canAnswer = nextCanAnswer;
      pushState();
    },
    async destroy() {
      if (tornDown) return;
      tornDown = true;
      window.removeEventListener('message', onMessage);
      iframe.remove();
    },
  };
}

async function bootStandalone() {
  const stage = document.getElementById('app-stage');
  if (!stage) return;
  const titleEl = document.getElementById('app-title');
  const metaEl = document.getElementById('app-meta');
  const sourceEl = document.getElementById('app-source');
  const mainEl = document.getElementById('app-main');
  const btnSource = document.getElementById('btn-source');
  const btnFullscreen = document.getElementById('btn-fullscreen');
  const confirmEl = document.getElementById('app-confirm');
  const confirmTitle = document.getElementById('confirm-title');
  const confirmBody = document.getElementById('confirm-body');
  const confirmOk = document.getElementById('confirm-ok');
  const confirmCancel = document.getElementById('confirm-cancel');

  const parts = window.location.pathname.split('/').filter(Boolean);
  const sha256 = parts[parts.length - 1] || '';
  const search = new URLSearchParams(window.location.search);
  const host = search.get('host');
  const embed = search.get('embed') === '1';
  const query = hostQuery(host);

  if (embed) {
    document.body.classList.add('embed');
  }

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
  let pendingFigureState = null;
  let mounted = null;
  window.__pattermNativeResolveMessage = (token, accepted) => {
    const resolve = nativeMessageWaiters.get(token);
    if (resolve) {
      nativeMessageWaiters.delete(token);
      resolve(Boolean(accepted));
    }
  };
  window.__pattermNativeSetFigureState = (nextAnswers, nextCanAnswer) => {
    const state = {
      answers: nextAnswers && typeof nextAnswers === 'object' ? nextAnswers : {},
      canAnswer: Boolean(nextCanAnswer),
    };
    if (mounted) {
      mounted.updateState(state.answers, state.canAnswer);
    } else {
      pendingFigureState = state;
    }
  };

  let doc;
  try {
    const res = await fetch(`/api/figures/${sha256}/document${query}`, {
      credentials: 'same-origin',
    });
    if (!res.ok) {
      const err = await res.json().catch(() => ({}));
      throw new Error(err.message || `Could not load figure (HTTP ${res.status})`);
    }
    doc = await res.json();
  } catch (err) {
    titleEl.textContent = 'Figure unavailable';
    stage.innerHTML = '';
    const box = document.createElement('div');
    box.className = 'error';
    box.textContent = err && err.message ? err.message : 'Could not load figure.';
    stage.appendChild(box);
    return;
  }

  document.title = `${doc.title} · Patterm`;
  titleEl.textContent = doc.title;
  const tplLabel = doc.template ? `${doc.template.name} v${doc.template.version}` : 'HTML figure';
  metaEl.textContent = host ? `${tplLabel} · ${host}` : tplLabel;
  sourceEl.textContent = doc.sourceHtml || doc.html || '';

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
  let lastStageHeight =
    !embed && doc.height && Number.isFinite(Number(doc.height))
      ? Math.max(MIN_HEIGHT, Math.min(MAX_HEIGHT, Number(doc.height)))
      : null;

  function applyFullscreen(next) {
    fullscreen = next;
    if (!embed) {
      mainEl.classList.toggle('fullscreen', fullscreen);
      btnFullscreen.textContent = fullscreen ? 'Exit fullscreen' : 'Fullscreen';
      if (fullscreen) {
        stage.style.height = '';
      } else if (lastStageHeight !== null) {
        stage.style.height = `${lastStageHeight}px`;
      }
    }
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
    btnSource.textContent = sourceOpen ? 'Figure' : 'Source';
  });
  btnFullscreen.addEventListener('click', () => applyFullscreen(!fullscreen));

  if (!embed && lastStageHeight !== null) {
    stage.style.height = `${lastStageHeight}px`;
  }

  const initialAnswers = pendingFigureState ? pendingFigureState.answers : {};
  const initialCanAnswer = pendingFigureState ? pendingFigureState.canAnswer : !embed;
  pendingFigureState = null;

  mounted = mountHtmlFigure(stage, doc, {
    host,
    answers: initialAnswers,
    canAnswer: initialCanAnswer,
    onSizeChanged(height) {
      const bridge = nativeBridge();
      if (embed && bridge && typeof bridge.onSizeChanged === 'function') {
        bridge.onSizeChanged(height);
      } else if (embed) {
        pendingAndroidHeight = height;
      } else if (!embed) {
        lastStageHeight = height;
        if (!fullscreen) {
          stage.style.height = `${height}px`;
        }
      }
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
        'Figure requested an answer (copy from standalone view)',
        text,
        'Copy answer',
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

window.__pattermHtmlFigure = { mountHtmlFigure };

if (document.getElementById('app-stage')) {
  bootStandalone();
}
