#!/usr/bin/env bash
# Installs or updates a Patterm Rust Linux release.
#
# The release workflow fills in the repository and signing key. A first
# install authenticates the signed manifest with the system minisign (or an
# installed Rust verifier), unpacks into $PATTERM_HOME/versions/<version>,
# points $PATTERM_HOME/current at it, and renders the service with the new
# `patterm-server install-service`. An update or in-app install verifies the
# exact package bytes with the installed `patterm-server verify-release`
# before stopping patterm.service. Terminal and agent hosts are independent
# transient units, so they keep running across the switch. The live install
# is the one patterm.service runs: a Rust build outside $PATTERM_HOME, such
# as one from ./install.sh, moves into it with --update and is left in place.
#
# Usage: install-rust.sh [--version VERSION] [--update] [--migrate]
#                        [--secrets-key FILE] [--reserve-gib N]
#        install-rust.sh --version VERSION --update --package FILE
#                        --sha256 SHA256 --manifest FILE --signature FILE
set -euo pipefail

REPO="@PATTERM_REPO@"
# The release workflow fills in the key from scripts/release/minisign.pub.
PUBLIC_KEY="@MINISIGN_PUBLIC_KEY@"
PATTERM_HOME="${PATTERM_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/patterm}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN_DIR="$HOME/.local/bin"
APPLICATIONS_DIR="$DATA_HOME/applications"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
ENV_DIR="$CONFIG_HOME/patterm"
UNIT_DIR="$CONFIG_HOME/systemd/user"
CURRENT="$PATTERM_HOME/current"
HEALTH_TIMEOUT=600

usage() {
  printf 'Usage: install-rust.sh [--version VERSION] [--update] [--migrate [--secrets-key FILE] [--reserve-gib N]]\n\n--version      Install this version, such as 1.2.0, instead of the latest stable release.\n--update       Replace the running Rust service and restart it, including a Rust build installed from a checkout.\n--migrate      Migrate an existing TypeScript install and data directory to the Rust release.\n--secrets-key  Plain secrets.key exported from an Electron desktop install (with --migrate).\n--reserve-gib  Free disk reserve in GiB kept during data migration (with --migrate).\n' >&2
}

fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
require() { command -v "$1" >/dev/null 2>&1 || fail "$1 is required"; }

manifest_value() {
  local file="$1"
  sed -n "s/^ *\"$2\": *\"\{0,1\}\([^\",]*\)\"\{0,1\},\{0,1\}\$/\1/p" "$file" | head -n 1
}

# Semantic version precedence (semver.org, item 11): compare MAJOR.MINOR.PATCH
# numerically, then a pre-release sorts before its release, and pre-release
# identifiers compare numerically, numbers before words, words in ASCII order.
identifiers_lt() {
  local LC_ALL=C x y i
  local -a a b
  IFS=. read -ra a <<< "$1"
  IFS=. read -ra b <<< "$2"
  for (( i = 0; i < ${#a[@]} && i < ${#b[@]}; i++ )); do
    x="${a[i]}" y="${b[i]}"
    [[ "$x" != "$y" ]] || continue
    if [[ "$x" =~ ^[0-9]+$ && "$y" =~ ^[0-9]+$ ]]; then (( 10#$x < 10#$y )); return
    elif [[ "$x" =~ ^[0-9]+$ ]]; then return 0
    elif [[ "$y" =~ ^[0-9]+$ ]]; then return 1
    else [[ "$x" < "$y" ]]; return
    fi
  done
  (( ${#a[@]} < ${#b[@]} ))
}

version_lt() {
  local a_core="${1%%-*}" b_core="${2%%-*}" a_pre="" b_pre=""
  [[ "$1" == *-* ]] && a_pre="${1#*-}"
  [[ "$2" == *-* ]] && b_pre="${2#*-}"
  if [[ "$a_core" != "$b_core" ]]; then identifiers_lt "$a_core" "$b_core"
  elif [[ -z "$a_pre" ]]; then return 1
  elif [[ -z "$b_pre" ]]; then return 0
  else identifiers_lt "$a_pre" "$b_pre"
  fi
}

# The environment file is written by install-service with \ " $ and ` escaped.
env_file_value() {
  [[ -f "$ENV_DIR/patterm.env" ]] || return 0
  sed -n "s/^$1=\"\(.*\)\"$/\1/p" "$ENV_DIR/patterm.env" 2>/dev/null | tail -n 1 | sed 's/\\\(.\)/\1/g'
}

# Directives of the installed unit, unescaped as install-service escapes them.
# ExecStart's first token is the program; a quoted one escapes \ and ".
unit_directive() {
  [[ -f "$UNIT_DIR/patterm.service" ]] || return 0
  sed -n "s/^$1=//p" "$UNIT_DIR/patterm.service" | tail -n 1
}
unit_server() {
  local value
  value="$(unit_directive ExecStart)"
  value="$(printf '%s' "$value" | sed -E 's/^[-@:+!]+//')"
  if [[ "$value" == \"* ]]; then
    value="$(printf '%s' "$value" | sed -E 's/^"((\\.|[^"\\])*)".*$/\1/; s/\\(.)/\1/g')"
  else
    value="${value%%[[:space:]]*}"
  fi
  printf '%s' "${value//%%/%}"
}
unit_environment_file() {
  local value
  value="$(unit_directive EnvironmentFile)"
  value="$(printf '%s' "${value#-}" | sed -E 's/\\(.)/\1/g')"
  printf '%s' "${value//%%/%}"
}

same_path() {
  [[ "$1" == "$2" ]] && return 0
  local a b
  a="$(realpath -e -- "$1" 2>/dev/null)" && b="$(realpath -e -- "$2" 2>/dev/null)" && [[ "$a" == "$b" ]]
}

# One variable from a running process's environment, empty when unset.
process_env() {
  tr '\0' '\n' < "/proc/$1/environ" 2>/dev/null | sed -n "s/^$2=//p" | tail -n 1
}

# Whether any of this user's processes runs from, works in, or names the
# directory, such as an Integrated host the previous server started. /proc
# reports resolved paths, so compare both spellings, and count the directory
# as in use whenever that can't be checked.
in_use() {
  local real proc link argument path
  real="$(realpath -e -- "$1" 2>/dev/null)" && [[ -r /proc/self/cmdline ]] || return 0
  for proc in /proc/[0-9]*; do
    [[ -O "$proc" ]] || continue
    for link in exe cwd; do
      link="$(readlink "$proc/$link" 2>/dev/null)" || continue
      for path in "$1" "$real"; do
        [[ "$link" == "$path" || "$link" == "$path/"* ]] && return 0
      done
    done
    while IFS= read -r -d '' argument; do
      for path in "$1" "$real"; do
        [[ "$argument" == "$path" || "$argument" == "$path/"* ]] && return 0
      done
    done 2>/dev/null < "$proc/cmdline"
  done
  return 1
}

# An earlier installer could start empty beside the old desktop app's data. The
# two can't be merged and only one can be in use, so the user makes the switch.
desktop_data_steps() {
  local source setting options="" env_file="$ENV_DIR/patterm.env"
  source="$(realpath -e -- "$DESKTOP_DATA")"
  # Escaped once for patterm.env, then for sed's replacement.
  setting="$(printf '%s' "$source" | sed 's/[\\"$`]/\\&/g; s/[\\&|]/\\&/g')"
  [[ -z "$RESERVE_GIB" ]] || options+=" --reserve-gib $RESERVE_GIB"
  [[ -z "$SECRETS_KEY" ]] || options+=" --secrets-key $(printf '%q' "$(realpath -e -- "$SECRETS_KEY")")"
  printf 'error: this install is already on a Rust release, with its data in %s. Nothing was changed.\n' "$DATA_DIR"
  printf "The old desktop app's projects and conversations are still in %s. Patterm can use one or the other, not both together.\n" "$source"
  printf 'To switch to the old ones, quit Patterm, then run:\n'
  printf '  systemctl --user stop patterm.service &&\n'
  printf '  PATTERM_DATA_DIR=%q %q import %q %q --cutover --ts-stopped --swap%s &&\n' \
    "$source" "$CURRENT/target/release/patterm-server" "$source" "$source.rust-migrate.$$" "$options"
  printf '  touch %q &&\n' "$source/.patterm-rust"
  printf "  sed -i 's|^PATTERM_DATA_DIR=.*|PATTERM_DATA_DIR=\"%s\"|' %q\n" "${setting//\'/\'\\\'\'}" "$env_file"
  printf '  systemctl --user start patterm.service\n'
  printf 'After switching, set your password again. Leave the Tailscale choice in Settings alone, as it doesn’t work with this folder. Set up Tailscale Serve yourself, as the README describes.\n'
  printf 'If the import fails, Patterm starts again with the data it has now.\n'
  printf 'The import keeps an untouched copy in %s.ts-backup-*. To switch back, quit Patterm, set PATTERM_DATA_DIR in %s to %s again and start patterm.service.\n' "$source" "$env_file" "$DATA_DIR"
}

VERSION="" UPDATE=false MIGRATE=false SECRETS_KEY="" RESERVE_GIB=""
PACKAGE="" SHA256="" MANIFEST="" SIGNATURE=""
while (( $# )); do
  case "$1" in
    --version) VERSION="${2:-}"; VERSION="${VERSION#v}"; [[ -n "$VERSION" ]] || { usage; exit 1; }; shift 2 ;;
    --update) UPDATE=true; shift ;;
    --migrate) MIGRATE=true; shift ;;
    --secrets-key) SECRETS_KEY="${2:-}"; [[ -n "$SECRETS_KEY" ]] || { usage; exit 1; }; shift 2 ;;
    --reserve-gib) RESERVE_GIB="${2:-}"; [[ "$RESERVE_GIB" =~ ^[0-9]+$ ]] || fail '--reserve-gib must be a non-negative integer'; shift 2 ;;
    --package) PACKAGE="${2:-}"; shift 2 ;;
    --sha256) SHA256="${2:-}"; shift 2 ;;
    --manifest) MANIFEST="${2:-}"; shift 2 ;;
    --signature) SIGNATURE="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage; exit 1 ;;
  esac
done

IN_APP=false
if [[ -n "$PACKAGE$SHA256$MANIFEST$SIGNATURE" ]]; then
  IN_APP=true
  [[ -n "$PACKAGE" && -n "$SHA256" && -n "$MANIFEST" && -n "$SIGNATURE" && -n "$VERSION" ]] \
    || fail 'an in-app install needs --version, --package, --sha256, --manifest and --signature'
fi
if $MIGRATE && $IN_APP; then
  fail '--migrate cannot be combined with an in-app package update'
fi
if [[ -n "$SECRETS_KEY$RESERVE_GIB" ]] && ! $MIGRATE; then
  fail '--secrets-key and --reserve-gib require --migrate'
fi
if [[ -n "$SECRETS_KEY" && ! -f "$SECRETS_KEY" ]]; then
  fail "--secrets-key file does not exist: $SECRETS_KEY"
fi
[[ "$PUBLIC_KEY" != @* ]] || fail 'run the install-rust.sh attached to a release'
[[ "$REPO" != @* || -n "${PATTERM_RELEASE_URL:-}" ]] \
  || fail 'run the install-rust.sh attached to a release, or set PATTERM_RELEASE_URL'

[[ "$(uname -s)" == Linux ]] || fail 'Patterm releases support Linux only'
case "$(uname -m)" in
  x86_64|amd64) ARCH=x64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  *) fail "no Patterm release for $(uname -m)" ;;
esac
for command in tar gzip sha256sum flock curl; do require "$command"; done

# Both Rust and TypeScript releases have a current link. Check before creating the lock.
if [[ ! -L "$CURRENT" || ! -d "$CURRENT" ]]; then
  for path in "$PATTERM_HOME"/{versions,previous}; do
    if [[ -e "$path" || -L "$path" ]]; then
      fail "$path already exists. If it’s all from an interrupted Patterm install, delete it and try again. Otherwise choose a different PATTERM_HOME."
    fi
  done
fi

mkdir -p "$PATTERM_HOME"
exec 9> "$PATTERM_HOME/.install.lock"
flock -n 9 || fail 'another Patterm installer is running; retry when it finishes'

SERVICE_ACTIVE=false
if command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet patterm.service; then
  SERVICE_ACTIVE=true
fi
if $SERVICE_ACTIVE && ! $UPDATE && ! $MIGRATE; then
  fail 'the background service is running; rerun with --update (or --migrate from TypeScript) to replace and restart it'
fi
if $IN_APP && ! $SERVICE_ACTIVE; then
  fail 'an in-app update needs the patterm service running'
fi

PORT="$(env_file_value PATTERM_PORT)"
ORIGIN="$(env_file_value PATTERM_PUBLIC_ORIGIN)"
DATA_DIR="$(env_file_value PATTERM_DATA_DIR)"
DATA_DIR="${DATA_DIR:-${PATTERM_DATA_DIR:-$HOME/.local/share/patterm-server}}"
DESKTOP_DATA="${PATTERM_APP_DATA_PATH:-$CONFIG_HOME/patterm-desktop}"
SERVICE_HOME="$(env_file_value HOME)"
SERVICE_SHELL="$(env_file_value SHELL)"
SERVICE_PATH="$(env_file_value PATH)"

# Stopping the service would kill an installer started from inside it.
if $SERVICE_ACTIVE && grep -q '/patterm\.service$' /proc/self/cgroup 2>/dev/null; then
  fail 'this installer is running inside patterm.service, which it has to stop; run it from a terminal outside Patterm, such as an SSH session'
fi

# A Rust release replaces only a Rust install and Rust data unless --migrate
# is passed to run the verified M8 cutover exchange before switching units.
# The service unit names the install that is live: $CURRENT and the data
# marker can be stale, so they never outweigh it.
CURRENT_IS_RUST=false
[[ -x "$CURRENT/target/release/patterm-server" ]] && CURRENT_IS_RUST=true
UNIT_FILE="$UNIT_DIR/patterm.service"
HAS_TS_UNIT=false
SOURCE_ROOT=""
if [[ -f "$UNIT_FILE" ]]; then
  UNIT_SERVER="$(unit_server)"
  if [[ "$UNIT_SERVER" == /*/target/release/patterm-server ]]; then
    UNIT_ROOT="${UNIT_SERVER%/target/release/patterm-server}"
    same_path "$UNIT_ROOT" "$CURRENT" || SOURCE_ROOT="$UNIT_ROOT"
  else
    HAS_TS_UNIT=true
  fi
fi
ADOPTING=false
[[ -n "$SOURCE_ROOT" ]] && ADOPTING=true
# The desktop app up to 0.6 kept its own data. It is used where it is, because
# its database holds absolute paths into that directory.
if ! $CURRENT_IS_RUST && ! $ADOPTING && [[ -z "${PATTERM_DATA_DIR:-}" && ! -f "$DATA_DIR/app.db" && -f "$DESKTOP_DATA/app.db" ]]; then
  DATA_DIR="$DESKTOP_DATA"
fi
HAS_TS_INSTALL=false
[[ -e "$CURRENT" && $CURRENT_IS_RUST == false ]] && ! $ADOPTING && HAS_TS_INSTALL=true
HAS_TS_DATA=false
if [[ -f "$DATA_DIR/app.db" && $CURRENT_IS_RUST == false && ! -f "$DATA_DIR/.patterm-rust" ]] && ! $ADOPTING; then
  HAS_TS_DATA=true
fi

# A Rust install outside the release layout, such as one built by
# ./install.sh, moves into $PATTERM_HOME/versions. Its directory, data and
# settings stay; anything that leaves doubt about which server or data
# directory is live stops the install before it changes anything.
if $ADOPTING; then
  [[ -x "$SOURCE_ROOT/target/release/patterm-server" ]] \
    || fail "patterm.service runs $SOURCE_ROOT/target/release/patterm-server, which is missing; repair or remove that unit before installing"
  if $MIGRATE; then
    fail "patterm.service already runs a Rust server from $SOURCE_ROOT, so its data is not TypeScript data; rerun with --update instead of --migrate"
  fi
  if $CURRENT_IS_RUST; then
    fail "patterm.service runs $SOURCE_ROOT, but $CURRENT names another Rust release; point the unit at one of them before installing"
  fi
  if [[ -e "$CURRENT" && ! -L "$CURRENT" ]]; then
    fail "$CURRENT is not a symlink; move it aside before installing"
  fi
  case "$(realpath -m -- "$SOURCE_ROOT")/" in
    "$(realpath -m -- "$PATTERM_HOME")/"*) fail "patterm.service runs $SOURCE_ROOT, which $CURRENT does not name; point $CURRENT at it or reinstall that release before updating" ;;
  esac
  $UPDATE || fail "patterm.service runs a Rust install outside the release layout, in $SOURCE_ROOT; rerun with --update to move it to $PATTERM_HOME (that directory and your data are kept)"
  [[ ! -e "$UNIT_DIR/patterm.service.d" ]] \
    || fail "$UNIT_DIR/patterm.service.d may change what the service runs; remove or merge it before updating"
  UNIT_ENV_FILE="$(unit_environment_file)"
  same_path "$UNIT_ENV_FILE" "$ENV_DIR/patterm.env" \
    || fail "patterm.service reads its settings from ${UNIT_ENV_FILE:-nowhere}, not $ENV_DIR/patterm.env, so the installer cannot tell which data directory it uses"
  LIVE_PID=""
  if $SERVICE_ACTIVE; then
    LIVE_PID="$(systemctl --user show patterm.service -p MainPID --value 2>/dev/null || true)"
    [[ "$LIVE_PID" =~ ^[1-9][0-9]*$ && -r "/proc/$LIVE_PID/environ" ]] \
      || fail 'cannot identify the running patterm.service process; stop or restart it before updating'
    [[ "$(readlink "/proc/$LIVE_PID/exe" 2>/dev/null)" == "$(realpath -e -- "$SOURCE_ROOT/target/release/patterm-server")" ]] \
      || fail "the running patterm.service is not $SOURCE_ROOT/target/release/patterm-server; restart it (systemctl --user daemon-reload && systemctl --user restart patterm.service) before updating"
    LIVE_DATA="$(process_env "$LIVE_PID" PATTERM_DATA_DIR)"
    same_path "${LIVE_DATA:-$HOME/.local/share/patterm-server}" "$DATA_DIR" \
      || fail "the running service uses ${LIVE_DATA:-the default data directory}, but $ENV_DIR/patterm.env names $DATA_DIR; restart the service so they agree before updating"
    LIVE_PORT="$(process_env "$LIVE_PID" PATTERM_PORT)"
    [[ "${LIVE_PORT:-8787}" == "${PORT:-8787}" ]] \
      || fail "the running service listens on ${LIVE_PORT:-8787}, but $ENV_DIR/patterm.env names ${PORT:-8787}; restart the service so they agree before updating"
  fi
  if [[ -f "$DATA_DIR/app.db" && ! -f "$DATA_DIR/.patterm-rust" ]]; then
    # A Rust server refuses a TypeScript database, so one that has this exact
    # app.db open is proof enough. Nothing else counts.
    DB_OPEN=false
    if [[ -n "$LIVE_PID" ]]; then
      DB_REAL="$(realpath -e -- "$DATA_DIR/app.db")"
      for fd in "/proc/$LIVE_PID/fd/"*; do
        [[ "$(readlink "$fd" 2>/dev/null)" == "$DB_REAL" ]] && { DB_OPEN=true; break; }
      done
    fi
    $DB_OPEN || fail "$DATA_DIR has no .patterm-rust marker and the running Rust server does not have its app.db open, so the installer cannot confirm it is Rust data; start patterm.service from $SOURCE_ROOT and rerun"
  fi
fi

if ! $MIGRATE; then
  if $HAS_TS_INSTALL; then
    fail "an existing TypeScript Patterm install was found in $PATTERM_HOME; rerun with --migrate (or run the documented M8 data exchange) before installing the Rust release"
  fi
  if $HAS_TS_UNIT; then
    fail "the existing patterm.service unit is not a Rust release; rerun with --migrate (or run the documented M8 data exchange) before installing the Rust release"
  fi
  if $HAS_TS_DATA; then
    fail "the data in $DATA_DIR was not created by a Rust release; rerun with --migrate (or run the documented M8 data exchange) before installing the Rust release"
  fi
else
  if ! $HAS_TS_INSTALL && ! $HAS_TS_UNIT && ! $HAS_TS_DATA; then
    if $CURRENT_IS_RUST; then
      if [[ -f "$DESKTOP_DATA/app.db" && ! -f "$DESKTOP_DATA/.patterm-rust" ]] && ! same_path "$DESKTOP_DATA" "$DATA_DIR"; then
        # Importers before 0.9.0 refuse the browser files kept beside that data.
        if version_lt "$(sed -n 's/^version=//p' "$CURRENT/BUILD" 2>/dev/null)" 0.9.0; then
          fail "the old desktop app's data is still in $DESKTOP_DATA, but this version can't bring it over. Rerun with --update, then with --migrate"
        fi
        desktop_data_steps >&2
        exit 1
      fi
      fail 'this install is already on a Rust release; rerun with --update instead'
    fi
    fail 'no existing TypeScript Patterm install or data was found to migrate; rerun without --migrate'
  fi
fi

DOWNLOADS="$(mktemp -d)"
STAGING=""
CREATED_VERSIONS=false
CREATED_PATHS=()
IMPORT_STAGE=""
DATA_MIGRATED=false
SWAPPED=false
APP_STARTED=false
SERVICE_STOPPED=false
PREVIOUS_TARGET=""
RELEASE_VERSION=""
cleanup() {
  local status=$?
  # Every restore step runs even if an earlier one fails.
  set +e
  if (( status != 0 )); then
    if $DATA_MIGRATED; then
      if ! $APP_STARTED; then
        printf 'error: installation failed after migrating %s. Do not start the old TypeScript server against it; restore the untouched .ts-backup-* directory beside %s if you need to roll back.\n' "$DATA_DIR" "$DATA_DIR" >&2
      fi
    else
      if $SWAPPED && ! $APP_STARTED; then
        if [[ -n "$PREVIOUS_TARGET" ]]; then swap_current "$PREVIOUS_TARGET"; else rm -f "$CURRENT"; fi
        if [[ -d "$DOWNLOADS/service-backup" ]]; then
          for file in "$ENV_DIR/patterm.env" "$UNIT_DIR/patterm.service"; do
            [[ ! -f "$DOWNLOADS/service-backup/$(basename "$file")" ]] \
              || cp -p "$DOWNLOADS/service-backup/$(basename "$file")" "$file"
          done
          systemctl --user daemon-reload >/dev/null 2>&1 || true
        fi
        restore_launcher
      fi
      if $SERVICE_STOPPED && ! $APP_STARTED; then
        systemctl --user start patterm.service >/dev/null 2>&1 || true
      fi
    fi
  fi
  rm -rf "$DOWNLOADS" ${STAGING:+"$STAGING"}
  if (( status != 0 )) && $CREATED_VERSIONS && [[ ! -L "$CURRENT" ]]; then
    rm -rf -- "${CREATED_PATHS[@]}"
    rmdir "$PATTERM_HOME/versions"
  fi
  if ! $DATA_MIGRATED && [[ -n "$IMPORT_STAGE" ]]; then
    rm -rf "$IMPORT_STAGE" "${IMPORT_STAGE}.partial"
  fi
  exit "$status"
}
trap cleanup EXIT

swap_current() {
  ln -sfnT "$1" "$PATTERM_HOME/current.new"
  mv -T "$PATTERM_HOME/current.new" "$CURRENT"
}

# Temporary files are new, private names, so nothing at a fixed name (such as
# a link left there) is ever written through.
write_previous() {
  local staged
  staged="$(mktemp "$PATTERM_HOME/.previous.XXXXXX")"
  printf '%s\n' "$1" > "$staged"
  mv -T "$staged" "$PATTERM_HOME/previous"
}

# install-service writes only the six settings it manages. Keep the previous
# file's every other line (comments and other variables) byte for byte, in
# place, and put each managed line where it was, so an unchanged setting
# leaves the file identical. Managed settings it lacked are appended.
merge_environment() {
  local previous="$1" rendered="$2" merged
  [[ -f "$previous" ]] || return 0
  merged="$(mktemp "$(dirname "$rendered")/.patterm.env.XXXXXX")"
  awk -v rendered="$rendered" '
    BEGIN {
      managed = "^(HOME|SHELL|PATH|PATTERM_DATA_DIR|PATTERM_PORT|PATTERM_PUBLIC_ORIGIN)="
      while ((getline line < rendered) > 0) {
        if (line ~ managed) { key = substr(line, 1, index(line, "=") - 1); value[key] = line; order[++count] = key }
      }
    }
    $0 ~ managed {
      key = substr($0, 1, index($0, "=") - 1)
      if (key in value) { print value[key]; seen[key] = 1; next }
    }
    { print }
    END { for (i = 1; i <= count; i++) if (!(order[i] in seen)) print value[order[i]] }
  ' "$previous" > "$merged" || { rm -f "$merged"; fail 'could not merge the previous service settings'; }
  chmod 0600 "$merged"
  mv -T "$merged" "$rendered"
}

render_service() {
  local -a args=(--output-dir "$ENV_DIR")
  [[ -z "$PORT" ]] || args+=(--port "$PORT")
  [[ -z "$ORIGIN" ]] || args+=(--public-origin "$ORIGIN")
  [[ -z "$DATA_DIR" ]] || args+=(--data-dir "$DATA_DIR")
  mkdir -p "$ENV_DIR" "$UNIT_DIR"
  # The service keeps the HOME, SHELL and PATH it was installed with, not
  # whatever shell or agent happens to run this update.
  HOME="${SERVICE_HOME:-$HOME}" SHELL="${SERVICE_SHELL:-${SHELL:-}}" PATH="${SERVICE_PATH:-$PATH}" \
    "$CURRENT/target/release/patterm-server" install-service "${args[@]}" >/dev/null
  [[ -f "$ENV_DIR/patterm.env" ]] || fail 'the service renderer wrote no environment file'
  merge_environment "$DOWNLOADS/service-backup/patterm.env" "$ENV_DIR/patterm.env"
  install -m 0644 "$ENV_DIR/patterm.service" "$UNIT_DIR/patterm.service"
  rm -f "$ENV_DIR/patterm.service"
}

# The launcher and desktop entry are replaced by renaming over them, never by
# writing through a link to whatever they pointed at before.
backup_launcher() {
  mkdir -p "$DOWNLOADS/launcher-backup"
  if [[ -L "$BIN_DIR/patterm" ]]; then
    readlink "$BIN_DIR/patterm" > "$DOWNLOADS/launcher-backup/link"
  elif [[ -e "$BIN_DIR/patterm" ]]; then
    cp -p "$BIN_DIR/patterm" "$DOWNLOADS/launcher-backup/file"
  fi
  if [[ -L "$APPLICATIONS_DIR/patterm.desktop" || -e "$APPLICATIONS_DIR/patterm.desktop" ]]; then
    cp -P -p "$APPLICATIONS_DIR/patterm.desktop" "$DOWNLOADS/launcher-backup/patterm.desktop"
  fi
}

restore_launcher() {
  local backup="$DOWNLOADS/launcher-backup"
  [[ -d "$backup" ]] || return 0
  if [[ -f "$backup/link" ]]; then
    ln -sfnT "$(cat "$backup/link")" "$BIN_DIR/patterm.new" && mv -T "$BIN_DIR/patterm.new" "$BIN_DIR/patterm"
  elif [[ -f "$backup/file" ]]; then
    rm -f "$BIN_DIR/patterm.new"; cp -p "$backup/file" "$BIN_DIR/patterm.new" && mv -T "$BIN_DIR/patterm.new" "$BIN_DIR/patterm"
  else
    rm -f "$BIN_DIR/patterm"
  fi
  if [[ -L "$backup/patterm.desktop" || -e "$backup/patterm.desktop" ]]; then
    rm -f "$APPLICATIONS_DIR/patterm.desktop.new"
    cp -P -p "$backup/patterm.desktop" "$APPLICATIONS_DIR/patterm.desktop.new" \
      && mv -T "$APPLICATIONS_DIR/patterm.desktop.new" "$APPLICATIONS_DIR/patterm.desktop"
  else
    rm -f "$APPLICATIONS_DIR/patterm.desktop"
  fi
}

install_launcher() {
  [[ -x "$CURRENT/scripts/patterm.sh" ]] || fail 'the release has no scripts/patterm.sh launcher'
  mkdir -p "$BIN_DIR" "$APPLICATIONS_DIR"
  backup_launcher
  ln -sfnT "$CURRENT/scripts/patterm.sh" "$BIN_DIR/patterm.new"
  mv -T "$BIN_DIR/patterm.new" "$BIN_DIR/patterm"
  rm -f "$APPLICATIONS_DIR/patterm.desktop.new"
  cat > "$APPLICATIONS_DIR/patterm.desktop.new" <<EOF
[Desktop Entry]
Name=Patterm
Comment=Project agent workbench
Exec=$BIN_DIR/patterm
Type=Application
Terminal=false
Categories=Development;Utility;
StartupWMClass=patterm
EOF
  chmod 0644 "$APPLICATIONS_DIR/patterm.desktop.new"
  mv -T "$APPLICATIONS_DIR/patterm.desktop.new" "$APPLICATIONS_DIR/patterm.desktop"
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPLICATIONS_DIR" >/dev/null 2>&1 || true
  fi
}

# The way back to an adopted build, as commands to run. It is safe only while
# the data has no migration that build lacks; it refuses such data at start.
adoption_rollback() {
  local q
  printf 'To go back to %s:\n' "$SOURCE_ROOT"
  printf '  systemctl --user stop patterm.service\n'
  printf '  # If this release added migrations, first restore the backups/pre-migration-* set it made in %s.\n' "$DATA_DIR"
  printf '  install -m 0644 %q %q\n' "$UNIT_DIR/patterm.service.pre-release-backup" "$UNIT_DIR/patterm.service"
  [[ ! -f "$ENV_DIR/patterm.env.pre-release-backup" ]] \
    || printf '  install -m 0600 %q %q\n' "$ENV_DIR/patterm.env.pre-release-backup" "$ENV_DIR/patterm.env"
  if [[ -f "$ENV_DIR/patterm-launcher.pre-release-backup" ]]; then
    q="$(cat "$ENV_DIR/patterm-launcher.pre-release-backup")"
    printf '  ln -sfnT %q %q && mv -T %q %q\n' "$q" "$BIN_DIR/patterm.new" "$BIN_DIR/patterm.new" "$BIN_DIR/patterm"
  fi
  [[ ! -f "$ENV_DIR/patterm.desktop.pre-release-backup" ]] \
    || printf '  install -m 0644 %q %q\n' "$ENV_DIR/patterm.desktop.pre-release-backup" "$APPLICATIONS_DIR/patterm.desktop"
  printf '  systemctl --user daemon-reload && systemctl --user start patterm.service\n'
}

# The app opens port 8787 unless this file names another server. An existing
# file is the user's choice. A terminal's XDG_CONFIG_HOME may be missing when
# the app is opened from the desktop, so write to both places.
point_app() {
  local directory file
  for directory in "$CONFIG_HOME" "$HOME/.config"; do
    file="$directory/patterm-shell/config.json"
    [[ ! -e "$file" ]] || continue
    mkdir -p "$(dirname "$file")"
    printf '{"server_url":"http://127.0.0.1:%s"}\n' "$PORT" > "$file"
  done
}

health_url() { printf 'http://127.0.0.1:%s/health' "${PORT:-8787}"; }

wait_healthy() {
  local health waited
  health="$(health_url)"
  for (( waited = 0; ; waited += 2 )); do
    if curl --fail --silent --max-time 2 --output /dev/null "$health"; then return 0; fi
    if (( waited >= HEALTH_TIMEOUT )) || systemctl --user is-failed --quiet patterm.service; then
      printf 'error: patterm.service is not healthy at %s. Check: journalctl --user -u patterm.service -n 100\n' "$health" >&2
      if $DATA_MIGRATED; then
        printf 'The migrated Rust data in %s is kept. Do not start the old TypeScript server against it; to roll back, stop patterm.service, restore the .ts-backup-* directory beside %s, and restore %s/patterm.service.ts-backup and %s/patterm.env.ts-backup.\n' "$DATA_DIR" "$DATA_DIR" "$UNIT_DIR" "$ENV_DIR" >&2
      elif $ADOPTING; then
        printf 'The new version is kept because it may have migrated the databases.\n' >&2
        adoption_rollback >&2
      elif [[ -n "$PREVIOUS_TARGET" ]]; then
        printf 'The new version is kept because it may have migrated the databases. To recover, restore the pre-upgrade backup set, then point %s at %s.\n' "$CURRENT" "$PREVIOUS_TARGET" >&2
      else
        printf 'The first start failed; check the logs before reinstalling.\n' >&2
      fi
      return 1
    fi
    sleep 2
  done
}

remove_unused_versions() {
  local directory name
  for directory in "$PATTERM_HOME"/versions/*/; do
    [[ -d "$directory" ]] || continue
    name="versions/$(basename "$directory")"
    [[ "$name" == "versions/$RELEASE_VERSION" || "$name" == "$PREVIOUS_TARGET" ]] && continue
    if in_use "$directory"; then
      printf 'Kept %s: a running process still uses it.\n' "$directory" >&2
    else
      rm -rf "$directory"
    fi
  done
}

if $IN_APP; then
  ARCHIVE="$PACKAGE"
  MANIFEST_FILE="$MANIFEST"
  SIGNATURE_FILE="$SIGNATURE"
  EXPECTED_SHA256="$SHA256"
  RELEASE_VERSION="$VERSION"
else
  if [[ -n "${PATTERM_RELEASE_URL:-}" ]]; then
    RELEASE_URL="${PATTERM_RELEASE_URL%/}"
  elif [[ -n "$VERSION" ]]; then
    RELEASE_URL="https://github.com/$REPO/releases/download/v$VERSION"
  else
    RELEASE_URL="https://github.com/$REPO/releases/latest/download"
  fi
  download() { curl --fail --silent --show-error --location --retry 3 --output "$DOWNLOADS/$1" "$RELEASE_URL/$1"; }
  download manifest.json
  download manifest.json.minisig
  MANIFEST_FILE="$DOWNLOADS/manifest.json"
  SIGNATURE_FILE="$DOWNLOADS/manifest.json.minisig"
  RELEASE_VERSION="$(manifest_value "$MANIFEST_FILE" version)"
  TARBALL="$(manifest_value "$MANIFEST_FILE" "linux-$ARCH")"
  EXPECTED_SHA256="$(manifest_value "$MANIFEST_FILE" "linux-$ARCH-sha256")"
  [[ "$RELEASE_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] \
    || fail 'the release manifest has no valid version'
  [[ -z "$VERSION" || "$VERSION" == "$RELEASE_VERSION" ]] \
    || fail "the manifest is for $RELEASE_VERSION, not $VERSION"
  [[ "$TARBALL" == "patterm-$RELEASE_VERSION-linux-$ARCH.tar.gz" \
    && "$EXPECTED_SHA256" =~ ^[0-9a-f]{64}$ ]] \
    || fail "Patterm $RELEASE_VERSION has no linux-$ARCH build"
  ARCHIVE="$DOWNLOADS/$TARBALL"
fi
[[ "$(basename "$ARCHIVE")" == "patterm-$RELEASE_VERSION-linux-$ARCH.tar.gz" ]] \
  || fail "the package is not patterm-$RELEASE_VERSION-linux-$ARCH.tar.gz"

INSTALLED_VERSION=""
[[ -f "$CURRENT/BUILD" ]] && INSTALLED_VERSION="$(sed -n 's/^version=//p' "$CURRENT/BUILD")"
if $ADOPTING; then
  # A newer build may have migrated the databases past this release, so its
  # version must be known before anything is replaced.
  INSTALLED_VERSION="$(sed -n 's/^version=//p' "$SOURCE_ROOT/BUILD" 2>/dev/null | head -n 1)"
  [[ "$INSTALLED_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] \
    || fail "$SOURCE_ROOT/BUILD names no version, so the installer cannot tell whether $RELEASE_VERSION is older than the running build"
fi
if [[ -n "$INSTALLED_VERSION" ]] && ! { $MIGRATE && ! $CURRENT_IS_RUST; } && version_lt "$RELEASE_VERSION" "$INSTALLED_VERSION"; then
  fail "Patterm $INSTALLED_VERSION is newer than $RELEASE_VERSION. Restore that release's matching pre-upgrade backup set before running it."
fi

CURRENT_SERVER="$CURRENT/target/release/patterm-server"
CURRENT_KEY="$CURRENT/scripts/minisign.pub"
if $ADOPTING; then
  CURRENT_SERVER="$SOURCE_ROOT/target/release/patterm-server"
  CURRENT_KEY="$SOURCE_ROOT/scripts/minisign.pub"
fi
if ! $IN_APP; then download "$(basename "$ARCHIVE")"; fi
if [[ -x "$CURRENT_SERVER" && -f "$CURRENT_KEY" ]]; then
  # The installed release's own key and verifier decide what it may replace
  # itself with. In-app packages were already staged by this same server.
  [[ -f "$ARCHIVE" ]] || fail "$ARCHIVE is missing"
  "$CURRENT_SERVER" verify-release --manifest "$MANIFEST_FILE" --signature "$SIGNATURE_FILE" \
    --sha256 "$EXPECTED_SHA256" --archive "$ARCHIVE" --version "$RELEASE_VERSION" \
    --platform linux --arch "$ARCH" --public-key "$CURRENT_KEY" >/dev/null \
    || fail 'the release package does not verify against the installed key'
elif $IN_APP; then
  fail 'this install cannot verify an in-app update; update it with install-rust.sh --update'
else
  # A first install has no installed verifier; the system minisign checks
  # the manifest, and the SHA-256 in that signed manifest checks the archive.
  require minisign
  minisign -q -V -P "$PUBLIC_KEY" -m "$MANIFEST_FILE" -x "$SIGNATURE_FILE" \
    || fail 'the release manifest signature does not match'
  printf '%s  %s\n' "$EXPECTED_SHA256" "$ARCHIVE" | sha256sum --check --quiet --strict \
    || fail "$(basename "$ARCHIVE") does not match the release's SHA-256"
fi
if [[ ! -d "$PATTERM_HOME/versions" ]]; then
  mkdir "$PATTERM_HOME/versions"
  CREATED_VERSIONS=true
fi
STAGING="$(mktemp -d "$PATTERM_HOME/versions/.staging.XXXXXX")"
tar -xzf "$ARCHIVE" -C "$STAGING" --no-same-owner
NEW="$STAGING/patterm-$RELEASE_VERSION-linux-$ARCH"
[[ -d "$NEW" ]] || fail "$(basename "$ARCHIVE") has an unexpected layout"
[[ -x "$NEW/target/release/patterm-server" && -x "$NEW/scripts/patterm.sh" ]] \
  || fail 'the package is not a Rust Patterm release'
[[ -f "$NEW/BUILD" && "$(sed -n 's/^version=//p' "$NEW/BUILD")" == "$RELEASE_VERSION" ]] \
  || fail 'the package BUILD does not name the release version'
# Re-check the exact archive under the key the package itself carries.
"$NEW/target/release/patterm-server" verify-release --manifest "$MANIFEST_FILE" \
  --signature "$SIGNATURE_FILE" --sha256 "$EXPECTED_SHA256" --archive "$ARCHIVE" \
  --version "$RELEASE_VERSION" --platform linux --arch "$ARCH" \
  --public-key "$NEW/scripts/minisign.pub" >/dev/null \
  || fail 'the unpacked release does not verify'

# The verified release reads app.db's applied migrations without writing or
# locking anything, and refuses one that a newer build migrated. That would
# fail its start after the stop, with nothing to switch back to. history.db
# has no such read-only check; its own migrator refuses an unknown migration
# at start before writing.
if ! $MIGRATE && [[ -f "$DATA_DIR/app.db" ]]; then
  # Only the data directory matters here; settings from this shell must not.
  SCHEMA="$(env -u PATTERM_PORT -u PATTERM_PUBLIC_ORIGIN -u PATTERM_APP_ROOT -u PATTERM_RENDERER_DIR \
    PATTERM_DATA_DIR="$DATA_DIR" "$NEW/target/release/patterm-server" migrate:status 2>&1)" \
    || fail "Patterm $RELEASE_VERSION cannot use the data in $DATA_DIR, so nothing was stopped or replaced: $SCHEMA"
  PENDING="$(printf '%s\n' "$SCHEMA" | grep -c '^pending ' || true)"
  if (( PENDING > 0 )); then
    printf 'Patterm %s will apply %s database migration(s) to %s when it starts, after saving a backups/pre-migration-* set.\n' "$RELEASE_VERSION" "$PENDING" "$DATA_DIR"
  fi
fi
for staged in "$PATTERM_HOME/current.new" "$BIN_DIR/patterm.new" "$APPLICATIONS_DIR/patterm.desktop.new"; do
  [[ ! -d "$staged" || -L "$staged" ]] || fail "$staged is a directory; move it aside before installing"
done

TARGET="$PATTERM_HOME/versions/$RELEASE_VERSION"
PREVIOUS_TARGET=""
[[ -L "$CURRENT" ]] && PREVIOUS_TARGET="$(readlink "$CURRENT")"
[[ "versions/$RELEASE_VERSION" != "$PREVIOUS_TARGET" ]] || fail "$TARGET is already current"
if [[ -d "$TARGET" ]] && in_use "$TARGET"; then fail "$TARGET is still used by a running process"; fi
rm -rf "$TARGET"
mv "$NEW" "$TARGET"
CREATED_PATHS+=("$TARGET")

[[ -n "$PREVIOUS_TARGET" ]] || { if [[ -L "$CURRENT" ]]; then PREVIOUS_TARGET="$(readlink "$CURRENT")"; fi; }

mkdir -p "$DOWNLOADS/service-backup"
for file in "$ENV_DIR/patterm.env" "$UNIT_DIR/patterm.service"; do
  [[ ! -f "$file" ]] || cp -p "$file" "$DOWNLOADS/service-backup/"
done
if $ADOPTING; then
  # Kept after the install: they are the way back to the build in $SOURCE_ROOT.
  [[ ! -f "$ENV_DIR/patterm.env" ]] || install -m 0600 "$ENV_DIR/patterm.env" "$ENV_DIR/patterm.env.pre-release-backup"
  install -m 0600 "$UNIT_DIR/patterm.service" "$UNIT_DIR/patterm.service.pre-release-backup"
  rm -f "$ENV_DIR/patterm-launcher.pre-release-backup" "$ENV_DIR/patterm.desktop.pre-release-backup"
  if [[ -L "$BIN_DIR/patterm" ]]; then
    readlink "$BIN_DIR/patterm" > "$ENV_DIR/patterm-launcher.pre-release-backup"
  elif [[ -f "$BIN_DIR/patterm" ]]; then
    fail "$BIN_DIR/patterm is a file, not a link; move it aside before installing"
  fi
  [[ ! -f "$APPLICATIONS_DIR/patterm.desktop" ]] \
    || install -m 0600 "$APPLICATIONS_DIR/patterm.desktop" "$ENV_DIR/patterm.desktop.pre-release-backup"
fi
if $SERVICE_ACTIVE; then
  systemctl --user stop patterm.service
  SERVICE_STOPPED=true
fi

if $MIGRATE; then
  [[ ! -f "$ENV_DIR/patterm.env" ]] || install -m 0600 "$ENV_DIR/patterm.env" "$ENV_DIR/patterm.env.ts-backup"
  [[ ! -f "$UNIT_DIR/patterm.service" ]] || install -m 0600 "$UNIT_DIR/patterm.service" "$UNIT_DIR/patterm.service.ts-backup"
fi
if $MIGRATE && $HAS_TS_DATA; then
  IMPORT_SOURCE="$(realpath -e -- "$DATA_DIR")"
  IMPORT_STAGE="${IMPORT_SOURCE}.rust-migrate.$$"
  declare -a IMPORT_ARGS=(import "$IMPORT_SOURCE" "$IMPORT_STAGE" --cutover --ts-stopped --swap)
  [[ -z "$RESERVE_GIB" ]] || IMPORT_ARGS+=(--reserve-gib "$RESERVE_GIB")
  [[ -z "$SECRETS_KEY" ]] || IMPORT_ARGS+=(--secrets-key "$SECRETS_KEY")
  printf 'Migrating TypeScript data in %s (this may take several minutes for large histories)...\n' "$DATA_DIR"
  PATTERM_DATA_DIR="$IMPORT_SOURCE" "$TARGET/target/release/patterm-server" "${IMPORT_ARGS[@]}" \
    || fail 'data migration failed; the existing TypeScript data and service were not replaced'
  DATA_MIGRATED=true
fi

if $ADOPTING; then
  write_previous "$SOURCE_ROOT"
  CREATED_PATHS+=("$PATTERM_HOME/previous")
elif [[ -n "$PREVIOUS_TARGET" ]]; then
  write_previous "$PREVIOUS_TARGET"
fi
if [[ ! -f "$DATA_DIR/.patterm-rust" ]]; then
  (umask 077; mkdir -p "$DATA_DIR"; printf 'rust-release\n' > "$DATA_DIR/.patterm-rust")
fi

SWAPPED=true
swap_current "versions/$RELEASE_VERSION"
render_service
PORT="$(env_file_value PATTERM_PORT)"
if command -v systemctl >/dev/null 2>&1; then systemctl --user daemon-reload >/dev/null 2>&1 || true; fi
install_launcher
if [[ "${PORT:-8787}" != 8787 ]]; then point_app; fi

# The desktop app needs the server, so a new or migrated install starts it now
# and at each sign-in. An update leaves a stopped service stopped.
START_SERVICE=$SERVICE_STOPPED
if ! $SERVICE_STOPPED && { $MIGRATE || ! $UPDATE; } \
  && command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  systemctl --user enable patterm.service >/dev/null 2>&1 \
    || printf 'Could not set Patterm to start when you sign in. To do it yourself: systemctl --user enable patterm.service\n' >&2
  START_SERVICE=true
fi
if $START_SERVICE; then
  # A start can migrate databases, so never switch back automatically after it.
  APP_STARTED=true
  systemctl --user start patterm.service
  wait_healthy
fi

if $IN_APP; then
  rm -f "$ARCHIVE" "$MANIFEST_FILE" "$SIGNATURE_FILE"
  rmdir "$(dirname "$ARCHIVE")" 2>/dev/null || true
fi
# Versions left beside a Rust install outside the release layout are not this
# installer's to remove.
$ADOPTING || remove_unused_versions

if $START_SERVICE; then
  printf 'Patterm %s is installed in %s and running.\n' "$RELEASE_VERSION" "$TARGET"
else
  printf 'Patterm %s is installed in %s.\nThe server is not running, and the app needs it. Start it with: %s --headless\n' "$RELEASE_VERSION" "$TARGET" "$BIN_DIR/patterm"
fi
if ! $SERVICE_STOPPED; then
  printf 'Open the app with %s, or a browser at %s\n' "$BIN_DIR/patterm" "http://localhost:${PORT:-8787}"
  case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) printf 'Add %s to your PATH to run patterm by name.\n' "$BIN_DIR" ;;
  esac
fi
if $DATA_MIGRATED; then
  printf 'Your untouched TypeScript data backup is saved as %s.ts-backup-* — remove it once you have verified the Rust install.\n' "$DATA_DIR"
  if [[ -f "$DESKTOP_DATA/app.db" && ! -f "$DESKTOP_DATA/.patterm-rust" ]]; then
    printf 'The old desktop app kept separate projects and conversations in %s. They were not brought across, and uninstall.sh offers to delete them, so copy that directory if you need it.\n' "$DESKTOP_DATA"
  fi
elif $MIGRATE; then
  printf 'No earlier Patterm data was found in %s or %s, so Patterm starts empty.\n' "$DATA_DIR" "$DESKTOP_DATA"
fi
if $ADOPTING; then
  printf 'The build you updated from is untouched in %s. Remove it and the *.pre-release-backup files once you have verified this release.\n' "$SOURCE_ROOT"
  adoption_rollback
fi
