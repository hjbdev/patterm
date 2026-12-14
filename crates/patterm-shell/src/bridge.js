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
  // 'noopener,noreferrer') from its pointer or key handler. WebKitGTK only
  // hands such a popup to the shell while its own gesture token is live and
  // drops it silently otherwise, so Rune sends those links over the bridge
  // instead. The page's transient user activation stands in for the popup
  // blocker: without it, or where WebKit has no navigator.userActivation,
  // the call takes WebKit's own path. Only one path runs, so a link opens
  // once. The Vue client and same-origin pages keep window.open as it was.
  const nativeOpen = window.open;
  const external = new Set(['http:', 'https:', 'mailto:']);
  const runePage = () => window.location.pathname.startsWith('/experimental/');
  window.open = function open(url, target, features) {
    if (runePage() && /(^|[\s,])noopener([\s,=]|$)/i.test(String(features ?? ''))) {
      let parsed = null;
      try {
        parsed = new URL(String(url), window.location.href);
      } catch {}
      const activation = window.navigator.userActivation;
      if (parsed && external.has(parsed.protocol) && parsed.origin !== window.location.origin && activation) {
        if (activation.isActive) post({ kind: 'open_url', url: parsed.href });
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
