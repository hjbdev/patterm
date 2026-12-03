// Evaluate an async JS body in the CEF page over CDP: node cdp-eval.mjs '<js>'
const list = await (await fetch('http://127.0.0.1:47161/json/list')).json();
const page = list.find((t) => t.type === 'page' && t.url.startsWith('http://127.0.0.1:47160'));
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener('open', r, { once: true }));
ws.send(JSON.stringify({ id: 1, method: 'Runtime.evaluate', params: { expression: `(async () => { ${process.argv[2]} })()`, awaitPromise: true, returnByValue: true, userGesture: true } }));
ws.addEventListener('message', (e) => { const m = JSON.parse(e.data); if (m.id === 1) { console.log(JSON.stringify(m.result.result?.value ?? m.result)); ws.close(); } });
