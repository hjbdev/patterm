// window.pattermShell: what the web clients may ask of the desktop shell. It
// runs in the top frame only, before the page's own scripts. The shell
// answers with `patterm-shell:<name>` events on the window.
(() => {
  // WebKit offers the message handler to every frame, figure frames included;
  // the shell drops messages without this launch's token.
  const token = 'PATTERM_BRIDGE_TOKEN';
  const ipc = window.webkit.messageHandlers.ipc;
  const post = (message) => ipc.postMessage(JSON.stringify([token, message]));
  const reads = new Map();
  let nextRead = 0;
  window.addEventListener('patterm-shell:clipboard', (event) => {
    const { id, text, hasImage } = event.detail;
    reads.get(id)?.({ text, hasImage });
    reads.delete(id);
  });
  // Rune's canvas client opens links with window.open(url, '_blank',
  // 'noopener,noreferrer') from inside its pointer or key handler. WebKitGTK
  // only hands such a popup to the shell while its own gesture token is live
  // and drops it silently otherwise, so Rune sends those links over the
  // bridge instead, under the popup blocker's rules: one link per trusted
  // press or key in this document, while that input's event is dispatching
  // and the page has transient user activation. Input inside a frame never
  // reaches these listeners, so a frame cannot arm it even through
  // window.top. Every other call, including one where WebKit has no
  // navigator.userActivation, takes WebKit's own path, so a link never
  // opens twice. The Vue client and same-origin pages keep window.open.
  const nativeOpen = window.open;
  const external = new Set(['http:', 'https:', 'mailto:']);
  const runePage = () => window.location.pathname.startsWith('/experimental/');
  let armed = false;
  const arm = (event) => {
    if (!event.isTrusted) return;
    armed = true;
    // The task after this event's dispatch: a later call is not this input's.
    setTimeout(() => {
      armed = false;
    }, 0);
  };
  for (const name of ['pointerup', 'keydown']) {
    window.addEventListener(name, arm, { capture: true, passive: true });
  }
  window.open = function open(url, target, features) {
    if (runePage() && armed && /(^|[\s,])noopener([\s,=]|$)/i.test(String(features ?? ''))) {
      let parsed = null;
      try {
        parsed = new URL(String(url), window.location.href);
      } catch {}
      const activation = window.navigator.userActivation;
      if (parsed && external.has(parsed.protocol) && parsed.origin !== window.location.origin && activation?.isActive) {
        armed = false;
        post({ kind: 'open_url', url: parsed.href });
        return null;
      }
    }
    return nativeOpen.apply(this, arguments);
  };
  window.pattermShell = Object.freeze({
    notify: ({ id, title, body, urgency, url }) => post({ kind: 'notify', id, title, body, urgency, url }),
    setBadge: (count) => post({ kind: 'badge', count }),
    readClipboard: () => new Promise((resolve) => {
      const id = ++nextRead;
      reads.set(id, resolve);
      post({ kind: 'read_clipboard', id });
    }),
    writeClipboard: (text) => post({ kind: 'write_clipboard', text }),
    // A clicked notification opens its page.
    onNavigate: (handler) => {
      const listener = (event) => handler(event.detail);
      window.addEventListener('patterm-shell:navigate', listener);
      return () => window.removeEventListener('patterm-shell:navigate', listener);
    }
  });
})();
