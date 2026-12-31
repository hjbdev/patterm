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

BUILD_TOOL="cargo"
if [[ -z "${PATTERM_USE_CARGO:-}" ]] && command -v mbx >/dev/null 2>&1; then
  BUILD_TOOL="mbx"
fi

if [[ "$PROFILE" == "release" ]]; then
  "$BUILD_TOOL" build --locked --manifest-path "$ENGINE_DIR/Cargo.toml" --release
  TARGET_PROFILE_DIR="$ENGINE_DIR/target/release"
else
  "$BUILD_TOOL" build --locked --manifest-path "$ENGINE_DIR/Cargo.toml"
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
  # supporting both Cargo (`build/cef-dll-sys-<hash>/out/cef_*`) and mbx
  # (`build/cef-dll-sys/<hash>/out/cef_*`), and never the outer `build/` dir.
  find -L "$TARGET_PROFILE_DIR/build" -maxdepth 4 -type d \
    \( -path "*/cef-dll-sys/*/out/cef_*" -o -path "*/cef-dll-sys-*/out/cef_*" \) \
    2>/dev/null | head -n 1 || true
}

CEF_DIR="$(resolve_cef_dir)"
if [[ -z "$CEF_DIR" || ! -d "$CEF_DIR" ]]; then
  echo "error: could not locate extracted CEF runtime directory under $TARGET_PROFILE_DIR/build" >&2
  exit 1
fi

BUNDLE="$ENGINE_DIR/target/bundle"
rm -rf "$BUNDLE"

if [[ "$UNAME" == "Darwin" ]]; then
  # Preserve the macOS `.app` bundle layout expected by CEF 158:
  # - Main binary: `Contents/MacOS/patterm-browser-engine` (`../Frameworks/...`)
  # - Framework: `Contents/Frameworks/Chromium Embedded Framework.framework`
  # - Helper app: `Contents/Frameworks/patterm-browser-engine Helper.app/Contents/MacOS/patterm-browser-engine Helper`
  #   (`../../../...`, matching `LibraryLoader::new(&exe, true)` and CEF's default helper lookup).
  FRAMEWORK_SRC="$CEF_DIR/Chromium Embedded Framework.framework"
  if [[ ! -d "$FRAMEWORK_SRC" ]]; then
    echo "error: Chromium Embedded Framework.framework not found in $CEF_DIR" >&2
    exit 1
  fi
  HELPER_NAME="patterm-browser-engine Helper"
  HELPER_BUNDLE="$BUNDLE/Contents/Frameworks/${HELPER_NAME}.app"
  mkdir -p "$BUNDLE/Contents/MacOS" "$BUNDLE/Contents/Frameworks" "$BUNDLE/Contents/Resources" "$HELPER_BUNDLE/Contents/MacOS"
  cp -a "$FRAMEWORK_SRC" "$BUNDLE/Contents/Frameworks/"
  if [[ -f "$CEF_DIR/CREDITS.html" ]]; then
    cp -f "$CEF_DIR/CREDITS.html" "$BUNDLE/Contents/Resources/CREDITS.html"
  fi
  cp -f "$BIN" "$BUNDLE/Contents/MacOS/$BIN_NAME"
  cp -f "$BIN" "$HELPER_BUNDLE/Contents/MacOS/$HELPER_NAME"
  cat > "$BUNDLE/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>patterm-browser-engine</string>
  <key>CFBundleIdentifier</key>
  <string>dev.patterm.browser-engine</string>
  <key>CFBundleName</key>
  <string>patterm-browser-engine</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>LSBackgroundOnly</key>
  <true/>
</dict>
</plist>
PLIST
  cat > "$HELPER_BUNDLE/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>patterm-browser-engine Helper</string>
  <key>CFBundleIdentifier</key>
  <string>dev.patterm.browser-engine.helper</string>
  <key>CFBundleName</key>
  <string>patterm-browser-engine Helper</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>LSUIElement</key>
  <true/>
</dict>
</plist>
PLIST
  echo "Built macOS patterm-browser-engine bundle ($PROFILE) at $BUNDLE/Contents/MacOS/$BIN_NAME"
else
  mkdir -p "$BUNDLE"
  # Copy only CEF runtime files and resource directories (explicitly excluding
  # headers, CMake files, static `.lib` archives, and non-runtime build dirs).
  shopt -s nullglob
  for item in \
    "$CEF_DIR"/*.so "$CEF_DIR"/*.so.* "$CEF_DIR"/*.dll \
    "$CEF_DIR"/*.pak "$CEF_DIR"/*.dat "$CEF_DIR"/*.bin \
    "$CEF_DIR"/vk_swiftshader_icd.json "$CEF_DIR"/chrome-sandbox \
    "$CEF_DIR"/CREDITS.html \
    "$CEF_DIR"/locales "$CEF_DIR"/swiftshader; do
    if [[ -e "$item" ]]; then
      cp -a "$item" "$BUNDLE/"
    fi
  done
  shopt -u nullglob
  if [[ ! -f "$BUNDLE/libcef.so" && ! -f "$BUNDLE/libcef.dll" ]]; then
    echo "error: CEF runtime library (libcef.so / libcef.dll) missing in $CEF_DIR" >&2
    exit 1
  fi
  if [[ -d "$BUNDLE/$BIN_NAME" ]]; then
    echo "error: destination $BUNDLE/$BIN_NAME is a directory" >&2
    exit 1
  fi
  cp -f "$BIN" "$BUNDLE/$BIN_NAME"
  chmod +x "$BUNDLE/$BIN_NAME"
  if [[ "$UNAME" == "Linux" && "$PROFILE" == "release" ]] && command -v strip >/dev/null 2>&1; then
    # Spotify's Linux CEF minimal archive ships `libcef.so` (~1.4 GiB) unstripped
    # with DWARF debug_info; stripping debug sections preserves `.dynsym` and
    # trims ~1 GiB from each Linux release bundle.
    strip --strip-debug "$BUNDLE/libcef.so"
    if [[ -f "$BUNDLE/libvk_swiftshader.so" ]]; then
      strip --strip-debug "$BUNDLE/libvk_swiftshader.so"
    fi
    strip --strip-debug "$BUNDLE/$BIN_NAME"
  fi
  echo "Built patterm-browser-engine bundle ($PROFILE) at $BUNDLE/$BIN_NAME"
fi
