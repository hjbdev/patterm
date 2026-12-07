// window.pattermShell: what the Vue client may ask of the desktop shell. It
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
