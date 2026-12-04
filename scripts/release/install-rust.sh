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
# transient units, so they keep running across the switch.
#
# Usage: install-rust.sh [--version VERSION] [--update] [--allow-downgrade]
#                        [--rollback]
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
  printf 'Usage: install-rust.sh [--version VERSION] [--update] [--allow-downgrade] [--rollback]\n\n--version          Install this version, such as 1.2.0, instead of the latest stable release.\n--update          Replace the running service and restart it.\n--allow-downgrade Install a version older than the installed one.\n--rollback        Switch back to the version before the last install.\n' >&2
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

VERSION="" UPDATE=false ALLOW_DOWNGRADE=false ROLLBACK=false
PACKAGE="" SHA256="" MANIFEST="" SIGNATURE=""
while (( $# )); do
  case "$1" in
    --version) VERSION="${2:-}"; VERSION="${VERSION#v}"; [[ -n "$VERSION" ]] || { usage; exit 1; }; shift 2 ;;
    --update) UPDATE=true; shift ;;
    --allow-downgrade) ALLOW_DOWNGRADE=true; shift ;;
    --rollback) ROLLBACK=true; shift ;;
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

mkdir -p "$PATTERM_HOME"
exec 9> "$PATTERM_HOME/.install.lock"
flock -n 9 || fail 'another Patterm installer is running; retry when it finishes'

SERVICE_ACTIVE=false
if command -v systemctl >/dev/null 2>&1 && systemctl --user is-active --quiet patterm.service; then
  SERVICE_ACTIVE=true
fi
if $SERVICE_ACTIVE && ! $UPDATE && ! $ROLLBACK; then
  fail 'the background service is running; rerun with --update to replace and restart it'
fi
if $IN_APP && ! $SERVICE_ACTIVE; then
  fail 'an in-app update needs the patterm service running'
fi

PORT="$(env_file_value PATTERM_PORT)"
ORIGIN="$(env_file_value PATTERM_PUBLIC_ORIGIN)"
DATA_DIR="$(env_file_value PATTERM_DATA_DIR)"

DOWNLOADS="$(mktemp -d)"
STAGING=""
SWAPPED=false
APP_STARTED=false
SERVICE_STOPPED=false
PREVIOUS_TARGET=""
TARGET=""
RELEASE_VERSION=""
cleanup() {
  local status=$?
  if (( status != 0 )) && $SWAPPED && ! $APP_STARTED; then
    if [[ -n "$PREVIOUS_TARGET" ]]; then swap_current "$PREVIOUS_TARGET"; else rm -f "$CURRENT"; fi
    if [[ -d "$DOWNLOADS/service-backup" ]]; then
      for file in "$ENV_DIR/patterm.env" "$UNIT_DIR/patterm.service"; do
        [[ ! -f "$DOWNLOADS/service-backup/$(basename "$file")" ]] \
          || cp -p "$DOWNLOADS/service-backup/$(basename "$file")" "$file"
      done
      systemctl --user daemon-reload >/dev/null 2>&1 || true
      if $SERVICE_STOPPED; then systemctl --user start patterm.service >/dev/null 2>&1 || true; fi
    fi
  fi
  rm -rf "$DOWNLOADS" ${STAGING:+"$STAGING"}
  exit "$status"
}
trap cleanup EXIT

swap_current() {
  ln -sfn "$1" "$PATTERM_HOME/current.new"
  mv -T "$PATTERM_HOME/current.new" "$CURRENT"
}

write_previous() {
  printf '%s\n' "$1" > "$PATTERM_HOME/previous.new"
  mv -T "$PATTERM_HOME/previous.new" "$PATTERM_HOME/previous"
}

render_service() {
  local rendered="$DOWNLOADS/service"
  local -a args=(--output-dir "$rendered")
  [[ -z "$PORT" ]] || args+=(--port "$PORT")
  [[ -z "$ORIGIN" ]] || args+=(--public-origin "$ORIGIN")
  [[ -z "$DATA_DIR" ]] || args+=(--data-dir "$DATA_DIR")
  rm -rf "$rendered"
  mkdir -p "$rendered" "$ENV_DIR" "$UNIT_DIR"
  "$CURRENT/target/release/patterm-server" install-service "${args[@]}" >/dev/null
  install -m 0600 "$rendered/patterm.env" "$ENV_DIR/patterm.env"
  install -m 0644 "$rendered/patterm.service" "$UNIT_DIR/patterm.service"
}

install_launcher() {
  [[ -x "$CURRENT/scripts/patterm.sh" ]] || fail 'the release has no scripts/patterm.sh launcher'
  mkdir -p "$BIN_DIR" "$APPLICATIONS_DIR"
  ln -sfn "$CURRENT/scripts/patterm.sh" "$BIN_DIR/patterm"
  cat > "$APPLICATIONS_DIR/patterm.desktop" <<EOF
[Desktop Entry]
Name=Patterm
Comment=Project agent workbench
Exec=$BIN_DIR/patterm
Type=Application
Terminal=false
Categories=Development;Utility;
StartupWMClass=patterm-desktop
EOF
  chmod 0644 "$APPLICATIONS_DIR/patterm.desktop"
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPLICATIONS_DIR" >/dev/null 2>&1 || true
  fi
}

health_url() { printf 'http://127.0.0.1:%s/health' "${PORT:-8787}"; }

wait_healthy() {
  local health waited
  health="$(health_url)"
  for (( waited = 0; ; waited += 2 )); do
    if curl --fail --silent --max-time 2 --output /dev/null "$health"; then return 0; fi
    if (( waited >= HEALTH_TIMEOUT )) || systemctl --user is-failed --quiet patterm.service; then
      printf 'error: patterm.service is not healthy at %s. Check: journalctl --user -u patterm.service -n 100\n' "$health" >&2
      printf 'The new version is kept because it may have migrated the databases. To roll back: %s --rollback\n' "$CURRENT/scripts/install-release.sh" >&2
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

if $ROLLBACK; then
  if $IN_APP; then fail '--rollback does not take an in-app package'; fi
  [[ -f "$PATTERM_HOME/previous" ]] || fail 'there is no previous version to roll back to'
  PREVIOUS="$(cat "$PATTERM_HOME/previous")"
  [[ "$PREVIOUS" =~ ^versions/[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ && -d "$PATTERM_HOME/$PREVIOUS" ]] \
    || fail "the previous version $PREVIOUS is no longer installed"
  RELEASE_VERSION="${PREVIOUS#versions/}"
  TARGET="$PATTERM_HOME/$PREVIOUS"
else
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
  if [[ -n "$INSTALLED_VERSION" ]] && version_lt "$RELEASE_VERSION" "$INSTALLED_VERSION" \
    && ! $ALLOW_DOWNGRADE && ! $IN_APP; then
    fail "Patterm $INSTALLED_VERSION is newer than $RELEASE_VERSION. Its databases may not open in an older version; pass --allow-downgrade only to roll back with a matching backup."
  fi

  CURRENT_SERVER="$CURRENT/target/release/patterm-server"
  if ! $IN_APP; then download "$(basename "$ARCHIVE")"; fi
  if [[ -x "$CURRENT_SERVER" && -f "$CURRENT/scripts/minisign.pub" ]]; then
    # The installed release's own key and verifier decide what it may replace
    # itself with. In-app packages were already staged by this same server.
    [[ -f "$ARCHIVE" ]] || fail "$ARCHIVE is missing"
    "$CURRENT_SERVER" verify-release --manifest "$MANIFEST_FILE" --signature "$SIGNATURE_FILE" \
      --sha256 "$EXPECTED_SHA256" --archive "$ARCHIVE" --version "$RELEASE_VERSION" \
      --platform linux --arch "$ARCH" --public-key "$CURRENT/scripts/minisign.pub" >/dev/null \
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
  mkdir -p "$PATTERM_HOME/versions"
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

  TARGET="$PATTERM_HOME/versions/$RELEASE_VERSION"
  PREVIOUS_TARGET=""
  [[ -L "$CURRENT" ]] && PREVIOUS_TARGET="$(readlink "$CURRENT")"
  [[ "versions/$RELEASE_VERSION" != "$PREVIOUS_TARGET" ]] || fail "$TARGET is already current"
  if [[ -d "$TARGET" ]] && in_use "$TARGET"; then fail "$TARGET is still used by a running process"; fi
  rm -rf "$TARGET"
  mv "$NEW" "$TARGET"
fi

[[ -n "$PREVIOUS_TARGET" ]] || { if [[ -L "$CURRENT" ]]; then PREVIOUS_TARGET="$(readlink "$CURRENT")"; fi; }
if [[ -n "$PREVIOUS_TARGET" ]]; then write_previous "$PREVIOUS_TARGET"; fi

mkdir -p "$DOWNLOADS/service-backup"
for file in "$ENV_DIR/patterm.env" "$UNIT_DIR/patterm.service"; do
  [[ ! -f "$file" ]] || cp -p "$file" "$DOWNLOADS/service-backup/"
done
if $SERVICE_ACTIVE; then
  systemctl --user stop patterm.service
  SERVICE_STOPPED=true
fi

SWAPPED=true
swap_current "versions/$RELEASE_VERSION"
render_service
if command -v systemctl >/dev/null 2>&1; then systemctl --user daemon-reload >/dev/null 2>&1 || true; fi
install_launcher

if $SERVICE_STOPPED; then
  # A start can migrate databases, so never switch back automatically after it.
  APP_STARTED=true
  systemctl --user start patterm.service
  wait_healthy
fi

if $IN_APP; then
  rm -f "$ARCHIVE" "$MANIFEST_FILE" "$SIGNATURE_FILE"
  rmdir "$(dirname "$ARCHIVE")" 2>/dev/null || true
fi
$ROLLBACK || remove_unused_versions

if $SERVICE_STOPPED; then
  printf 'Patterm %s is installed in %s and running.\n' "$RELEASE_VERSION" "$TARGET"
else
  printf 'Patterm %s is installed in %s.\n' "$RELEASE_VERSION" "$TARGET"
  case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) printf 'Add %s to your PATH to run patterm by name.\n' "$BIN_DIR" ;;
  esac
fi
