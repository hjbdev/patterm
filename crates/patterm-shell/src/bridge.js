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
  // Image paste in Rune: WebKitGTK gives the paste event nothing for an
  // image-only clipboard, so Rune's composer asks the shell for the image. The
  // shell reads the clipboard only for the first ask within a second of a
  // trusted paste that reached this document on a Rune page and carried no
  // data of its own. Script, a frame's own paste, a paste with text or files,
  // or a later call gets null without reaching the shell, and one read runs at
  // a time.
  const runePage = () => window.location.pathname.startsWith('/experimental/');
  let pasteUntil = 0;
  window.addEventListener('paste', (event) => {
    const empty = !event.clipboardData?.types.length;
    pasteUntil = event.isTrusted && runePage() && empty ? performance.now() + 1000 : 0;
  }, { capture: true });
  const images = new Map();
  let nextImage = 0;
  window.addEventListener('patterm-shell:clipboard-image', (event) => {
    const { id, mime, data, tooLarge } = event.detail;
    const resolve = images.get(id);
    images.delete(id);
    resolve?.(tooLarge ? { tooLarge: true } : mime && data ? { mime, data } : null);
  });
  const readClipboardImage = () => {
    if (!runePage() || performance.now() > pasteUntil || images.size) return Promise.resolve(null);
    pasteUntil = 0;
    const id = ++nextImage;
    return new Promise((resolve) => {
      images.set(id, resolve);
      post({ kind: 'read_clipboard_image', id });
      setTimeout(() => {
        if (images.delete(id)) resolve(null);
      }, 5000);
    });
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
    readClipboardImage,
    // A clicked notification opens its page.
    onNavigate: (handler) => {
      const listener = (event) => handler(event.detail);
      window.addEventListener('patterm-shell:navigate', listener);
      return () => window.removeEventListener('patterm-shell:navigate', listener);
    }
  });
})();
