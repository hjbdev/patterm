#!/usr/bin/env node
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import net from "node:net";
import path from "node:path";
import tls from "node:tls";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

function parseArgs(argv) {
  const opts = {
    host: process.env.PATTERM_UI_HOST || "127.0.0.1",
    port: Number(process.env.PATTERM_UI_PORT || 8799),
    upstream: process.env.PATTERM_SERVER_URL || "http://127.0.0.1:8787",
    dir: path.resolve(__dirname, "target/web"),
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--host" && argv[i + 1]) opts.host = argv[++i];
    else if (arg === "--port" && argv[i + 1]) opts.port = Number(argv[++i]);
    else if (arg === "--upstream" && argv[i + 1]) opts.upstream = argv[++i];
    else if (arg === "--dir" && argv[i + 1]) opts.dir = path.resolve(argv[++i]);
  }
  return opts;
}

function logProxy(kind, msg) {
  console.log(`[${new Date().toISOString()}] [${kind}] ${msg}`);
}

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};

const COMPRESSIBLE = new Set([".wasm", ".js", ".mjs", ".html", ".css", ".json", ".svg"]);
const compressedCache = new Map();

function getCompressed(filePath, mtimeMs, encoding, raw) {
  const key = `${filePath}:${mtimeMs}:${encoding}`;
  const hit = compressedCache.get(key);
  if (hit) return hit;
  const out =
    encoding === "br"
      ? zlib.brotliCompressSync(raw, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 6 } })
      : zlib.gzipSync(raw, { level: 6 });
  compressedCache.set(key, out);
  return out;
}

const opts = parseArgs(process.argv.slice(2));
const upstreamUrl = new URL(opts.upstream);
const staticRoot = path.resolve(opts.dir);

function serveStatic(req, res) {
  const urlPath = (req.url || "/").split("?")[0];
  let rel = decodeURIComponent(urlPath === "/" ? "/index.html" : urlPath).replace(/^\/+/, "");
  if (!rel) rel = "index.html";
  const resolved = path.resolve(staticRoot, rel);
  if (resolved !== staticRoot && !resolved.startsWith(staticRoot + path.sep)) {
    res.writeHead(403, { "content-type": "text/plain" });
    res.end("Forbidden");
    return;
  }

  let stat;
  try {
    stat = fs.statSync(resolved);
    if (!stat.isFile()) throw new Error("not a file");
  } catch {
    res.writeHead(404, { "content-type": "text/plain" });
    res.end(`Missing ${urlPath} in ${staticRoot} (run bash ui/scripts/build-web.sh first)`);
    return;
  }

  const ext = path.extname(resolved).toLowerCase();
  const mime = MIME[ext] || "application/octet-stream";
  const raw = fs.readFileSync(resolved);
  const accept = String(req.headers["accept-encoding"] || "");
  const headers = {
    "content-type": mime,
    "cache-control": ext === ".html" ? "no-cache" : "public, max-age=60",
  };

  let body = raw;
  if (COMPRESSIBLE.has(ext) && raw.length >= 1024) {
    if (accept.includes("br")) {
      body = getCompressed(resolved, stat.mtimeMs, "br", raw);
      headers["content-encoding"] = "br";
      headers.vary = "Accept-Encoding";
    } else if (accept.includes("gzip")) {
      body = getCompressed(resolved, stat.mtimeMs, "gzip", raw);
      headers["content-encoding"] = "gzip";
      headers.vary = "Accept-Encoding";
    }
  }
  headers["content-length"] = String(body.length);
  if (ext === ".html" || ext === ".wasm" || ext === ".js") {
    const enc = headers["content-encoding"] ? ` ${headers["content-encoding"]}` : "";
    logProxy("STATIC", `${req.method || "GET"} ${urlPath} -> 200 (${body.length} B${enc})`);
  }
  res.writeHead(200, headers);
  res.end(body);
}

function proxyHttp(req, res) {
  const target = new URL(req.url || "/", upstreamUrl);
  const headers = { ...req.headers };
  headers.host = upstreamUrl.host;
  if (headers.origin || (req.method && !["GET", "HEAD"].includes(req.method))) {
    headers.origin = upstreamUrl.origin;
  }
  delete headers["sec-fetch-site"];

  const client = target.protocol === "https:" ? https : http;
  const upReq = client.request(
    {
      protocol: target.protocol,
      hostname: target.hostname,
      port: target.port || (target.protocol === "https:" ? 443 : 80),
      path: target.pathname + target.search,
      method: req.method,
      headers,
    },
    (upRes) => {
      logProxy("API", `${req.method || "GET"} ${req.url || "/"} -> ${upRes.statusCode || 502}`);
      res.writeHead(upRes.statusCode || 502, upRes.headers);
      upRes.pipe(res);
    },
  );
  upReq.on("error", (err) => {
    if (!res.headersSent) {
      res.writeHead(502, { "content-type": "application/json" });
    }
    res.end(JSON.stringify({ message: `Upstream error: ${err.message}` }));
  });
  req.pipe(upReq);
}

const server = http.createServer((req, res) => {
  const urlPath = req.url || "/";
  if (urlPath.startsWith("/api/") || urlPath === "/health") {
    proxyHttp(req, res);
    return;
  }
  serveStatic(req, res);
});

server.on("upgrade", (req, clientSocket, head) => {
  const urlPath = req.url || "/";
  if (!urlPath.startsWith("/api/")) {
    clientSocket.destroy();
    return;
  }
  const port = Number(upstreamUrl.port || (upstreamUrl.protocol === "https:" ? 443 : 80));
  const upSocket =
    upstreamUrl.protocol === "https:"
      ? tls.connect({ host: upstreamUrl.hostname, port, servername: upstreamUrl.hostname })
      : net.connect({ host: upstreamUrl.hostname, port });

  const cleanCleanup = () => {
    clientSocket.destroy();
    upSocket.destroy();
  };
  clientSocket.on("error", cleanCleanup);
  upSocket.on("error", cleanCleanup);

  upSocket.on("connect", () => {
    logProxy("WS", `upgrade ${urlPath} (${req.socket.remoteAddress || "unknown"})`);
    const lines = [`${req.method || "GET"} ${urlPath} HTTP/${req.httpVersion || "1.1"}`];
    let hasOrigin = false;
    for (let i = 0; i < req.rawHeaders.length; i += 2) {
      const name = req.rawHeaders[i];
      const value = req.rawHeaders[i + 1];
      const lower = name.toLowerCase();
      if (lower === "host") {
        lines.push(`Host: ${upstreamUrl.host}`);
      } else if (lower === "origin") {
        hasOrigin = true;
        lines.push(`Origin: ${upstreamUrl.origin}`);
      } else if (lower === "sec-fetch-site") {
        lines.push("Sec-Fetch-Site: same-origin");
      } else {
        lines.push(`${name}: ${value}`);
      }
    }
    if (!hasOrigin) {
      lines.push(`Origin: ${upstreamUrl.origin}`);
    }
    lines.push("", "");
    upSocket.write(lines.join("\r\n"));
    if (head && head.length > 0) {
      upSocket.write(head);
    }
    clientSocket.on("close", () => {
      logProxy("WS", `close ${urlPath}`);
    });
    upSocket.pipe(clientSocket);
    clientSocket.pipe(upSocket);
  });
});

server.listen(opts.port, opts.host, () => {
  const shownHost = opts.host === "0.0.0.0" ? "<your-ip>" : opts.host;
  console.log(`patterm-ui WASM proxy listening on http://${opts.host}:${opts.port}`);
  console.log(`  static:   ${staticRoot}`);
  console.log(`  upstream: ${upstreamUrl.origin}`);
  console.log(`  open:     http://${shownHost}:${opts.port}/`);
});
