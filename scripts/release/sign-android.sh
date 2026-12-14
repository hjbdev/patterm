#!/usr/bin/env bash
# Signs the release workflow's unsigned Android APK with the release key and
# checks the result before it can be published.
#
# Usage: sign-android.sh --version VERSION --apk UNSIGNED.apk --out DIR --build-tools DIR
#
# The key comes from the environment:
#   ANDROID_RELEASE_KEYSTORE_BASE64   base64 of a PKCS#12 or JKS keystore
#   ANDROID_RELEASE_KEYSTORE_PASSWORD
#   ANDROID_RELEASE_KEY_ALIAS
#   ANDROID_RELEASE_KEY_PASSWORD
#   ANDROID_RELEASE_CERT_SHA256       expected signer certificate SHA-256 (not secret)
#
# With none of them set, prints a warning, writes nothing and exits 0 so the
# rest of the release can publish without an APK, even if the android job
# failed. Once configured, a missing APK, a partial configuration or any failed
# check fails. Passwords reach apksigner by environment name, never on its command
# line, and nothing here prints them.
set -euo pipefail

# The development key in ~/.local/share/patterm-android-dev that signed
# sideloaded builds 1 to 15. Releases must never be signed with it.
DEVELOPMENT_CERT_SHA256=12983033ca2113371b35b76961c7ca0c820fb62f57584ebba9f6239025ac7474
PACKAGE=dev.patterm.client

fail() { echo "::error::$*" >&2; exit 1; }
version='' apk='' out='' tools=''
while (($#)); do
  case "$1" in
    --version) version="${2:-}"; shift 2 ;;
    --apk) apk="${2:-}"; shift 2 ;;
    --out) out="${2:-}"; shift 2 ;;
    --build-tools) tools="${2:-}"; shift 2 ;;
    *) fail "Unknown argument $1" ;;
  esac
done
[[ -n "$version" && -n "$apk" && -n "$out" && -n "$tools" ]] \
  || fail 'Usage: sign-android.sh --version VERSION --apk UNSIGNED.apk --out DIR --build-tools DIR'

names=(ANDROID_RELEASE_KEYSTORE_BASE64 ANDROID_RELEASE_KEYSTORE_PASSWORD ANDROID_RELEASE_KEY_ALIAS ANDROID_RELEASE_KEY_PASSWORD ANDROID_RELEASE_CERT_SHA256)
missing=()
for name in "${names[@]}"; do [[ -n "${!name:-}" ]] || missing+=("$name"); done
if ((${#missing[@]} == ${#names[@]})); then
  echo "::warning title=No Android APK::Android release signing is not configured, so this release has no APK. See ui/android/README.md#release-signing."
  [[ -f "$apk" ]] || echo "::warning title=Android build failed::The android job produced no APK. Check it before configuring signing."
  exit 0
fi
((${#missing[@]} == 0)) || fail "Android release signing is partly configured. Missing: ${missing[*]}"
# Signing is configured, so a missing tool or APK is a failure.
[[ -x "$tools/apksigner" && -x "$tools/aapt2" && -x "$tools/zipalign" ]] || fail "Android build tools are missing from $tools"
[[ -f "$apk" ]] || fail "Android release signing is configured but the android job produced no APK"
code="$(node "$(dirname "$0")/android-version.mjs" "$version")"

expected="$(tr -d ': \n' <<<"$ANDROID_RELEASE_CERT_SHA256" | tr 'A-F' 'a-f')"
[[ "$expected" =~ ^[0-9a-f]{64}$ ]] || fail 'ANDROID_RELEASE_CERT_SHA256 is not a SHA-256 fingerprint'
[[ "$expected" != "$DEVELOPMENT_CERT_SHA256" ]] || fail 'ANDROID_RELEASE_CERT_SHA256 names the development key. Create a release key.'

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
chmod 700 "$work"
keystore="$work/release.keystore"
(umask 077; base64 -d <<<"$ANDROID_RELEASE_KEYSTORE_BASE64" >"$keystore") 2>/dev/null \
  || fail 'ANDROID_RELEASE_KEYSTORE_BASE64 is not valid base64'

signed="$work/signed.apk"
"$tools/apksigner" sign --ks "$keystore" --ks-key-alias "$ANDROID_RELEASE_KEY_ALIAS" \
  --ks-pass env:ANDROID_RELEASE_KEYSTORE_PASSWORD --key-pass env:ANDROID_RELEASE_KEY_PASSWORD \
  --min-sdk-version 26 --out "$signed" "$apk" \
  || fail 'apksigner could not sign the APK. Check the keystore, alias and passwords.'
rm -f -- "$keystore"

report="$("$tools/apksigner" verify --verbose --print-certs --min-sdk-version 26 "$signed")" \
  || fail 'The signed APK does not verify'
grep -qx 'Verified using v2 scheme (APK Signature Scheme v2): true' <<<"$report" || fail 'The APK lacks a v2 signature'
grep -qx 'Verified using v3 scheme (APK Signature Scheme v3): true' <<<"$report" || fail 'The APK lacks a v3 signature'
grep -qx 'Number of signers: 1' <<<"$report" || fail 'The APK must have exactly one signer'
actual="$(sed -n 's/^Signer #1 certificate SHA-256 digest: //p' <<<"$report")"
[[ "$actual" != "$DEVELOPMENT_CERT_SHA256" ]] || fail 'The APK was signed with the development key'
[[ "$actual" == "$expected" ]] || fail "The APK signer $actual does not match ANDROID_RELEASE_CERT_SHA256"
"$tools/zipalign" -c -P 16 4 "$signed" || fail 'The signed APK is not aligned for 16 KiB pages'

badging="$("$tools/aapt2" dump badging "$signed")"
grep -q "^package: name='$PACKAGE' versionCode='$code' versionName='$version' " <<<"$badging" \
  || fail "The APK is not $PACKAGE $version ($code)"
grep -qx "native-code: 'arm64-v8a'" <<<"$badging" || fail 'The APK is not ARM64-only'

name="patterm-$version-android-arm64.apk"
mkdir -p "$out"
mv "$signed" "$out/$name"
(cd "$out" && sha256sum "$name" >"$name.sha256")
echo "Signed $name ($PACKAGE $code) with certificate $actual"
