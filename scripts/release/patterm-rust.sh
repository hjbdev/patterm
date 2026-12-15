#!/usr/bin/env bash
# Launcher for a packaged Rust Patterm release: opens the native desktop app,
# or starts the background service with --headless. The service unit is
# rendered by install-rust.sh through `patterm-server install-service`.
set -euo pipefail

APP_DIR="$(dirname "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")")"
DESKTOP_BIN="$APP_DIR/target/release/patterm-ui"

case "${1:-}" in
  --headless)
    shift
    if (( $# )); then
      printf 'Usage: patterm --headless\n' >&2
      exit 1
    fi
    command -v systemctl >/dev/null 2>&1 || { printf 'error: --headless needs systemctl\n' >&2; exit 1; }
    if ! systemctl --user cat patterm.service >/dev/null 2>&1; then
      printf 'error: the Patterm service is not installed; run the release installer first\n' >&2
      exit 1
    fi
    systemctl --user start patterm.service
    printf 'Patterm background service started.\nStatus: systemctl --user status patterm.service\nLogs: journalctl --user -u patterm.service -f\nStop the web service: systemctl --user stop patterm.service\nUse Quit in Patterm to stop all agents and terminals.\n'
    exit 0
    ;;
  --version|-V)
    version="$(sed -n 's/^version=//p' "$APP_DIR/BUILD" 2>/dev/null || true)"
    printf '%s\n' "${version:-unknown}"
    exit 0
    ;;
  --help|-h)
    printf 'Usage: patterm [--headless] [--version]\n\nWithout options, opens the desktop app.\n--headless        Start the background user service without opening a window.\n--version         Print the installed version.\n'
    exit 0
    ;;
esac

[[ -x "$DESKTOP_BIN" ]] || { printf 'error: %s is missing\n' "$DESKTOP_BIN" >&2; exit 1; }
exec "$DESKTOP_BIN" "$@"
