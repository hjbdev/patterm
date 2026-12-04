#!/usr/bin/env bash
# Stages a Linux release tarball for the Rust server, host, shell and MCP
# helper, plus the current renderer build. It packages existing artefacts
# only: it never downloads, builds, signs, uploads or installs anything.
# Usage: package-rust.sh --version VERSION --arch x64|arm64 --out DIR [--root DIR] [--commit SHA]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="" ARCH="" OUT="" COMMIT="${PATTERM_COMMIT:-}"
usage() {
  printf 'Usage: package-rust.sh --version VERSION --arch x64|arm64 --out DIR [--root DIR] [--commit SHA]\n' >&2
}
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

while (( $# )); do
  case "$1" in
    --version) VERSION="${2:-}"; shift 2 ;;
    --arch) ARCH="${2:-}"; shift 2 ;;
    --out) OUT="${2:-}"; shift 2 ;;
    --root) ROOT="${2:-}"; shift 2 ;;
    --commit) COMMIT="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage; exit 1 ;;
  esac
done

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || fail '--version must be a semantic version without a leading v'
[[ "$ARCH" == x64 || "$ARCH" == arm64 ]] || fail '--arch must be x64 or arm64'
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

BINARIES=(patterm-server patterm-host patterm-shell patterm-mcp)
for name in "${BINARIES[@]}"; do
  [[ -f "$ROOT/target/release/$name" ]] || fail "missing target/release/$name; build the Rust binaries first"
  [[ -x "$ROOT/target/release/$name" ]] || fail "target/release/$name is not executable"
done
for file in dist/renderer/index.html LICENSE THIRD_PARTY_NOTICES.md scripts/release/minisign.pub; do
  [[ -f "$ROOT/$file" ]] || fail "missing $file; build the renderer and keep the release files first"
done

# The renderer must be self-contained: never archive a linked tree or member
# that could point at another checkout.
[[ ! -L "$ROOT/dist/renderer" ]] || fail 'dist/renderer is a symlink; package a real renderer build'
linked="$(find "$ROOT/dist/renderer" -type l -print -quit)"
[[ -z "$linked" ]] || fail "dist/renderer contains a symlink: $linked"

# Shiki's GPL-3.0 grammars and theme must stay out of releases, including
# formatted JSON and not just the minified form.
GPL_SHIKI=(ada gnuplot nginx racket aurora-x)
GPL_SHIKI_PATTERN='\\?"name\\?"[[:space:]]*:[[:space:]]*\\?"('"$(IFS='|'; printf '%s' "${GPL_SHIKI[*]}")"')\\?"'
if matches="$(grep -rlE "$GPL_SHIKI_PATTERN" "$ROOT/dist/renderer")"; then
  fail "the renderer build includes a GPL-3.0 Shiki grammar or theme: $matches"
fi

command -v readelf >/dev/null 2>&1 || fail 'readelf is required to verify the release architecture'
case "$ARCH" in x64) machine='X86-64' ;; arm64) machine='AArch64' ;; esac
for name in "${BINARIES[@]}"; do
  header="$(LC_ALL=C readelf -h "$ROOT/target/release/$name" 2>/dev/null || true)"
  actual="$(printf '%s\n' "$header" | sed -n 's/^[[:space:]]*Machine:[[:space:]]*//p' | head -n 1)"
  case "$ARCH:$actual" in
    x64:*X86-64*) ;;
    arm64:*AArch64*) ;;
    *) fail "target/release/$name is ${actual:-not an ELF executable}, not the requested $ARCH Linux binary" ;;
  esac
done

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
cleanup() { [[ -z "$TEMP_STAGE" ]] || rm -rf "$TEMP_STAGE"; }
trap cleanup EXIT
TEMP_STAGE="$(mktemp -d "$OUT/.patterm-package.XXXXXX")"
STAGE="$TEMP_STAGE/$NAME"
mkdir -p "$STAGE/dist" "$STAGE/target/release" "$STAGE/scripts"
cp -a "$ROOT/dist/renderer" "$STAGE/dist/"
linked="$(find "$STAGE/dist/renderer" -type l -print -quit)"
[[ -z "$linked" ]] || fail "the copy contains a symlink: $linked"
for name in "${BINARIES[@]}"; do
  install -m 0755 "$ROOT/target/release/$name" "$STAGE/target/release/$name"
done
install -m 0644 "$ROOT/LICENSE" "$STAGE/LICENSE"
install -m 0644 "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/THIRD_PARTY_NOTICES.md"
install -m 0644 "$ROOT/scripts/release/minisign.pub" "$STAGE/scripts/minisign.pub"
{
  printf 'version=%s\n' "$VERSION"
  printf 'commit=%s\n' "$COMMIT"
  if $DIRTY; then printf 'dirty=true\n'; fi
  printf 'built_at=%s\n' "$BUILT_AT"
} > "$STAGE/BUILD"

# Stable ordering, ownership, and times, so the tarball depends only on its
# contents.
(cd "$TEMP_STAGE" && tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$EPOCH" -cf - "$NAME" | gzip -n -9 > "$NAME.tar.gz")
(cd "$TEMP_STAGE" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
publish() {
  local source="$1" destination="$2"
  mv -n -- "$source" "$destination"
  [[ ! -e "$source" && -e "$destination" ]]
}
publish "$TEMP_STAGE/$NAME.tar.gz" "$FINAL_TAR" || fail "refusing to overwrite $FINAL_TAR"
if ! publish "$TEMP_STAGE/$NAME.tar.gz.sha256" "$FINAL_SHA"; then
  rm -f "$FINAL_TAR"
  fail "refusing to overwrite $FINAL_SHA"
fi
printf '%s\n' "$FINAL_TAR"
