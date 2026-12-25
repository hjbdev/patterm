#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.local/share/mbx/bin:$HOME/.local/bin:$HOME/.cargo/bin:$PATH"

UI_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${RUNE_WEB_OUT:-$UI_DIR/target/web}"

if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "error: wasm-bindgen CLI not found on PATH (checked \$HOME/.cargo/bin)" >&2
  exit 1
fi

LOCK_VER="$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/"/, "", $3); print $3; exit}' "$UI_DIR/Cargo.lock")"
CLI_VER="$(wasm-bindgen --version | awk '{print $2}')"
if [[ -n "$LOCK_VER" && "$LOCK_VER" != "$CLI_VER" ]]; then
  echo "error: wasm-bindgen CLI ($CLI_VER) does not match Cargo.lock ($LOCK_VER)" >&2
  echo "run: cargo install --locked wasm-bindgen-cli --version $LOCK_VER" >&2
  exit 1
fi

if command -v mbx >/dev/null 2>&1; then
  CARGO_CMD=(mbx)
else
  CARGO_CMD=(cargo)
fi

echo "==> Building patterm-ui for wasm32-unknown-unknown (--release via ${CARGO_CMD[0]})..."
BUILD_JSON="$(mktemp)"
trap 'rm -f "$BUILD_JSON"' EXIT
# Cargo discovers ui/.cargo/config.toml from its working directory.
(
  cd "$UI_DIR"
  "${CARGO_CMD[@]}" build \
    --manifest-path "$UI_DIR/Cargo.toml" \
    --locked \
    --target wasm32-unknown-unknown \
    --release \
    --lib \
    --message-format=json-render-diagnostics
) >"$BUILD_JSON"

WASM_IN="$(node - "$BUILD_JSON" "$UI_DIR/target/wasm32-unknown-unknown/release/patterm_ui.wasm" <<'NODE'
const fs = require("node:fs");
const [jsonPath, fallback] = process.argv.slice(2);
let found = "";
for (const line of fs.readFileSync(jsonPath, "utf8").split("\n")) {
  if (!line.trim()) continue;
  try {
    const msg = JSON.parse(line);
    if (msg.reason === "compiler-artifact" && Array.isArray(msg.filenames)) {
      const wasm = msg.filenames.find((f) => f.endsWith("patterm_ui.wasm"));
      if (wasm) found = wasm;
    }
  } catch {}
}
process.stdout.write(found || fallback);
NODE
)"

if [[ ! -f "$WASM_IN" ]]; then
  echo "error: compiled wasm artifact not found at $WASM_IN" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
# The manifest, icons, offline page and service worker, which belong at the root.
cp -R "$UI_DIR/../public/." "$OUT_DIR/"

echo "==> Running wasm-bindgen ($CLI_VER) on $WASM_IN..."
wasm-bindgen \
  --target web \
  --out-dir "$OUT_DIR" \
  --out-name app \
  "$WASM_IN"

cat >"$OUT_DIR/boot.js" <<'JS'
import init from './app.js';

init().catch((err) => {
  const pre = document.createElement('pre');
  pre.id = 'boot-error';
  pre.textContent = 'Patterm WASM boot failed:\n' + String(err);
  document.body.appendChild(pre);
});
JS

cat >"$OUT_DIR/index.html" <<'HTML'
<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover" />
    <meta name="theme-color" content="#080808" />
    <meta name="mobile-web-app-capable" content="yes" />
    <meta name="apple-mobile-web-app-capable" content="yes" />
    <!-- Draw under the iOS status bar; Rune pads by the safe area. -->
    <meta name="apple-mobile-web-app-status-bar-style" content="black-translucent" />
    <meta name="apple-mobile-web-app-title" content="Patterm" />
    <link rel="manifest" href="/manifest.webmanifest" />
    <link rel="icon" href="/icon.svg" type="image/svg+xml" />
    <link rel="apple-touch-icon" href="/icons/apple-touch-icon.png" />
    <title>Patterm</title>
    <style>
      html, body {
        margin: 0;
        padding: 0;
        width: 100%;
        height: 100%;
        background: #080808;
        color: #fafafa;
        font-family: system-ui, -apple-system, sans-serif;
        overflow: hidden;
        overscroll-behavior: none;
      }
      #boot-error {
        padding: 16px;
        color: #f87171;
        font-family: ui-monospace, monospace;
        font-size: 13px;
        white-space: pre-wrap;
      }
    </style>
  </head>
  <body>
    <!-- An external module keeps the bundle compatible with Patterm's CSP
         (`script-src 'self'`), which blocks inline scripts. -->
    <script type="module" src="/boot.js"></script>
  </body>
</html>
HTML

if [[ "${RUNE_SKIP_SIZES:-}" == 1 ]]; then exit 0; fi
echo "==> Bundle sizes in $OUT_DIR:"
node - "$OUT_DIR" <<'NODE'
const fs = require("node:fs");
const path = require("node:path");
const zlib = require("node:zlib");

const outDir = process.argv[2];
for (const name of ["app_bg.wasm", "app.js"]) {
  const raw = fs.readFileSync(path.join(outDir, name));
  const gz = zlib.gzipSync(raw, { level: 9 });
  const br = zlib.brotliCompressSync(raw, {
    params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 11 },
  });
  const fmt = (n) => `${n.toLocaleString("en-US")} B (${(n / (1024 * 1024)).toFixed(2)} MiB)`;
  console.log(`${name}:`);
  console.log(`  raw:    ${fmt(raw.length)}`);
  console.log(`  gzip:   ${fmt(gz.length)}`);
  console.log(`  brotli: ${fmt(br.length)}`);
}
NODE
