#!/usr/bin/env bash
set -euo pipefail

APP_ID="patterm-desktop"
APP_NAME="Patterm"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
INSTALL_ROOT="$DATA_HOME/$APP_ID"
ENV_DIR="$CONFIG_HOME/patterm"
ENV_FILE="$ENV_DIR/patterm.env"
UNIT_DIR="$CONFIG_HOME/systemd/user"
BIN_DIR="$HOME/.local/bin"
APPLICATIONS_DIR="$DATA_HOME/applications"
LAUNCHER="$BIN_DIR/patterm"
DESKTOP_FILE="$APPLICATIONS_DIR/patterm.desktop"

UPDATE=false
DEBUG=false
MIGRATE=false
SECRETS_KEY=""
RESERVE_GIB=""

usage() {
  printf 'Usage: install.sh [--update] [--debug] [--migrate [--secrets-key FILE] [--reserve-gib N]]\n' >&2
}
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

while (( $# )); do
  case "$1" in
    --update) UPDATE=true; shift ;;
    --debug) DEBUG=true; shift ;;
    --migrate) MIGRATE=true; shift ;;
    --secrets-key) SECRETS_KEY="${2:-}"; [[ -n "$SECRETS_KEY" ]] || { usage; exit 1; }; shift 2 ;;
    --reserve-gib) RESERVE_GIB="${2:-}"; [[ "$RESERVE_GIB" =~ ^[0-9]+$ ]] || fail '--reserve-gib must be a non-negative integer'; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage; exit 1 ;;
  esac
done

if [[ -n "$SECRETS_KEY$RESERVE_GIB" ]] && ! $MIGRATE; then
  fail '--secrets-key and --reserve-gib require --migrate'
fi
if [[ -n "$SECRETS_KEY" && ! -f "$SECRETS_KEY" ]]; then
  fail "--secrets-key file does not exist: $SECRETS_KEY"
fi

PROFILE=release
if $DEBUG; then PROFILE=debug; fi

if [[ "$(uname -s)" != "Linux" ]]; then
  fail 'install.sh currently supports Linux only'
fi

if ($UPDATE || $MIGRATE) && ! command -v curl >/dev/null 2>&1; then
  fail '--update and --migrate need curl to check that the updated service answers /health'
fi

if ! $UPDATE && ! $MIGRATE && command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet patterm.service; then
  fail 'use ./update.sh to update the running background service'
fi

# The environment file escapes \ " $ and ` with a backslash.
env_file_value() {
  [[ -f "$ENV_FILE" ]] || return 0
  sed -n "s/^$1=\"\(.*\)\"$/\1/p" "$ENV_FILE" 2>/dev/null | tail -n 1 | sed 's/\\\(.\)/\1/g'
}

PORT="$(env_file_value PATTERM_PORT)"
ORIGIN="$(env_file_value PATTERM_PUBLIC_ORIGIN)"
DATA_DIR="$(env_file_value PATTERM_DATA_DIR)"
DATA_DIR="${DATA_DIR:-${PATTERM_DATA_DIR:-$HOME/.local/share/patterm-server}}"

INSTALLED_IS_RUST=false
[[ -x "$INSTALL_ROOT/target/release/patterm-server" ]] && INSTALLED_IS_RUST=true
HAS_TS_INSTALL=false
[[ -f "$INSTALL_ROOT/dist/server/server/main.js" && $INSTALLED_IS_RUST == false ]] && HAS_TS_INSTALL=true
HAS_TS_UNIT=false
if [[ -f "$UNIT_DIR/patterm.service" ]] && ! grep -q 'target/release/patterm-server' "$UNIT_DIR/patterm.service"; then
  HAS_TS_UNIT=true
fi
# The desktop app up to 0.6 kept its own data. It is used where it is, because
# its database holds absolute paths into that directory.
DESKTOP_DATA="${PATTERM_APP_DATA_PATH:-${XDG_CONFIG_HOME:-$HOME/.config}/patterm-desktop}"
if ! $INSTALLED_IS_RUST && [[ -z "${PATTERM_DATA_DIR:-}" && ! -f "$DATA_DIR/app.db" && -f "$DESKTOP_DATA/app.db" ]]; then
  DATA_DIR="$DESKTOP_DATA"
fi
HAS_TS_DATA=false
if [[ -f "$DATA_DIR/app.db" && $INSTALLED_IS_RUST == false && ! -f "$DATA_DIR/.patterm-rust" ]]; then
  HAS_TS_DATA=true
fi

if ! $MIGRATE; then
  if $HAS_TS_INSTALL || $HAS_TS_UNIT || $HAS_TS_DATA; then
    fail "an existing TypeScript Patterm install or data directory ($DATA_DIR) was found; rerun with --migrate to convert and switch to the Rust server"
  fi
else
  if ! $HAS_TS_INSTALL && ! $HAS_TS_UNIT && ! $HAS_TS_DATA; then
    if $INSTALLED_IS_RUST; then
      fail 'this install is already on the Rust server; rerun without --migrate'
    fi
    fail 'no existing TypeScript Patterm install or data was found to migrate; rerun without --migrate'
  fi
fi

# Build and stage before the service stops. A failed build leaves it untouched.
if $DEBUG; then "$SCRIPT_DIR/build.sh" --debug; else "$SCRIPT_DIR/build.sh"; fi

for binary in patterm-server patterm-host patterm-mcp patterm-ws-daemon patterm-sandbox-mcp; do
  if [[ ! -x "$SCRIPT_DIR/target/$PROFILE/$binary" ]]; then
    fail "target/$PROFILE/$binary was not built"
  fi
done
if [[ ! -x "$SCRIPT_DIR/ui/target/$PROFILE/patterm-ui" ]]; then
  fail "ui/target/$PROFILE/patterm-ui was not built"
fi
if [[ ! -f "$SCRIPT_DIR/dist/renderer/app_bg.wasm" ]]; then
  fail 'web client build not found in dist/renderer'
fi
if [[ ! -f "$SCRIPT_DIR/scripts/release/patterm-rust.sh" ]]; then
  fail 'launcher script not found at scripts/release/patterm-rust.sh'
fi

mkdir -p "$(dirname "$INSTALL_ROOT")" "$BIN_DIR" "$APPLICATIONS_DIR"
STAGING_ROOT="$(mktemp -d "${INSTALL_ROOT}.staging.XXXXXX")"
PREVIOUS_ROOT="${STAGING_ROOT}.previous"
# One earlier build is kept for a manual rollback with a matching database backup.
KEPT_ROOT="${INSTALL_ROOT}.previous"
IMPORT_STAGE=""
DATA_MIGRATED=false
SERVICE_STOPPED=false
APP_STARTED=false
WAS_ACTIVE=false
SERVICE_BACKUP=""

render_service_into() {
  local server_bin="$1" out_dir="$2"
  local -a args=(--output-dir "$out_dir" --app-root "$INSTALL_ROOT" --data-dir "$DATA_DIR")
  [[ -z "$PORT" ]] || args+=(--port "$PORT")
  [[ -z "$ORIGIN" ]] || args+=(--public-origin "$ORIGIN")
  mkdir -p "$out_dir"
  "$server_bin" install-service "${args[@]}" >/dev/null
  [[ -f "$out_dir/patterm.env" && -f "$out_dir/patterm.service" ]] \
    || fail 'install-service did not render patterm.service and patterm.env'
}

cleanup() {
  local status=$?
  trap - EXIT
  if (( status != 0 )); then
    if $DATA_MIGRATED; then
      if ! $APP_STARTED; then
        printf 'error: installation failed after migrating %s. Do not start the old TypeScript server against it; restore the untouched .ts-backup-* directory beside %s if you need to roll back.\n' "$DATA_DIR" "$DATA_DIR" >&2
      fi
    elif ! $APP_STARTED; then
      if [[ -d "$PREVIOUS_ROOT" ]]; then
        rm -rf "$INSTALL_ROOT"
        mv "$PREVIOUS_ROOT" "$INSTALL_ROOT"
      fi
      if [[ -n "$SERVICE_BACKUP" && -d "$SERVICE_BACKUP" ]]; then
        [[ ! -f "$SERVICE_BACKUP/patterm.env" ]] || cp -p "$SERVICE_BACKUP/patterm.env" "$ENV_FILE"
        [[ ! -f "$SERVICE_BACKUP/patterm.service" ]] || cp -p "$SERVICE_BACKUP/patterm.service" "$UNIT_DIR/patterm.service"
        systemctl --user daemon-reload >/dev/null 2>&1 || true
      fi
      if $SERVICE_STOPPED && $WAS_ACTIVE; then
        systemctl --user start patterm.service || true
      fi
    fi
  fi
  rm -rf "$STAGING_ROOT" ${SERVICE_BACKUP:+"$SERVICE_BACKUP"}
  if ! $DATA_MIGRATED && [[ -n "$IMPORT_STAGE" ]]; then
    rm -rf "$IMPORT_STAGE" "${IMPORT_STAGE}.partial"
  fi
  if [[ -d "$PREVIOUS_ROOT" ]]; then
    printf 'Previous application retained at %s. Do not run it against migrated databases.\n' "$PREVIOUS_ROOT"
  fi
  if (( status != 0 )) && $APP_STARTED; then
    local rollback_root="$KEPT_ROOT"
    # A failed start exits before the replaced build moves to KEPT_ROOT.
    [[ -d "$PREVIOUS_ROOT" ]] && rollback_root="$PREVIOUS_ROOT"
    printf 'The updated service did not become healthy. Check: journalctl --user -u patterm.service -n 100\n' >&2
    if $DATA_MIGRATED; then
      printf 'The migrated Rust data in %s is kept. To roll back, stop patterm.service, restore the .ts-backup-* directory beside %s, and restore %s/patterm.service.ts-backup and %s/patterm.env.ts-backup.\n' "$DATA_DIR" "$DATA_DIR" "$UNIT_DIR" "$ENV_DIR" >&2
    else
      printf 'To roll back, follow "Upgrade and rollback" in README.md with %s and the newest backups/pre-migration-* directory.\n' "$rollback_root" >&2
    fi
  fi
  exit "$status"
}
trap cleanup EXIT

mkdir -p "$STAGING_ROOT/dist" "$STAGING_ROOT/scripts" "$STAGING_ROOT/target/release"
cp -a "$SCRIPT_DIR/dist/renderer" "$STAGING_ROOT/dist/renderer"
cp "$SCRIPT_DIR/LICENSE" "$SCRIPT_DIR/THIRD_PARTY_NOTICES.md" "$STAGING_ROOT/"
{
  printf 'version=%s\n' "$(node -p 'require(process.argv[1]).version' "$SCRIPT_DIR/package.json" 2>/dev/null || echo unknown)"
  printf 'commit=%s\n' "$(git -C "$SCRIPT_DIR" rev-parse HEAD 2>/dev/null || echo unknown)"
  printf 'profile=%s\n' "$PROFILE"
  if [[ -n "$(git -C "$SCRIPT_DIR" status --porcelain 2>/dev/null)" ]]; then printf 'dirty=true\n'; fi
  printf 'built_at=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$STAGING_ROOT/BUILD"

for binary in patterm-server patterm-host patterm-mcp patterm-ws-daemon patterm-sandbox-mcp; do
  install -m 0755 "$SCRIPT_DIR/target/$PROFILE/$binary" "$STAGING_ROOT/target/release/$binary"
done
install -m 0755 "$SCRIPT_DIR/ui/target/$PROFILE/patterm-ui" "$STAGING_ROOT/target/release/patterm-ui"
install -m 0755 "$SCRIPT_DIR/scripts/release/patterm-rust.sh" "$STAGING_ROOT/scripts/patterm.sh"

# Validate service rendering before stopping anything live.
render_service_into "$STAGING_ROOT/target/release/patterm-server" "$STAGING_ROOT/service-preview"
rm -rf "$STAGING_ROOT/service-preview"

if $UPDATE || $MIGRATE; then
  SERVICE_BACKUP="$(mktemp -d)"
  [[ ! -f "$ENV_FILE" ]] || cp -p "$ENV_FILE" "$SERVICE_BACKUP/patterm.env"
  [[ ! -f "$UNIT_DIR/patterm.service" ]] || cp -p "$UNIT_DIR/patterm.service" "$SERVICE_BACKUP/patterm.service"
  if $MIGRATE; then
    mkdir -p "$ENV_DIR" "$UNIT_DIR"
    [[ ! -f "$ENV_FILE" ]] || install -m 0600 "$ENV_FILE" "$ENV_DIR/patterm.env.ts-backup"
    [[ ! -f "$UNIT_DIR/patterm.service" ]] || install -m 0644 "$UNIT_DIR/patterm.service" "$UNIT_DIR/patterm.service.ts-backup"
  fi
  if command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet patterm.service; then
    WAS_ACTIVE=true
    systemctl --user stop patterm.service
    SERVICE_STOPPED=true
  fi
fi

if $MIGRATE && $HAS_TS_DATA; then
  IMPORT_SOURCE="$(realpath -e -- "$DATA_DIR")"
  IMPORT_STAGE="${IMPORT_SOURCE}.rust-migrate.$$"
  declare -a IMPORT_ARGS=(import "$IMPORT_SOURCE" "$IMPORT_STAGE" --cutover --ts-stopped --swap)
  [[ -z "$RESERVE_GIB" ]] || IMPORT_ARGS+=(--reserve-gib "$RESERVE_GIB")
  [[ -z "$SECRETS_KEY" ]] || IMPORT_ARGS+=(--secrets-key "$SECRETS_KEY")
  printf 'Migrating TypeScript data in %s (this may take several minutes for large histories)...\n' "$DATA_DIR"
  PATTERM_DATA_DIR="$IMPORT_SOURCE" "$STAGING_ROOT/target/release/patterm-server" "${IMPORT_ARGS[@]}" \
    || fail 'data migration failed; the existing TypeScript data and service were not replaced'
  DATA_MIGRATED=true
fi

if [[ -e "$INSTALL_ROOT" ]]; then mv "$INSTALL_ROOT" "$PREVIOUS_ROOT"; fi
mv "$STAGING_ROOT" "$INSTALL_ROOT"

if [[ ! -f "$DATA_DIR/.patterm-rust" ]]; then
  (umask 077; mkdir -p "$DATA_DIR"; printf 'rust-release\n' > "$DATA_DIR/.patterm-rust")
fi

mkdir -p "$ENV_DIR" "$UNIT_DIR"
render_service_into "$INSTALL_ROOT/target/release/patterm-server" "$ENV_DIR"
install -m 0644 "$ENV_DIR/patterm.service" "$UNIT_DIR/patterm.service"
rm -f "$ENV_DIR/patterm.service"
if command -v systemctl >/dev/null 2>&1; then
  systemctl --user daemon-reload >/dev/null 2>&1 || true
fi

# Rename over the launcher and desktop entry instead of writing through
# whatever they linked to before.
ln -sfn "$INSTALL_ROOT/scripts/patterm.sh" "$LAUNCHER.new"
mv -T "$LAUNCHER.new" "$LAUNCHER"
rm -f "$BIN_DIR/patterm-desktop" "$APPLICATIONS_DIR/patterm-desktop.desktop"

rm -f "$DESKTOP_FILE.new"
cat > "$DESKTOP_FILE.new" <<EOF
[Desktop Entry]
Name=$APP_NAME
Comment=Project agent workbench
Exec=$LAUNCHER
Type=Application
Terminal=false
Categories=Development;Utility;
StartupWMClass=patterm
EOF
chmod 0644 "$DESKTOP_FILE.new"
mv -T "$DESKTOP_FILE.new" "$DESKTOP_FILE"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPLICATIONS_DIR" >/dev/null 2>&1 || true
fi

SHOULD_START=false
if $UPDATE || { $MIGRATE && $WAS_ACTIVE; }; then
  SHOULD_START=true
fi

if $SHOULD_START; then
  # A start can migrate databases, so never automatically restore the older app.
  APP_STARTED=true
  systemctl --user start patterm.service
fi
if [[ -d "$PREVIOUS_ROOT" ]]; then
  rm -rf "$KEPT_ROOT"
  mv "$PREVIOUS_ROOT" "$KEPT_ROOT"
fi
if $SHOULD_START; then
  # The unit starts before migrations run. Report success only once it serves.
  CHECK_PORT="$(env_file_value PATTERM_PORT)"
  HEALTH_URL="http://127.0.0.1:${CHECK_PORT:-8787}/health"
  for (( waited = 0; ; waited += 2 )); do
    if curl --fail --silent --max-time 2 --output /dev/null "$HEALTH_URL"; then break; fi
    if (( waited >= 600 )) || systemctl --user is-failed --quiet patterm.service; then
      printf 'error: patterm.service is not healthy at %s\n' "$HEALTH_URL" >&2
      exit 1
    fi
    sleep 2
  done
fi

printf '%s (%s) installed in %s.\n' "$APP_NAME" "$PROFILE" "$INSTALL_ROOT"
if $DATA_MIGRATED; then
  printf 'Your untouched TypeScript data backup is saved as %s.ts-backup-* — remove it once you have verified the Rust install.\n' "$DATA_DIR"
fi
