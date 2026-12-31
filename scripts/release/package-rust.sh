#!/usr/bin/env bash
# Stages a Linux release tarball for the Rust server, host and MCP helper, the
# native Rune desktop app and its web build. It packages existing
# artefacts only: it never downloads, builds, signs, uploads or installs anything.
# Usage: package-rust.sh --version VERSION --arch x64|arm64 --repo OWNER/NAME --out DIR [--root DIR] [--commit SHA] [--with-browser-engine]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="" ARCH="" REPO="" OUT="" COMMIT="${PATTERM_COMMIT:-}" WITH_BROWSER_ENGINE=false
usage() {
  printf 'Usage: package-rust.sh --version VERSION --arch x64|arm64 --repo OWNER/NAME --out DIR [--root DIR] [--commit SHA] [--with-browser-engine]\n' >&2
}
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

while (( $# )); do
  case "$1" in
    --version) VERSION="${2:-}"; shift 2 ;;
    --arch) ARCH="${2:-}"; shift 2 ;;
    --repo) REPO="${2:-}"; shift 2 ;;
    --out) OUT="${2:-}"; shift 2 ;;
    --root) ROOT="${2:-}"; shift 2 ;;
    --commit) COMMIT="${2:-}"; shift 2 ;;
    --with-browser-engine) WITH_BROWSER_ENGINE=true; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage; exit 1 ;;
  esac
done

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || fail '--version must be a semantic version without a leading v'
[[ "$ARCH" == x64 || "$ARCH" == arm64 ]] || fail '--arch must be x64 or arm64'
[[ "$REPO" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || fail '--repo must be OWNER/NAME'
[[ -n "$OUT" ]] || fail '--out is required'
[[ -d "$ROOT" ]] || fail "--root is not a directory: $ROOT"
ROOT="$(cd "$ROOT" && pwd)"

# Capture source provenance before creating the output directory or stage:
# an unignored --out below ROOT must not make a clean tree look dirty.
COMMIT="${COMMIT:-$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || true)}"
[[ "$COMMIT" =~ ^[0-9a-f]{40}$ ]] || fail '--commit must be a 40-character git SHA when --root is not a git checkout'
EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$ROOT" log -1 --format=%ct 2>/dev/null || date +%s)}"
BUILT_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
DIRTY=false
if [[ -n "$(git -C "$ROOT" status --porcelain 2>/dev/null || true)" ]]; then DIRTY=true; fi

# The desktop app builds in its own workspace, so it has its own target directory.
BINARIES=(patterm-server patterm-host patterm-ui patterm-mcp patterm-ws-daemon patterm-sandbox-mcp)
built() {
  case "$1" in patterm-ui) printf 'ui/target/release/%s' "$1" ;; *) printf 'target/release/%s' "$1" ;; esac
}
for name in "${BINARIES[@]}"; do
  binary="$(built "$name")"
  [[ -f "$ROOT/$binary" ]] || fail "missing $binary; build the Rust binaries first"
  [[ -x "$ROOT/$binary" ]] || fail "$binary is not executable"
done
for file in dist/renderer/index.html dist/renderer/app_bg.wasm LICENSE THIRD_PARTY_NOTICES.md scripts/release/minisign.pub \
  scripts/release/install-rust.sh scripts/release/patterm-rust.sh; do
  [[ -f "$ROOT/$file" ]] || fail "missing $file; build the web client and keep the release files first"
done

BROWSER_ENGINE_BUNDLE="$ROOT/crates/patterm-browser-engine/target/bundle"
INCLUDE_BROWSER_ENGINE=false
if [[ -d "$BROWSER_ENGINE_BUNDLE" && -f "$BROWSER_ENGINE_BUNDLE/patterm-browser-engine" ]]; then
  INCLUDE_BROWSER_ENGINE=true
elif $WITH_BROWSER_ENGINE; then
  fail "missing crates/patterm-browser-engine/target/bundle/patterm-browser-engine; run scripts/build-browser-engine.sh first"
fi
if $INCLUDE_BROWSER_ENGINE; then
  [[ -x "$BROWSER_ENGINE_BUNDLE/patterm-browser-engine" ]] || fail "crates/patterm-browser-engine/target/bundle/patterm-browser-engine is not executable"
  [[ -f "$BROWSER_ENGINE_BUNDLE/libcef.so" ]] || fail "missing crates/patterm-browser-engine/target/bundle/libcef.so"
fi

# The renderer must be self-contained: never archive a linked tree that
# could point at another checkout. Members are checked after staging.
[[ ! -L "$ROOT/dist/renderer" ]] || fail 'dist/renderer is a symlink; package a real renderer build'

command -v readelf >/dev/null 2>&1 || fail 'readelf is required to verify the release architecture'

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
NAME="patterm-$VERSION-linux-$ARCH"
FINAL_DIR="$OUT/$NAME"
FINAL_TAR="$OUT/$NAME.tar.gz"
FINAL_SHA="$FINAL_TAR.sha256"
for existing in "$FINAL_DIR" "$FINAL_TAR" "$FINAL_SHA"; do
  if [[ -e "$existing" || -L "$existing" ]]; then
    fail "refusing to overwrite $existing; choose another --out or remove it deliberately"
  fi
done

TEMP_STAGE=""
TEMP_TAR=""
TEMP_SHA=""
PUBLISHED=false
# One pair-wide transition decides the outcome: before it, remove both final
# names only while they still point at our own private inodes; after it,
# preserve the completed pair. Never touch an existing or concurrent
# winner's file.
cleanup() {
  if ! $PUBLISHED; then
    if [[ -n "$TEMP_TAR" && -e "$TEMP_TAR" && -e "$FINAL_TAR" && "$TEMP_TAR" -ef "$FINAL_TAR" ]]; then
      rm -f -- "$FINAL_TAR"
    fi
    if [[ -n "$TEMP_SHA" && -e "$TEMP_SHA" && -e "$FINAL_SHA" && "$TEMP_SHA" -ef "$FINAL_SHA" ]]; then
      rm -f -- "$FINAL_SHA"
    fi
  fi
  [[ -z "$TEMP_STAGE" ]] || rm -rf -- "$TEMP_STAGE"
}
trap cleanup EXIT
trap 'exit 143' TERM
trap 'exit 130' INT
TEMP_STAGE="$(mktemp -d "$OUT/.patterm-package.XXXXXX")"
STAGE="$TEMP_STAGE/$NAME"
mkdir -p "$STAGE/dist" "$STAGE/target/release" "$STAGE/scripts"
cp -a "$ROOT/dist/renderer" "$STAGE/dist/"
special="$(find "$STAGE/dist/renderer" ! -type f ! -type d -print -quit)"
[[ -z "$special" ]] || fail "the staged renderer contains an unsupported member: $special"
for name in "${BINARIES[@]}"; do
  install -m 0755 "$ROOT/$(built "$name")" "$STAGE/target/release/$name"
done
if $INCLUDE_BROWSER_ENGINE; then
  mkdir -p "$STAGE/target/release/browser-engine"
  cp -a "$BROWSER_ENGINE_BUNDLE/." "$STAGE/target/release/browser-engine/"
  chmod 0755 "$STAGE/target/release/browser-engine/patterm-browser-engine"
fi
install -m 0644 "$ROOT/LICENSE" "$STAGE/LICENSE"
install -m 0644 "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/THIRD_PARTY_NOTICES.md"
# The installed copy carries the key and installer later updates trust.
"$ROOT/scripts/release/render-installer.sh" "$REPO" "$ROOT/scripts/release/minisign.pub" \
  "$ROOT/scripts/release/install-rust.sh" > "$STAGE/scripts/install-release.sh"
chmod 0755 "$STAGE/scripts/install-release.sh"
install -m 0755 "$ROOT/scripts/release/patterm-rust.sh" "$STAGE/scripts/patterm.sh"
install -m 0644 "$ROOT/scripts/release/minisign.pub" "$STAGE/scripts/minisign.pub"
# A Rust release carries no bundled runtime or desktop framework.
for forbidden in runtime electron node_modules; do
  [[ ! -e "$STAGE/$forbidden" ]] || fail "the Rust release must not include $forbidden"
done
{
  printf 'version=%s\n' "$VERSION"
  printf 'commit=%s\n' "$COMMIT"
  if $DIRTY; then printf 'dirty=true\n'; fi
  printf 'built_at=%s\n' "$BUILT_AT"
} > "$STAGE/BUILD"

# Validate the bytes actually going into the archive, not just the mutable
# source paths.
case "$ARCH" in x64) machine='X86-64' ;; arm64) machine='AArch64' ;; esac
for name in "${BINARIES[@]}"; do
  header="$(LC_ALL=C readelf -h "$STAGE/target/release/$name" 2>/dev/null || true)"
  actual="$(printf '%s\n' "$header" | sed -n 's/^[[:space:]]*Machine:[[:space:]]*//p' | head -n 1)"
  case "$ARCH:$actual" in
    x64:*X86-64*) ;;
    arm64:*AArch64*) ;;
    *) fail "staged target/release/$name is ${actual:-not an ELF executable}, not the requested $ARCH Linux binary" ;;
  esac
done
if $INCLUDE_BROWSER_ENGINE; then
  for rel in browser-engine/patterm-browser-engine browser-engine/libcef.so; do
    header="$(LC_ALL=C readelf -h "$STAGE/target/release/$rel" 2>/dev/null || true)"
    actual="$(printf '%s\n' "$header" | sed -n 's/^[[:space:]]*Machine:[[:space:]]*//p' | head -n 1)"
    case "$ARCH:$actual" in
      x64:*X86-64*) ;;
      arm64:*AArch64*) ;;
      *) fail "staged target/release/$rel is ${actual:-not an ELF binary}, not the requested $ARCH Linux binary" ;;
    esac
  done
fi

# Shiki's GPL-3.0 grammars and theme must stay out of releases, including
# formatted JSON and not just the minified form.
GPL_SHIKI=(ada gnuplot nginx racket aurora-x)
GPL_SHIKI_PATTERN='\\?"name\\?"[[:space:]]*:[[:space:]]*\\?"('"$(IFS='|'; printf '%s' "${GPL_SHIKI[*]}")"')\\?"'
if matches="$(grep -rlE "$GPL_SHIKI_PATTERN" "$STAGE/dist/renderer")"; then
  fail "the staged renderer includes a GPL-3.0 Shiki grammar or theme: $matches"
fi

# Stable ordering, ownership, and times, so the tarball depends only on its
# contents.
(cd "$TEMP_STAGE" && tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$EPOCH" -cf - "$NAME" | gzip -n -9 > "$NAME.tar.gz")
(cd "$TEMP_STAGE" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
TEMP_TAR="$TEMP_STAGE/$NAME.tar.gz"
TEMP_SHA="$TEMP_STAGE/$NAME.tar.gz.sha256"

# Exact names, no container semantics: a late file, directory or directory
# symlink at either final name makes the hard link fail. The private source
# inode remains for cleanup ownership checks.
ln -T -- "$TEMP_TAR" "$FINAL_TAR" || fail "refusing to overwrite $FINAL_TAR"
ln -T -- "$TEMP_SHA" "$FINAL_SHA" || fail "refusing to overwrite $FINAL_SHA"
PUBLISHED=true
rm -rf -- "$TEMP_STAGE"
TEMP_STAGE=""
# The first-install asset is rendered from the same key as the tarball's copy.
"$ROOT/scripts/release/render-installer.sh" "$REPO" "$ROOT/scripts/release/minisign.pub" \
  "$ROOT/scripts/release/install-rust.sh" > "$OUT/install-rust.sh"
chmod 0755 "$OUT/install-rust.sh"
printf '%s\n' "$FINAL_TAR"
