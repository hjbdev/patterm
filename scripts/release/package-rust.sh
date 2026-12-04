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
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"

BINARIES=(patterm-server patterm-host patterm-shell patterm-mcp)
for name in "${BINARIES[@]}"; do
  [[ -f "$ROOT/target/release/$name" ]] || fail "missing target/release/$name; build the Rust binaries first"
  [[ -x "$ROOT/target/release/$name" ]] || fail "target/release/$name is not executable"
done
for file in dist/renderer/index.html LICENSE THIRD_PARTY_NOTICES.md scripts/release/minisign.pub; do
  [[ -f "$ROOT/$file" ]] || fail "missing $file; build the renderer and keep the release files first"
done

# Shiki's GPL-3.0 grammars and theme must stay out of releases.
GPL_SHIKI=(ada gnuplot nginx racket aurora-x)
GPL_SHIKI_PATTERN='\\?"name\\?":\\?"('"$(IFS='|'; printf '%s' "${GPL_SHIKI[*]}")"')\\?"'
if grep -rlE "$GPL_SHIKI_PATTERN" "$ROOT/dist/renderer"; then
  fail 'the renderer build includes a GPL-3.0 Shiki grammar or theme'
fi

COMMIT="${COMMIT:-$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || true)}"
[[ "$COMMIT" =~ ^[0-9a-f]{40}$ ]] || fail '--commit must be a 40-character git SHA when --root is not a git checkout'
EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$ROOT" log -1 --format=%ct 2>/dev/null || date +%s)}"

NAME="patterm-$VERSION-linux-$ARCH"
STAGE="$OUT/$NAME"
rm -rf "$STAGE" "$OUT/$NAME.tar.gz" "$OUT/$NAME.tar.gz.sha256"
mkdir -p "$STAGE/dist" "$STAGE/target/release" "$STAGE/scripts"
cp -a "$ROOT/dist/renderer" "$STAGE/dist/"
for name in "${BINARIES[@]}"; do
  install -m 0755 "$ROOT/target/release/$name" "$STAGE/target/release/$name"
done
install -m 0644 "$ROOT/LICENSE" "$STAGE/LICENSE"
install -m 0644 "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/THIRD_PARTY_NOTICES.md"
install -m 0644 "$ROOT/scripts/release/minisign.pub" "$STAGE/scripts/minisign.pub"
{
  printf 'version=%s\n' "$VERSION"
  printf 'commit=%s\n' "$COMMIT"
  if [[ -n "$(git -C "$ROOT" status --porcelain 2>/dev/null || true)" ]]; then printf 'dirty=true\n'; fi
  printf 'built_at=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$STAGE/BUILD"

# Stable ordering, ownership, and times, so the tarball depends only on its
# contents.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$EPOCH" -C "$OUT" -cf - "$NAME" | gzip -n -9 > "$OUT/$NAME.tar.gz"
(cd "$OUT" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
rm -rf "$STAGE"
printf '%s\n' "$OUT/$NAME.tar.gz"
