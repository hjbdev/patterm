#!/usr/bin/env bash
# Builds the lazy out-of-process CEF Off-Screen Rendering sidecar
# (`patterm-browser-engine`) and assembles a self-contained runtime bundle
# under `crates/patterm-browser-engine/target/bundle/`.
# Excluded from the default Cargo workspace so normal desktop/server builds
# remain fast and zero-Chromium.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENGINE_DIR="$ROOT/crates/patterm-browser-engine"
PROFILE="${PROFILE:-release}"

if [[ "$PROFILE" == "release" ]]; then
  mbx build --manifest-path "$ENGINE_DIR/Cargo.toml" --release
  BIN="$ENGINE_DIR/target/release/patterm-browser-engine"
  CEF_ROOT="$(find -L "$ENGINE_DIR/target/release/build" -name "libcef.so" -o -name "libcef.dll" -o -name "Chromium Embedded Framework" 2>/dev/null | head -n 1)"
else
  mbx build --manifest-path "$ENGINE_DIR/Cargo.toml"
  BIN="$ENGINE_DIR/target/debug/patterm-browser-engine"
  CEF_ROOT="$(find -L "$ENGINE_DIR/target/debug/build" -name "libcef.so" -o -name "libcef.dll" -o -name "Chromium Embedded Framework" 2>/dev/null | head -n 1)"
fi

BUNDLE="$ENGINE_DIR/target/bundle"
rm -rf "$BUNDLE"
mkdir -p "$BUNDLE"

if [[ -n "${CEF_ROOT:-}" ]]; then
  CEF_DIR="$(dirname "$CEF_ROOT")"
  cp -a "$CEF_DIR"/. "$BUNDLE"/
fi
cp -f "$BIN" "$BUNDLE/"

echo "Built patterm-browser-engine bundle ($PROFILE) at $BUNDLE"
