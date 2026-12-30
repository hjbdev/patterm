#!/usr/bin/env bash
# Build a sideloadable development APK. Never installs it or contacts a server.
# UNSIGNED=1 stops after zipalign and writes patterm-<abi>-unsigned.apk for the
# release workflow, which signs it with the release key. VERSION_NAME and
# VERSION_CODE override the manifest's development values.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK}"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the Android NDK}"
: "${KOTLIN_HOME:?Set KOTLIN_HOME to a Kotlin compiler distribution}"
tools="$ANDROID_HOME/build-tools/${ANDROID_BUILD_TOOLS:-36.0.0}"
platform="$ANDROID_HOME/platforms/${ANDROID_PLATFORM:-android-36}/android.jar"
bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
abi="${ABI:-arm64-v8a}"
case "$abi" in
    arm64-v8a) target=aarch64-linux-android ;;
    x86_64) target=x86_64-linux-android ;;
    *) echo "Unsupported ABI: $abi" >&2; exit 1 ;;
esac
env_target="${target//-/_}"
cc="$bin/${target}26-clang"
export "CC_$env_target=$cc" "CXX_$env_target=$cc++" "AR_$env_target=$bin/llvm-ar"
export "CARGO_TARGET_${env_target^^}_LINKER=$cc"
export CARGO_INCREMENTAL=0
version_args=()
if [[ -n "${VERSION_NAME:-}${VERSION_CODE:-}" ]]; then
    [[ "${VERSION_CODE:-}" =~ ^[1-9][0-9]{0,9}$ && -n "${VERSION_NAME:-}" ]] \
        || { echo "Set both VERSION_NAME and a positive VERSION_CODE" >&2; exit 1; }
    version_args=(--version-name "$VERSION_NAME" --version-code "$VERSION_CODE" --replace-version)
fi
if command -v mbx >/dev/null 2>&1; then cargo=(mbx); else cargo=(cargo); fi

out="$PWD/target/android"
mkdir -p "$out"
tmp="$(mktemp -d "$out/build.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{dex,res/drawable-nodpi,assets}

# Resolve the Kotlin host from the same locked git checkout as the Rust library.
"${cargo[@]}" build --locked --release --lib --target "$target" --message-format=json-render-diagnostics >"$tmp/build.json"
artifact() {
    python3 - "$tmp/build.json" "$1" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    item = json.loads(line)
    if item["reason"] == "compiler-artifact" and item["target"]["name"] == sys.argv[2]:
        if sys.argv[2] == "rune":
            print(item["manifest_path"])
        else:
            print(next(f for f in item["filenames"] if f.endswith(".so")))
        break
else:
    sys.exit("Missing Cargo artifact: " + sys.argv[2])
PY
}
rune="$(dirname "$(artifact rune)")"
so="$(artifact patterm_ui)"
"$bin/llvm-strip" --strip-unneeded -o "$tmp/libpatterm_ui.so" "$so"
python3 "$rune/../../scripts/check_android_so.py" --so "$tmp/libpatterm_ui.so" \
    --clang "$cc" --nm "$bin/llvm-nm" --readelf "$bin/llvm-readelf" \
    --require-symbol Java_dev_patterm_client_ConnectActivity_prewarmRenderer \
    --require-symbol JNI_OnLoad --require-symbol Java_dev_patterm_client_MainActivity_configure \
    --require-symbol Java_dev_patterm_client_MainActivity_setReducedMotion \
    --require-symbol Java_dev_patterm_client_MainActivity_setHasCamera \
    --require-symbol Java_dev_patterm_client_MainActivity_setBackProgress

# Zip alignment alone cannot make an ELF loadable on a 16 KiB page device.
"$bin/llvm-readelf" -lW "$tmp/libpatterm_ui.so" | python3 -c '
import sys
alignments = [int(line.split()[-1], 16) for line in sys.stdin if line.lstrip().startswith("LOAD ")]
if not alignments or min(alignments) < 16384:
    sys.exit("Native library lacks 16 KiB page alignment. Use NDK r28 or newer.")
'

"$KOTLIN_HOME/bin/kotlinc" -cp "$platform" -jvm-target 11 -d "$tmp/client.jar" \
    "$rune"/android/src/main/java/dev/rune/*.kt android/src/*.kt
"$tools/d8" --lib "$platform" --min-api 26 --output "$tmp/dex" \
    "$tmp/client.jar" "$KOTLIN_HOME/lib/kotlin-stdlib.jar"
cp ../public/icons/icon-192.png "$tmp/res/drawable-nodpi/patterm.png"
cp ../LICENSE ../THIRD_PARTY_NOTICES.md "$tmp/assets/"
if [[ -d "$KOTLIN_HOME/license" ]]; then
    cp -r "$KOTLIN_HOME/license" "$tmp/assets/kotlin"
fi
"$tools/aapt2" compile --dir "$tmp/res" -o "$tmp/res.zip"
"$tools/aapt2" link -I "$platform" --manifest android/AndroidManifest.xml \
    "${version_args[@]}" -A "$tmp/assets" -o "$tmp/app.apk" "$tmp/res.zip"
python3 - "$tmp" "$abi" <<'PY'
from pathlib import Path
import sys, zipfile
root = Path(sys.argv[1])
with zipfile.ZipFile(root / 'app.apk', 'a', compression=zipfile.ZIP_DEFLATED) as apk:
    for dex in (root / 'dex').glob('classes*.dex'):
        apk.write(dex, dex.name)
    apk.write(root / 'libpatterm_ui.so', f'lib/{sys.argv[2]}/libpatterm_ui.so')
PY
"$tools/zipalign" -P 16 -f 4 "$tmp/app.apk" "$tmp/aligned.apk"
if [[ "${UNSIGNED:-}" == 1 ]]; then
    apk="$out/patterm-$abi-unsigned.apk"
    "$tools/zipalign" -c -P 16 4 "$tmp/aligned.apk"
    mv "$tmp/aligned.apk" "$apk"
    sha256sum "$apk"
    exit 0
fi
# Keep the development identity across rebuilds. Never use a release key here.
keys="${XDG_DATA_HOME:-$HOME/.local/share}/patterm-android-dev"
mkdir -p -m 700 "$keys"
key="$keys/debug.keystore"
if [[ ! -e "$key" ]]; then
    (umask 077; keytool -genkeypair -noprompt -keystore "$key" -storepass android \
        -keypass android -alias androiddebugkey -keyalg RSA -keysize 2048 \
        -validity 10000 -dname "CN=Patterm Android Development")
fi
apk="$out/patterm-$abi.apk"
"$tools/apksigner" sign --ks "$key" --ks-pass pass:android --key-pass pass:android \
    --out "$tmp/signed.apk" "$tmp/aligned.apk"
"$tools/apksigner" verify --verbose "$tmp/signed.apk"
"$tools/zipalign" -c -P 16 4 "$tmp/signed.apk"
mv "$tmp/signed.apk" "$apk"
sha256sum "$apk"
