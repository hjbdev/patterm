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
UNAME="$(uname -s)"

if [[ "$PROFILE" == "release" ]]; then
  mbx build --manifest-path "$ENGINE_DIR/Cargo.toml" --release
  TARGET_PROFILE_DIR="$ENGINE_DIR/target/release"
else
  mbx build --manifest-path "$ENGINE_DIR/Cargo.toml"
  TARGET_PROFILE_DIR="$ENGINE_DIR/target/debug"
fi

BIN_NAME="patterm-browser-engine"
if [[ "$UNAME" == MINGW* || "$UNAME" == MSYS* || "$UNAME" == CYGWIN* ]]; then
  BIN_NAME="patterm-browser-engine.exe"
fi
BIN="$TARGET_PROFILE_DIR/$BIN_NAME"
if [[ ! -f "$BIN" ]]; then
  echo "error: built binary not found at $BIN" >&2
  exit 1
fi

resolve_cef_dir() {
  if [[ -n "${CEF_PATH:-}" && -d "$CEF_PATH" ]]; then
    if [[ -f "$CEF_PATH/libcef.so" || -f "$CEF_PATH/libcef.dll" || -d "$CEF_PATH/Chromium Embedded Framework.framework" ]]; then
      printf '%s\n' "$CEF_PATH"
      return 0
    fi
    local nested
    nested="$(find -L "$CEF_PATH" -maxdepth 3 -type d -name "cef_*" 2>/dev/null | head -n 1 || true)"
    if [[ -n "$nested" ]]; then
      printf '%s\n' "$nested"
      return 0
    fi
  fi
  # Select only the extracted CEF archive directory under cef-dll-sys's OUT_DIR,
  # never Cargo/mbx's outer `build/` directory (which holds other crate dirs).
  find -L "$TARGET_PROFILE_DIR/build" -maxdepth 4 -type d -path "*/cef-dll-sys/*/out/cef_*" 2>/dev/null | head -n 1 || true
}

CEF_DIR="$(resolve_cef_dir)"
if [[ -z "$CEF_DIR" || ! -d "$CEF_DIR" ]]; then
  echo "error: could not locate extracted CEF runtime directory under $TARGET_PROFILE_DIR/build" >&2
  exit 1
fi

BUNDLE="$ENGINE_DIR/target/bundle"
rm -rf "$BUNDLE"

if [[ "$UNAME" == "Darwin" ]]; then
  # Preserve the `.framework` layout expected by `cef::library_loader::LibraryLoader::new(&exe, false)`
  # (`../Frameworks/Chromium Embedded Framework.framework/Chromium Embedded Framework`).
  FRAMEWORK_SRC="$CEF_DIR/Chromium Embedded Framework.framework"
  if [[ ! -d "$FRAMEWORK_SRC" ]]; then
    echo "error: Chromium Embedded Framework.framework not found in $CEF_DIR" >&2
    exit 1
  fi
  mkdir -p "$BUNDLE/Contents/MacOS" "$BUNDLE/Contents/Frameworks"
  cp -a "$FRAMEWORK_SRC" "$BUNDLE/Contents/Frameworks/"
  cp -f "$BIN" "$BUNDLE/Contents/MacOS/$BIN_NAME"
  echo "Built macOS patterm-browser-engine bundle ($PROFILE) at $BUNDLE/Contents/MacOS/$BIN_NAME"
else
  mkdir -p "$BUNDLE"
  # Copy only CEF runtime files and resource directories (explicitly excluding
  # any non-runtime build directories).
  for item in \
    libcef.so libcef.dll chrome_elf.dll d3dcompiler_47.dll dxcompiler.dll dxil.dll \
    libEGL.so libEGL.dll libGLESv2.so libGLESv2.dll \
    libvk_swiftshader.so vk_swiftshader.dll libvulkan.so.1 vulkan-1.dll \
    chrome_100_percent.pak chrome_200_percent.pak resources.pak \
    icudtl.dat v8_context_snapshot.bin snapshot_blob.bin vk_swiftshader_icd.json \
    chrome-sandbox locales swiftshader; do
    if [[ -e "$CEF_DIR/$item" ]]; then
      cp -a "$CEF_DIR/$item" "$BUNDLE/"
    fi
  done
  if [[ -d "$BUNDLE/$BIN_NAME" ]]; then
    echo "error: destination $BUNDLE/$BIN_NAME is a directory" >&2
    exit 1
  fi
  cp -f "$BIN" "$BUNDLE/$BIN_NAME"
  echo "Built patterm-browser-engine bundle ($PROFILE) at $BUNDLE/$BIN_NAME"
fi
