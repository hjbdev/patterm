import { sharedBrowser, closeSharedBrowser, StaticSite } from "@anomaly/tear-browser";
import { resolve } from "node:path";
import { api, conversation } from "./fixture.mjs";

export { closeSharedBrowser as shutdown };

export async function launch(
  client,
  { realtimeBrowser, width = 1280, height = 800, thread = true, setup = () => {} } = {},
) {
  const browser = realtimeBrowser ?? (await sharedBrowser());
  const context = await browser.newContext({
    viewport: { width, height },
    serviceWorkers: "block",
    permissions: [],
  });
  const dir =
    client === "vue"
      ? (process.env.VUE_DIR ?? "../../dist/renderer")
      : (process.env.RUNE_DIR ?? "../target/web");
  const site = new StaticSite({ dir: resolve(dir), spa: true });
  const requests = [],
    messages = [],
    sockets = [],
    errors = [];
  const backend = {
    conversation,
    api: (req) => structuredClone(api(req)),
    requests,
    messages,
    sockets,
    errors,
  };
  setup(backend);
  const origin = "http://parity.tear.localhost";
  // Route handlers fulfil all fixture traffic even when Chromium is offline.
  // Never allow a missed route or an unexpected popup to contact a real service.
  await context.setOffline(true);
  if (client === "rune" && process.env.RUNE_PROFILE === "1") {
    await context.addInitScript(() => {
      const schedule = window.requestAnimationFrame.bind(window);
      window.requestAnimationFrame = (callback) => schedule((timestamp) => {
        const sample = window.switchTimings;
        const start = performance.now();
        try {
          callback(timestamp);
        } finally {
          if (sample && !sample.accessible && sample.frames.length < 16) {
            sample.frames.push([Math.round(start - sample.start), Math.round(performance.now() - start)]);
          }
        }
      });
    });
  }
  // WebRTC can bypass request routing. Deny capture before any app script,
  // and count attempts so the voice error path is observable on both clients.
  await context.addInitScript(() => {
    window.fixtureMedia = { capture: 0, peers: 0 };
    Object.defineProperty(navigator, "mediaDevices", {
      value: {
        enumerateDevices: async () => [],
        getUserMedia: async () => {
          window.fixtureMedia.capture++;
          throw new DOMException("Fixture denies microphone access", "NotAllowedError");
        },
      },
    });
    const blockedPeer = class {
      constructor() {
        window.fixtureMedia.peers++;
        throw Error("Real WebRTC is disabled in this fixture");
      }
    };
    window.RTCPeerConnection = window.webkitRTCPeerConnection = blockedPeer;
  });
  await context.route("**/*", async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin !== origin) {
      errors.push("blocked " + url.origin);
      return route.abort();
    }
    if (url.pathname.startsWith("/api/") || url.pathname === "/health") {
      let body;
      try {
        body = request.postDataJSON();
      } catch {}
      const call = { url: url.href, path: url.pathname, method: request.method(), body };
      requests.push(call);
      const response = await backend.api(call);
      if (response.status === 404) errors.push("unhandled " + call.method + " " + call.path);
      return route.fulfill(response);
    }
    // The Rust release mounts the WASM bundle beside Vue at /experimental/.
    const path = client === "rune" ? url.pathname.replace(/^\/experimental\//, "/") : url.pathname;
    if (client === "rune" && path === url.pathname) {
      errors.push("Rune asset outside /experimental/ " + url.pathname);
      return route.abort();
    }
    const file = site.lookup(path);
    if (client === "rune" && file.contentType.startsWith("text/html")) {
      file.headers = { "Content-Security-Policy": "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'" };
    }
    if (client === "vue" && file.contentType.startsWith("text/html")) {
      file.body = Buffer.from(file.body)
        .toString()
        .replaceAll('="./', '="/')
        .replace(
          "</head>",
          `<meta name="patterm-typed-api" content="1"><meta name="patterm-session" content='{"password_set":false,"signed_in":true,"tailnet":false}'></head>`,
        );
    }
    return route.fulfill({ ...file, body: Buffer.from(file.body) });
  });
  await context.routeWebSocket("**/*", (ws) => {
    if (ws.url() !== "ws://parity.tear.localhost/api/events") {
      errors.push("blocked unexpected socket");
      return ws.close();
    }
    sockets.push(ws);
    ws.onMessage(async (data) => {
      const msg = JSON.parse(data.toString());
      messages.push(msg);
      if (msg.id == null) {
        errors.push("unexpected unnumbered socket message");
        return;
      }
      if (await backend.intercept?.(msg, ws)) return;
      const args = msg.args ?? msg.arguments ?? {};
      const id = args.process_id;
      let result;
      switch (msg.channel ?? msg.tool) {
        case "patterm:agent:subscribe":
          result = {
            controlling: args.subscribed,
            conversation:
              args.snapshot === false || !args.subscribed ? undefined : backend.conversation(id),
          };
          break;
        case "patterm:terminal:subscribe":
          if (args.subscribed)
            ws.send(
              JSON.stringify({
                event: "terminal-control",
                payload: { processId: id, controlling: true },
              }),
            );
          result = {
            ok: true,
            cols: args.cols,
            rows: args.rows,
            process_id: id,
            controlling: args.subscribed,
            resized: args.subscribed,
          };
          break;
        case "patterm:terminal:status":
          result = { mouse: null };
          break;
        case "patterm:presence:update":
        case "patterm:terminal:configure":
        case "patterm:terminal:focus":
        case "patterm:terminal:wheel":
        case "patterm:terminal:resize":
          result = { ok: true, cols: args.cols, rows: args.rows };
          break;
        default:
          errors.push("unhandled socket " + msg.channel);
      }
      ws.send(JSON.stringify({ id: msg.id, ok: !!result, result }));
    });
  });
  const page = await context.newPage();
  // Tear launches Chromium with frame control. Pump real frames for Rune and Vue animations.
  const cdp = await context.newCDPSession(page);
  let live = true;
  // Serialise resizes with beginFrame. Resizing mid-frame can stall the
  // headless compositor and prevent both resize events and screenshots.
  let pending = Promise.resolve();
  function resize(viewport) {
    pending = pending.then(() => page.setViewportSize(viewport));
    return pending;
  }
  async function pump() {
    if (!live) return;
    try {
      pending = pending.then(() => cdp.send("HeadlessExperimental.beginFrame", { interval: 33 }));
      await pending;
      setTimeout(pump, 30);
    } catch (e) {
      if (live) errors.push(e.message);
    }
  }
  if (!realtimeBrowser && process.platform !== "darwin") pump();
  page.on("pageerror", (e) => errors.push(e.stack ?? e.message));
  page.on("console", (m) => {
    if (process.env.DEBUG && m.type() === "error") console.error(m.text().slice(0, 320));
  });
  await page.goto(
    origin + (client === "rune" ? "/experimental/" : thread ? "/projects/proj_patterm/agents/sess_main" : "/"),
    { waitUntil: "domcontentloaded" },
  );
  return {
    client,
    backend,
    page,
    resize,
    close: () => {
      live = false;
      return context.close();
    },
  };
}
