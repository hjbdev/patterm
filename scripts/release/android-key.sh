#!/usr/bin/env bash
# Keeps the Android release key in Vaultwarden and copies it to the GitHub
# release environment. Run it through the justfile (`just` lists the recipes).
#
#   create          make a new release key and store it (refuses if one is stored)
#   import FILE [ALIAS]  store an existing keystore (prompts for its passwords)
#   show            check the stored key and print its metadata, never a secret
#   upload          send it to hjbdev/patterm's release environment, after checks
#
# Vaultwarden is the only permanent copy. One login item, named by
# PATTERM_ANDROID_VAULT_ITEM (default "Patterm Android release key"), holds:
#   username        key alias
#   password        keystore password
#   field key-password   key password (the keystore password for PKCS#12)
#   field cert-sha256    certificate SHA-256, not secret
#   notes           base64 of the keystore
# A key whose certificate could publish an email address or URL is refused
# (see check_public_cert).
# The keystore is decoded only into a private temporary directory that is
# removed on exit. Passwords travel through stdin, pipes and per-command
# environment variables, never command lines, and nothing here prints them.
# BW_SESSION stays in the environment, and a vault this run unlocked is locked
# again on exit.
set -euo pipefail
umask 077

REPO=hjbdev/patterm
# Every gh call names github.com, so GH_HOST or GH_REPO cannot send it elsewhere.
GH_REPO_ARG="github.com/$REPO"
unset GH_HOST GH_REPO
ENVIRONMENT=release
ITEM_NAME="${PATTERM_ANDROID_VAULT_ITEM:-Patterm Android release key}"
# Vaultwarden caps encrypted notes at 10,000 characters; 7,000 base64
# characters encrypt to about 9,400. A 4096-bit PKCS#12 key is about 5,700.
MAX_KEYSTORE_BASE64=7000
here="$(cd "$(dirname "$0")" && pwd)"
DEVELOPMENT_CERT_SHA256="$(sed -n 's/^DEVELOPMENT_CERT_SHA256=//p' "$here/sign-android.sh")"
[[ "$DEVELOPMENT_CERT_SHA256" =~ ^[0-9a-f]{64}$ ]] || { echo 'Cannot read the development certificate from sign-android.sh' >&2; exit 1; }
PACKAGE="$(sed -n 's/^PACKAGE=//p' "$here/sign-android.sh")"
[[ "$PACKAGE" =~ ^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$ ]] || { echo 'Cannot read the package name from sign-android.sh' >&2; exit 1; }

fail() { echo "error: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null || fail "$1 is not installed"; }
# KS_PASS and KEY_PASS reach keytool, and only keytool, through its environment.
# Its output is parsed, so pin it to English, in UTF-8 so aliases such as clé
# survive.
keytool() {
  LC_ALL=C.UTF-8 KS_PASS="${KS_PASS:-}" KEY_PASS="${KEY_PASS:-}" \
    command "${JAVA_HOME:+$JAVA_HOME/bin/}keytool" -J-Duser.language=en -J-Duser.country=US "$@"
}

work='' relock='' stored_id='' stored_ok=''
cleanup() {
  local status=$?
  if [[ -n "$work" ]]; then rm -rf -- "$work"; fi
  if [[ -n "$relock" ]]; then bw lock >/dev/null 2>&1 || true; fi
  if ((status != 0)) && [[ -n "$stored_id" && -z "$stored_ok" ]]; then
    echo "The key was stored in Vaultwarden as '$ITEM_NAME', but it did not read back correctly." >&2
    echo "Do not delete it or create another. Run 'just android-key-show' once Vaultwarden is reachable." >&2
    echo "Nothing was uploaded, so if show reports the item damaged, deleting it by hand and creating a new key is safe." >&2
  fi
}
trap cleanup EXIT
make_work() {
  local base="${XDG_RUNTIME_DIR:-}"
  [[ -n "$base" && -d "$base" && -w "$base" ]] || base="${TMPDIR:-/tmp}"
  work="$(mktemp -d "$base/patterm-android-key.XXXXXX")"
  chmod 700 "$work"
}

# Puts a working session key in BW_SESSION (environment only), logging in or
# unlocking as bw status requires. The key is captured with --raw, never
# printed, and a vault this run opened is locked again on exit.
bw_session() {
  need bw; need jq
  local status
  status="$(bw status | jq -r .status)"
  [[ "$status" != unlocked || -n "${BW_SESSION:-}" ]] || status=locked
  case "$status" in
    unlocked) ;;
    locked) relock=1; BW_SESSION="$(bw unlock --raw)" ;;
    unauthenticated) relock=1; BW_SESSION="$(bw login --raw)" ;;
    *) fail "Unexpected Vaultwarden status '$status'" ;;
  esac
  [[ -n "${BW_SESSION:-}" ]] || fail 'Vaultwarden did not unlock'
  export BW_SESSION
  bw sync >/dev/null
}

# Prints the id of the one item named ITEM_NAME, nothing if there is none, and
# fails if the name is ambiguous.
item_id() {
  local ids count
  ids="$(bw list items --search "$ITEM_NAME" | jq -r --arg name "$ITEM_NAME" '.[] | select(.name == $name) | .id')"
  count="$(grep -c . <<<"$ids" || true)"
  ((count <= 1)) || fail "Vaultwarden has $count items named '$ITEM_NAME'. Keep one and delete the rest by hand."
  printf '%s' "$ids"
}

# The SHA-256 of the alias's own certificate, the first in its chain, which is
# the one apksigner reports as the signer.
fingerprint() { # keystore alias
  keytool -list -v -keystore "$1" -alias "$2" -storepass:env KS_PASS 2>/dev/null \
    | awk '/^[[:space:]]*SHA256: /{sub(/^[[:space:]]*SHA256: /, ""); print; exit}' | tr -d ': ' | tr 'A-F' 'a-f'
}

# Every signed APK carries the alias's certificate chain, so anything in it is
# published. Refuse a chain whose Owner or Issuer looks like it holds an email
# address, URL or host name, hides a value in hex or has an unnamed attribute,
# and any extension beyond the key identifiers, basic constraints and key
# usages: the others (alternative names, access locations, CRL points,
# policies) can hold addresses and URLs. A name that wraps onto another line or
# has quotes, escapes or control characters is refused too, and the only host
# name allowed is the app's own package name, exactly.
# keytool's own key, CN=Patterm Release, passes. Never prints what it found.
check_public_cert() { # keystore alias
  local dump names hosts oid
  dump="$(keytool -list -v -keystore "$1" -alias "$2" -storepass:env KS_PASS 2>/dev/null)" \
    || fail 'Could not read the certificate chain'
  # Every line from Owner up to Serial number, so a name keytool wraps is seen whole.
  names="$(awk '/^Owner: /{n=1} /^Serial number: /{n=0} n' <<<"$dump")"
  [[ -n "$names" ]] || fail 'Could not read the certificate names'
  if grep -qvE '^(Owner|Issuer): ' <<<"$names" || grep -qE '["\\]|[[:cntrl:]]' <<<"$names"; then
    fail 'The certificate has a name over several lines, or with quotes, escapes or control characters. Use a key named like CN=Patterm Release.'
  fi
  hosts="$(sed -E "s/(^|[^A-Za-z0-9.-])${PACKAGE//./\\.}($|[^A-Za-z0-9.-])/\1\2/g" <<<"$names")"
  if grep -qiE '@|://|emailaddress|1\.2\.840\.113549\.1\.9\.1|=#|(^|[ ,])OID\.' <<<"$names" \
    || grep -qiE '[a-z0-9-]\.[a-z]{2,}' <<<"$hosts"; then
    fail 'The certificate names an email address, URL or host, and every APK would publish it. Use a key named like CN=Patterm Release.'
  fi
  while read -r oid; do
    case "$oid" in
      2.5.29.14 | 2.5.29.35 | 2.5.29.19 | 2.5.29.15 | 2.5.29.37) ;;
      *) fail "The certificate has extension $oid, which can hold email addresses or URLs, and every APK would publish it. Use a key without it." ;;
    esac
  done < <(grep -oE 'ObjectId: [0-9.]+' <<<"$dump" | cut -d' ' -f2)
}

# Checks a keystore with KS_PASS and KEY_PASS in the environment and prints its
# certificate SHA-256.
check_keystore() { # keystore alias
  local keystore="$1" alias="$2" fp size type
  type="$(keytool -list -keystore "$keystore" -storepass:env KS_PASS 2>/dev/null | sed -n 's/^Keystore type: //p')" \
    || fail 'The keystore does not open with the keystore password'
  # keytool ignores -keypass for PKCS#12, so it cannot check a separate key
  # password there. Require the one it does check.
  case "$type" in
    PKCS12) [[ "$KEY_PASS" == "$KS_PASS" ]] || fail 'A PKCS#12 key password must be the keystore password' ;;
    JKS) ;;
    *) fail "Unsupported keystore type '$type'. Use PKCS#12 or JKS." ;;
  esac
  keytool -list -v -keystore "$keystore" -alias "$alias" -storepass:env KS_PASS 2>/dev/null \
    | grep -qx 'Entry type: PrivateKeyEntry' || fail "The keystore has no private key named '$alias'"
  keytool -certreq -keystore "$keystore" -alias "$alias" -storepass:env KS_PASS \
    -keypass:env KEY_PASS -file /dev/null >/dev/null 2>&1 \
    || fail 'The key does not open with the key password'
  check_public_cert "$keystore" "$alias"
  fp="$(fingerprint "$keystore" "$alias")"
  [[ "$fp" =~ ^[0-9a-f]{64}$ ]] || fail 'Could not read the certificate SHA-256'
  [[ "$fp" != "$DEVELOPMENT_CERT_SHA256" ]] || fail 'This is the development key. Releases need their own key.'
  size="$(base64 -w0 "$keystore" | wc -c)"
  ((size <= MAX_KEYSTORE_BASE64)) || fail "The keystore is $size characters in base64, over the $MAX_KEYSTORE_BASE64 that fit in a Vaultwarden note"
  printf '%s' "$fp"
}

# Reads the stored item into $work/release.keystore and the ITEM_* variables,
# then checks it. Prints nothing secret.
load_item() {
  local id="$1" item
  item="$(bw get item "$id")"
  ALIAS="$(printf '%s' "$item" | jq -j '.login.username // ""')"
  KS_PASS="$(printf '%s' "$item" | jq -j '.login.password // ""')"
  KEY_PASS="$(printf '%s' "$item" | jq -j '[.fields[]? | select(.name == "key-password") | .value] | if length == 1 then .[0] else "" end')"
  STORED_SHA256="$(printf '%s' "$item" | jq -j '[.fields[]? | select(.name == "cert-sha256") | .value] | if length == 1 then .[0] else "" end')"
  [[ -n "$ALIAS" && -n "$KS_PASS" && -n "$KEY_PASS" && -n "$STORED_SHA256" ]] \
    || fail "'$ITEM_NAME' is missing its alias, password, key-password or cert-sha256"
  printf '%s' "$item" | jq -j '.notes // ""' | base64 -d >"$work/release.keystore" 2>/dev/null \
    || fail "The notes of '$ITEM_NAME' are not a base64 keystore"
  unset item
  SHA256="$(check_keystore "$work/release.keystore" "$ALIAS")"
  [[ "$SHA256" == "$STORED_SHA256" ]] || fail "The stored cert-sha256 does not match the keystore ($SHA256)"
}

# Stores $work/release.keystore with ALIAS, KS_PASS and KEY_PASS as a new item,
# then reads it back and checks it.
store_item() {
  local fp="$1" id existing
  existing="$(item_id)"
  [[ -z "$existing" ]] || fail "Vaultwarden already has '$ITEM_NAME'. Nothing was changed."
  base64 -w0 "$work/release.keystore" >"$work/notes"
  id="$(ITEM_NAME="$ITEM_NAME" ALIAS="$ALIAS" FP="$fp" KS_PASS="$KS_PASS" KEY_PASS="$KEY_PASS" jq -n --rawfile notes "$work/notes" '{
      type: 1, name: env.ITEM_NAME, notes: $notes,
      login: {username: env.ALIAS, password: env.KS_PASS},
      fields: [{name: "key-password", value: env.KEY_PASS, type: 1},
               {name: "cert-sha256", value: env.FP, type: 0}]
    }' | bw encode | bw create item | jq -r .id)"
  [[ -n "$id" && "$id" != null ]] || fail 'Vaultwarden did not return the new item'
  stored_id="$id"
  rm -f -- "$work/release.keystore" "$work/notes"
  echo "Stored '$ITEM_NAME'. Reading it back to check it..." >&2
  load_item "$id"
  [[ "$SHA256" == "$fp" ]] || fail 'The stored key reads back with a different certificate'
  stored_ok=1
}

cmd_create() {
  need jq; bw_session; make_work
  local existing
  existing="$(item_id)"
  [[ -z "$existing" ]] || fail "Vaultwarden already has '$ITEM_NAME'. Use 'just android-key-show'."
  ALIAS=patterm-release
  KS_PASS="$(head -c 32 /dev/urandom | base64 -w0 | tr '+/' '-_')"
  KEY_PASS="$KS_PASS"
  keytool -genkeypair -keystore "$work/release.keystore" -storetype PKCS12 -alias "$ALIAS" \
    -keyalg RSA -keysize 4096 -validity 10000 -dname 'CN=Patterm Release' \
    -storepass:env KS_PASS -keypass:env KEY_PASS >/dev/null 2>&1 || fail 'keytool could not create the key'
  local fp
  fp="$(check_keystore "$work/release.keystore" "$ALIAS")"
  # Until the item reads back, this key exists only in $work. Failing here
  # loses nothing that was ever used: it signed nothing and went nowhere.
  store_item "$fp"
  echo "Stored a new release key in Vaultwarden as '$ITEM_NAME'."
  echo "Certificate SHA-256: $fp"
  echo "Next: just android-release-upload"
}

cmd_import() {
  local source="${1:-}" alias="${2:-}" aliases count
  [[ -n "$source" ]] || fail 'Usage: just android-key-import KEYSTORE [ALIAS]'
  [[ -f "$source" ]] || fail "$source does not exist"
  need jq
  IFS= read -rsp 'Keystore password: ' KS_PASS || true; echo >&2
  IFS= read -rsp 'Key password (Enter if the same): ' KEY_PASS || true; echo >&2
  [[ -n "$KS_PASS" ]] || fail 'The keystore password is empty'
  KEY_PASS="${KEY_PASS:-$KS_PASS}"
  make_work
  cp -- "$source" "$work/release.keystore"
  if [[ -z "$alias" ]]; then
    aliases="$(keytool -list -v -keystore "$work/release.keystore" -storepass:env KS_PASS 2>/dev/null \
      | awk '/^Alias name: /{a=substr($0,13)} /^Entry type: PrivateKeyEntry$/{print a}')" \
      || fail 'The keystore does not open with that password'
    count="$(grep -c . <<<"$aliases" || true)"
    ((count == 1)) || fail "The keystore has $count private keys. Name one: just android-key-import KEYSTORE ALIAS"
    alias="$aliases"
  fi
  ALIAS="$alias"
  local fp
  fp="$(check_keystore "$work/release.keystore" "$ALIAS")"
  bw_session
  store_item "$fp"
  echo "Stored '$ALIAS' from $source in Vaultwarden as '$ITEM_NAME'. The original file is unchanged."
  echo "Certificate SHA-256: $fp"
  echo "Next: just android-release-upload"
}

cmd_show() {
  need jq; bw_session; make_work
  local id; id="$(item_id)"
  [[ -n "$id" ]] || fail "Vaultwarden has no '$ITEM_NAME'. Run 'just android-key-create' or 'just android-key-import KEYSTORE'."
  load_item "$id"
  echo "Item:                '$ITEM_NAME' (opens with its passwords)"
  echo "Alias:               $ALIAS"
  echo "Certificate SHA-256: $SHA256"
  echo "Keystore size:       $(stat -c %s "$work/release.keystore") bytes"
}

# Prints the names of the repository's or an environment's variables or secrets.
names() { # variable|secret [environment]
  gh "$1" list --repo "$GH_REPO_ARG" ${2:+--env "$2"} --json name --jq '.[].name' \
    || fail "Could not list the ${1}s of $REPO${2:+ ($2)}"
}

# Prints the environment's certificate variable, lower-case hex, empty if unset.
cert_variable() {
  local value
  value="$(gh variable list --repo "$GH_REPO_ARG" --env "$ENVIRONMENT" --json name,value \
    --jq '.[] | select(.name == "ANDROID_RELEASE_CERT_SHA256") | .value')" \
    || fail "Could not read the variables of $REPO ($ENVIRONMENT)"
  tr -d ': \n' <<<"$value" | tr 'A-F' 'a-f'
}

cmd_upload() {
  need gh; need jq; bw_session; make_work
  local id current answer repo_names env_secrets
  id="$(item_id)"
  [[ -n "$id" ]] || fail "Vaultwarden has no '$ITEM_NAME'. Create or import the key first."
  load_item "$id"
  # Repository-level values would apply wherever the environment has none.
  repo_names="$(names variable)"
  repo_names+=$'\n'"$(names secret)"
  env_secrets="$(names secret "$ENVIRONMENT")"
  if grep -q '^ANDROID_RELEASE_' <<<"$repo_names"; then
    fail "$REPO has repository-level ANDROID_RELEASE_* variables or secrets. Keep them only in the $ENVIRONMENT environment; remove them by hand."
  fi
  current="$(cert_variable)"
  if [[ -n "$current" && "$current" != "$SHA256" ]]; then
    fail "$REPO ($ENVIRONMENT) already signs with $current. Replacing a release key breaks updates; delete it by hand if you really mean to."
  fi
  if [[ -z "$current" ]] && grep -q '^ANDROID_RELEASE_' <<<"$env_secrets"; then
    fail "$REPO ($ENVIRONMENT) has Android signing secrets but no ANDROID_RELEASE_CERT_SHA256, so the key they hold is unknown. Delete them by hand first."
  fi
  echo "Repository:          $REPO"
  echo "Environment:         $ENVIRONMENT"
  echo "Certificate SHA-256: $SHA256"
  read -rp "Type upload to set 4 secrets and 1 variable: " answer || true
  [[ "$answer" == upload ]] || fail 'Cancelled. Nothing was uploaded.'
  # The variable goes first: it names this key, so an interrupted upload can be
  # re-run, and no other key's secrets can be accepted alongside it. It is
  # created, never overwritten: if someone else created it since the check
  # above, the POST fails with a conflict and the value is checked again.
  if [[ -z "$current" ]] && ! gh api --hostname github.com --method POST \
    "repos/$REPO/environments/$ENVIRONMENT/variables" \
    -f name=ANDROID_RELEASE_CERT_SHA256 -f value="$SHA256" >/dev/null 2>&1; then
    echo "Could not create ANDROID_RELEASE_CERT_SHA256; checking whether it now exists..." >&2
  fi
  current="$(cert_variable)"
  [[ -n "$current" ]] || fail "$REPO ($ENVIRONMENT) has no ANDROID_RELEASE_CERT_SHA256. No secret was uploaded."
  [[ "$current" == "$SHA256" ]] \
    || fail "$REPO ($ENVIRONMENT) now signs with $current, not this key. Someone else uploaded first. No secret was uploaded."
  trap 'echo "Upload interrupted. Run just android-release-upload again to finish it." >&2' ERR
  base64 -w0 "$work/release.keystore" | gh secret set ANDROID_RELEASE_KEYSTORE_BASE64 --repo "$GH_REPO_ARG" --env "$ENVIRONMENT"
  printf '%s' "$KS_PASS" | gh secret set ANDROID_RELEASE_KEYSTORE_PASSWORD --repo "$GH_REPO_ARG" --env "$ENVIRONMENT"
  printf '%s' "$ALIAS" | gh secret set ANDROID_RELEASE_KEY_ALIAS --repo "$GH_REPO_ARG" --env "$ENVIRONMENT"
  printf '%s' "$KEY_PASS" | gh secret set ANDROID_RELEASE_KEY_PASSWORD --repo "$GH_REPO_ARG" --env "$ENVIRONMENT"
  trap - ERR
  echo "Uploaded. The next tagged release signs its APK with $SHA256."
}

case "${1:-}" in
  create) cmd_create ;;
  import) shift; cmd_import "$@" ;;
  show) cmd_show ;;
  upload) cmd_upload ;;
  *) fail 'Usage: android-key.sh create | import KEYSTORE [ALIAS] | show | upload' ;;
esac
