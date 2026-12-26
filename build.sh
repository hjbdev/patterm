#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEBUG=false
if [[ "${1:-}" == --debug && $# == 1 ]]; then
  DEBUG=true
elif (( $# )); then
  printf 'Usage: build.sh [--debug]\n' >&2
  exit 1
fi

export PATH="$HOME/.cargo/bin:$PATH"

command_exists() {
  command -v "$1" >/dev/null 2>&1
}

if ! command_exists node; then
  printf 'error: node is required\n' >&2
  exit 1
fi

if ! command_exists cargo; then
  printf 'error: cargo is required to build Patterm\n' >&2
  exit 1
fi

cd "$SCRIPT_DIR"

# The web client the server hands to browsers. An earlier build may be Vue's.
rm -rf dist/renderer
RUNE_WEB_OUT="$SCRIPT_DIR/dist/renderer" RUNE_SKIP_SIZES=1 bash ui/scripts/build-web.sh

CARGO_ARGS=(build --locked -p patterm-server -p patterm-host -p patterm-mcp-shim -p patterm-sandbox)
if ! $DEBUG; then
  CARGO_ARGS+=(--release)
fi
cargo "${CARGO_ARGS[@]}"

# The desktop app is native Rune, from its own workspace.
UI_ARGS=(build --locked --manifest-path ui/Cargo.toml -p patterm-ui --bin patterm-ui)
if ! $DEBUG; then
  UI_ARGS+=(--release)
fi
cargo "${UI_ARGS[@]}"

if $DEBUG; then
  printf 'Debug build complete.\n'
else
  printf 'Production build complete.\n'
fi
