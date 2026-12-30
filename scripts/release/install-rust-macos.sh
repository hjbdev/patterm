#!/bin/bash
# Installs or updates a Patterm Rust macOS release for this user. No
# administrator rights are needed. Runs in macOS' own bash 3.2.
#
# The macOS counterpart of install-rust.sh. It unpacks into
# <home>/versions/<version>, points <home>/current at it, writes
# <home>/patterm.env with `patterm-server install-service`, and starts
# patterm-service, which launchd also starts at sign-in. Terminal and agent
# hosts are launchd jobs of their own, so they keep going across an update.
#
# An update checks the signed manifest with the installed server's own key. A
# first install has nothing to check it with unless minisign is on PATH: it
# trusts GitHub over HTTPS for the manifest, whose SHA-256 checks the package.
#
# The earlier, Electron-based Patterm keeps its app and data: this moves its app
# aside if it is in the way and never reads its data directory.
#
# Releases publish this as install-macos.sh.
# Usage: install-macos.sh [--version VERSION] [--update] [--home DIR]
#        install-macos.sh --update --version VERSION --package FILE
#                         --sha256 SHA256 --manifest FILE --signature FILE
set -euo pipefail

REPO="@PATTERM_REPO@"
# The release workflow fills in the key from scripts/release/minisign.pub.
PUBLIC_KEY="@MINISIGN_PUBLIC_KEY@"
PATTERM_HOME="${PATTERM_HOME:-$HOME/.local/share/patterm}"
BIN_DIR="$HOME/.local/bin"
APP="$HOME/Applications/Patterm.app"
EARLIER_APP="$HOME/Applications/Patterm (earlier version).app"
VERSION_PATTERN='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'
HEALTH_TIMEOUT=600

fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
usage() {
  printf 'Usage: install-macos.sh [--version VERSION] [--update] [--home DIR]\n\n--version  Install this version, such as 1.2.0, instead of the latest stable release.\n--update   Replace the running service and restart it.\n--home     Install here instead of ~/.local/share/patterm.\n'
}

VERSION="" UPDATE=false PACKAGE="" SHA256="" MANIFEST="" SIGNATURE=""
while (( $# )); do
  case "$1" in
    --update) UPDATE=true; shift; continue ;;
    -h|--help) usage; exit 0 ;;
  esac
  [[ -n "${2:-}" ]] || { usage >&2; exit 1; }
  case "$1" in
    --version) VERSION="${2#v}" ;;
    --home) PATTERM_HOME="$2" ;;
    --package) PACKAGE="$2" ;;
    --sha256) SHA256="$2" ;;
    --manifest) MANIFEST="$2" ;;
    --signature) SIGNATURE="$2" ;;
    *) usage >&2; exit 1 ;;
  esac
  shift 2
done
[[ "$(uname -s)" == Darwin ]] || fail 'this installer requires macOS'
[[ "$(uname -m)" == arm64 ]] || fail 'Patterm requires Apple silicon. On an Apple silicon Mac, run this installer in a native terminal without Rosetta.'
ARCH=arm64
[[ "$PUBLIC_KEY" != @* ]] || fail 'run the install-macos.sh attached to a release'
[[ -z "$VERSION" || "$VERSION" =~ $VERSION_PATTERN ]] || fail 'invalid requested version'
IN_APP=false
if [[ -n "$PACKAGE$SHA256$MANIFEST$SIGNATURE" ]]; then
  IN_APP=true
  [[ -n "$PACKAGE" && -n "$SHA256" && -n "$MANIFEST" && -n "$SIGNATURE" && -n "$VERSION" ]] \
    || fail 'an in-app install needs --version, --package, --sha256, --manifest and --signature'
fi

mkdir -p "$PATTERM_HOME/versions"
PATTERM_HOME="$(cd "$PATTERM_HOME" && pwd -P)"
CURRENT="$PATTERM_HOME/current"
SETTINGS="$PATTERM_HOME/patterm.env"
LOCK="$PATTERM_HOME/.install.lock"
/usr/bin/shlock -f "$LOCK" -p $$ || fail 'another Patterm installer is running; retry when it finishes'

TEMP="" STAGING="" PREVIOUS="" STOPPED=false SWITCHED=false STARTED=false MOVED=false
# The value of one line of a flat JSON file.
manifest_value() { sed -n "s/^ *\"$1\": *\"\{0,1\}\([^\",]*\)\"\{0,1\},\{0,1\}\$/\1/p" "$MANIFEST" | head -n 1; }
# install-service escapes \ " $ and ` with a backslash.
setting() {
  [[ -f "$SETTINGS" ]] || return 0
  sed -n "s/^$1=\"\(.*\)\"$/\1/p" "$SETTINGS" | tail -n 1 | sed 's/\\\(.\)/\1/g'
}
build_version() {
  [[ -f "$1/BUILD" ]] || return 0
  sed -n 's/^version=//p' "$1/BUILD" | head -n 1
}
service() { "$CURRENT/target/release/patterm-service" "$1"; }
set_current() {
  ln -sfn "$1" "$PATTERM_HOME/current.new"
  # -h replaces the link itself, not what it points at.
  mv -fh "$PATTERM_HOME/current.new" "$CURRENT"
}

cleanup() {
  local status=$?
  # Every step runs even if an earlier one fails.
  set +e
  if (( status != 0 )) && ! $STARTED; then
    # Nothing of the new version ran yet, so the previous one comes back.
    if $SWITCHED; then
      if [[ -n "$PREVIOUS" ]]; then set_current "$PREVIOUS"; else rm -f "$CURRENT"; fi
    fi
    if [[ -n "$TEMP" && -f "$TEMP/previous.env" ]]; then cp -p "$TEMP/previous.env" "$SETTINGS"; fi
    if $MOVED; then rm -rf "$APP"; mv "$EARLIER_APP" "$APP"; fi
    if $STOPPED; then service start; fi
  fi
  [[ -z "$TEMP" ]] || rm -rf "$TEMP"
  [[ -z "$STAGING" ]] || rm -rf "$STAGING"
  rm -f "$LOCK"
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
TEMP="$(mktemp -d "${TMPDIR:-/tmp}/patterm-install.XXXXXX")"

# Semantic version precedence, as in install-rust.sh.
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

# Whether a process runs from the directory or names it, such as an agent's
# MCP helper the previous server started.
in_use() {
  local running
  running="$(ps -axww -o comm= -o command=)"
  [[ "$running" == *"$1/"* ]]
}

# Checks the package with the verifier and key of the release in $1.
verify() {
  "$1/target/release/patterm-server" verify-release --manifest "$MANIFEST" --signature "$SIGNATURE" \
    --sha256 "$SHA256" --archive "$PACKAGE" --version "$VERSION" \
    --platform macos --arch "$ARCH" --public-key "$1/scripts/minisign.pub" >/dev/null
}

# install-service writes only the settings it manages. Every other line of the
# previous file stays as it was.
write_settings() {
  local home shell path port origin
  home="$(setting HOME)" shell="$(setting SHELL)" path="$(setting PATH)"
  port="$(setting PATTERM_PORT)" origin="$(setting PATTERM_PUBLIC_ORIGIN)"
  local -a arguments
  arguments=(--output-dir "$TEMP" --data-dir "$DATA_DIR" --app-root "$1")
  [[ -z "$port" ]] || arguments+=(--port "$port")
  [[ -z "$origin" ]] || arguments+=(--public-origin "$origin")
  # The service keeps the PATH it was installed with, not that of whatever
  # runs this update.
  HOME="${home:-$HOME}" SHELL="${shell:-${SHELL:-}}" PATH="${path:-$PATH}" \
    "$1/target/release/patterm-server" install-service "${arguments[@]}" >/dev/null
  if [[ -f "$SETTINGS" ]]; then
    cp -p "$SETTINGS" "$TEMP/previous.env"
    awk -F= 'NR == FNR { managed[$1] = 1; next } !($1 in managed)' "$TEMP/patterm.env" "$SETTINGS" > "$TEMP/kept.env"
    cat "$TEMP/patterm.env" >> "$TEMP/kept.env"
    mv -f "$TEMP/kept.env" "$TEMP/patterm.env"
  fi
  install -m 0600 "$TEMP/patterm.env" "$SETTINGS.new"
  mv -f "$SETTINGS.new" "$SETTINGS"
}

earlier_app() { [[ -e "$1" && ! -f "$1/Contents/MacOS/patterm-ui" ]]; }
# Electron's process has the app's name. This version's is patterm-ui.
earlier_running() { pgrep -x Patterm >/dev/null; }

# Spotlight and the Dock need a real bundle, not a link into the versions.
install_app() {
  local applications
  applications="$(dirname "$APP")"
  # Only an update can find it running: a first install has already refused.
  if earlier_app "$APP" && { earlier_running || [[ -e "$EARLIER_APP" ]]; }; then
    printf '%s is the earlier, Electron-based Patterm, so it was left alone. Run patterm to open this version.\n' "$APP"
    APP="$CURRENT/Patterm.app"
  else
    mkdir -p "$applications"
    rm -rf "$applications/.Patterm.new.app"
    ditto "$CURRENT/Patterm.app" "$applications/.Patterm.new.app"
    if earlier_app "$APP"; then
      mv "$APP" "$EARLIER_APP"
      MOVED=true
      printf 'The earlier, Electron-based Patterm is now %s.\n' "$EARLIER_APP"
    fi
    rm -rf "$APP"
    mv "$applications/.Patterm.new.app" "$APP"
  fi
  mkdir -p "$BIN_DIR"
  cat > "$BIN_DIR/patterm.new" <<EOF
#!/bin/bash
case "\${1:-}" in
  --headless) exec $(printf %q "$CURRENT/target/release/patterm-service") start ;;
  --version|-V) exec sed -n 's/^version=//p' $(printf %q "$CURRENT/BUILD") ;;
esac
exec open $(printf %q "$APP") --args "\$@"
EOF
  chmod 0755 "$BIN_DIR/patterm.new"
  mv -fh "$BIN_DIR/patterm.new" "$BIN_DIR/patterm"
}

# The app opens port 8787 unless its own settings name another server. The Dock
# doesn't pass it the shell's XDG_CONFIG_HOME, so both places it reads get one.
point_app() {
  local directory file
  for directory in "${XDG_CONFIG_HOME:-$HOME/.config}" "$HOME/.config"; do
    file="$directory/patterm-shell/config.json"
    [[ ! -e "$file" ]] || continue
    mkdir -p "$(dirname "$file")"
    printf '{"server_url":"http://127.0.0.1:%s"}\n' "$PORT" > "$file"
  done
}

wait_healthy() {
  local waited
  for (( waited = 0; waited < HEALTH_TIMEOUT; waited++ )); do
    if curl --fail --silent --max-time 2 --output /dev/null "http://127.0.0.1:$PORT/health"; then return; fi
    # launchd leaves a server that failed for a moment before it tries again.
    if (( waited > 0 && waited % 10 == 0 )) && ! service status; then
      sleep 6
      service status || break
    fi
    sleep 1
  done
  # A start can migrate the databases, so the new version always stays.
  fail "Patterm $VERSION is installed, but its service is not healthy. Check $DATA_DIR/logs/server.log. The new version is kept because it may have migrated the databases; before going back, restore the pre-upgrade backup set."
}

if [[ -L "$CURRENT" ]]; then PREVIOUS="$(readlink "$CURRENT")"
elif [[ -e "$CURRENT" ]]; then fail "$CURRENT is not a symlink; move it aside before installing"
fi
ACTIVE=false
if [[ -x "$CURRENT/target/release/patterm-service" ]] && service status; then ACTIVE=true; fi
if $ACTIVE && ! $UPDATE; then fail 'the background service is running; rerun with --update to replace and restart it'; fi
if $IN_APP && ! $ACTIVE; then fail 'an in-app update needs the Patterm service running'; fi
DATA_DIR="$(setting PATTERM_DATA_DIR)"
DATA_DIR="${DATA_DIR:-${PATTERM_DATA_DIR:-$HOME/.local/share/patterm-server}}"
# Only the settings decide these, not the shell this runs in.
unset PATTERM_PUBLIC_ORIGIN PATTERM_APP_ROOT PATTERM_RENDERER_DIR PATTERM_DATA_DIR PATTERM_SERVICE
PORT="$(setting PATTERM_PORT)"
PORT="${PORT:-${PATTERM_PORT:-8787}}"
[[ "$DATA_DIR/" != "$PATTERM_HOME/"* ]] || fail "the data directory $DATA_DIR must be outside $PATTERM_HOME"
if [[ -f "$DATA_DIR/app.db" && ! -f "$DATA_DIR/.patterm-rust" ]]; then
  fail "$DATA_DIR holds the data of an earlier, TypeScript-based Patterm, which this version can't take over on macOS. Set PATTERM_DATA_DIR to another directory and retry."
fi
if [[ -z "$PREVIOUS" ]]; then
  if earlier_running; then
    fail 'the earlier Patterm is running. Quit it, which stops its agents, then rerun this installer. Its data stays where it is, but this version starts without it.'
  fi
  if earlier_app "$APP" && [[ -e "$EARLIER_APP" ]]; then
    fail "both $APP and $EARLIER_APP hold an earlier Patterm. Move one away, then rerun this installer."
  fi
  if nc -z 127.0.0.1 "$PORT" 2>/dev/null; then
    fail "another program is using port $PORT. Stop it, or set PATTERM_PORT to another port, then rerun this installer."
  fi
fi

if ! $IN_APP; then
  if [[ -n "${PATTERM_RELEASE_URL:-}" ]]; then URL="${PATTERM_RELEASE_URL%/}"
  elif [[ -n "$VERSION" ]]; then URL="https://github.com/$REPO/releases/download/v$VERSION"
  else URL="https://github.com/$REPO/releases/latest/download"
  fi
  download() { curl --fail --silent --show-error --location --retry 3 --output "$TEMP/$1" "$URL/$1"; }
  download manifest.json
  download manifest.json.minisig
  MANIFEST="$TEMP/manifest.json"
  SIGNATURE="$TEMP/manifest.json.minisig"
  FOUND="$(manifest_value version)"
  [[ "$FOUND" =~ $VERSION_PATTERN ]] || fail 'the release manifest has no valid version'
  [[ -z "$VERSION" || "$VERSION" == "$FOUND" ]] || fail "the manifest is for $FOUND, not $VERSION"
  VERSION="$FOUND"
  SHA256="$(manifest_value "macos-rust-$ARCH-sha256")"
  PACKAGE="$TEMP/$(manifest_value "macos-rust-$ARCH")"
fi
NAME="patterm-$VERSION-macos-$ARCH"
[[ "$(basename "$PACKAGE")" == "$NAME.zip" && "$SHA256" =~ ^[0-9a-f]{64}$ ]] || fail "Patterm $VERSION has no macos-$ARCH build"

INSTALLED="$(build_version "$CURRENT")"
if [[ -n "$INSTALLED" ]]; then
  [[ "$INSTALLED" != "$VERSION" ]] || fail "Patterm $VERSION is already installed"
  if version_lt "$VERSION" "$INSTALLED"; then
    fail "Patterm $INSTALLED is newer than $VERSION. Restore that release's matching pre-upgrade backup set before running it."
  fi
fi
if ! $IN_APP; then
  printf 'Downloading Patterm %s...\n' "$VERSION"
  download "$NAME.zip"
fi
if [[ -n "$INSTALLED" ]]; then
  # The installed release's own key decides what it may replace itself with.
  verify "$CURRENT" || fail 'the release package does not verify against the installed key'
else
  if command -v minisign >/dev/null 2>&1; then
    minisign -q -V -P "$PUBLIC_KEY" -m "$MANIFEST" -x "$SIGNATURE" || fail 'the release manifest signature does not match'
  else
    printf 'minisign is not installed, so the release signature was not checked by a separate program.\n'
  fi
  printf '%s  %s\n' "$SHA256" "$PACKAGE" | shasum -a 256 -c - >/dev/null || fail "$NAME.zip does not match the release's SHA-256"
fi

unzip -Z1 "$PACKAGE" > "$TEMP/entries"
while IFS= read -r entry; do
  case "/$entry" in
    *'/../'*|*'/./'*|*'\'*) fail "unsafe archive entry: $entry" ;;
    "/$NAME/"*) ;;
    *) fail "unsafe archive entry: $entry" ;;
  esac
done < "$TEMP/entries"
STAGING="$(mktemp -d "$PATTERM_HOME/versions/.staging.XXXXXX")"
ditto -x -k "$PACKAGE" "$STAGING"
NEW="$STAGING/$NAME"
[[ -z "$(find "$NEW" ! -type f ! -type d -print -quit)" ]] || fail 'the package holds something other than files'
for file in BUILD dist/renderer/index.html scripts/minisign.pub scripts/install-release.sh Patterm.app/Contents/MacOS/patterm-ui; do
  [[ -f "$NEW/$file" ]] || fail "the package is missing $file"
done
for file in patterm-server patterm-host patterm-mcp patterm-service patterm-sandbox-mcp; do
  [[ -x "$NEW/target/release/$file" ]] || fail "the package is missing $file"
done
[[ "$(build_version "$NEW")" == "$VERSION" ]] || fail 'the package BUILD does not name the release version'
# Checked again under the key the package itself carries.
verify "$NEW" || fail 'the unpacked release does not verify'
if [[ -f "$DATA_DIR/app.db" ]]; then
  # Reads only: refuses a database that a newer build has migrated.
  SCHEMA="$(PATTERM_DATA_DIR="$DATA_DIR" "$NEW/target/release/patterm-server" migrate:status 2>&1)" \
    || fail "Patterm $VERSION cannot use the data in $DATA_DIR, so nothing was stopped or replaced: $SCHEMA"
fi

TARGET="$PATTERM_HOME/versions/$VERSION"
if [[ -e "$TARGET" ]]; then
  if in_use "$TARGET"; then fail "$TARGET is still used by a running process"; fi
  rm -rf "$TARGET"
fi
mv "$NEW" "$TARGET"

if [[ -x "$CURRENT/target/release/patterm-service" ]]; then
  # Also ends one that keeps failing, which isn't active between its starts.
  STOPPED=$ACTIVE
  service stop
fi
(umask 077; mkdir -p "$DATA_DIR"; [[ -f "$DATA_DIR/.patterm-rust" ]] || printf 'rust-release\n' > "$DATA_DIR/.patterm-rust")
SWITCHED=true
write_settings "$TARGET"
set_current "versions/$VERSION"
install_app
if [[ -z "$PREVIOUS" && "$PORT" != 8787 ]]; then point_app; fi

# A start can migrate the databases, so nothing switches back after it.
STARTED=true
service start
wait_healthy

if $IN_APP; then
  rm -f "$PACKAGE" "$MANIFEST" "$SIGNATURE"
  rmdir "$(dirname "$PACKAGE")" 2>/dev/null || true
fi
for directory in "$PATTERM_HOME"/versions/*/; do
  directory="${directory%/}"
  name="versions/$(basename "$directory")"
  [[ "$name" != "versions/$VERSION" && "$name" != "$PREVIOUS" ]] || continue
  if in_use "$directory"; then
    printf 'Kept %s: a running process still uses it.\n' "$directory"
  else
    rm -rf "$directory"
  fi
done
printf 'Patterm %s is installed in %s and running at http://127.0.0.1:%s/.\n' "$VERSION" "$TARGET" "$PORT"
if earlier_app /Applications/Patterm.app; then
  printf 'The earlier, Electron-based Patterm is still in /Applications. This version is %s.\n' "$APP"
fi
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) printf 'Add %s to your PATH to run patterm by name.\n' "$BIN_DIR" ;;
esac
