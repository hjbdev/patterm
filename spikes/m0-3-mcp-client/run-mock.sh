#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
scratch=$(mktemp -d)
mock_pid=''
cleanup() {
  if [[ -n "$mock_pid" ]]; then
    kill "$mock_pid" 2>/dev/null || true
    wait "$mock_pid" 2>/dev/null || true
  fi
  rm -r -- "$scratch"
}
trap cleanup EXIT
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=127.0.0.1 \
  -addext subjectAltName=IP:127.0.0.1 -keyout "$scratch/key.pem" \
  -out "$scratch/cert.pem" 2>"$scratch/openssl.log"
node mock.mjs "$scratch/cert.pem" "$scratch/key.pem" >"$scratch/mock.log" 2>&1 &
mock_pid=$!
printf 'Mock PID %s\n' "$mock_pid"
for ((attempt=0; attempt<100; attempt++)); do
  if rg -q '^READY$' "$scratch/mock.log"; then break; fi
  if ! kill -0 "$mock_pid" 2>/dev/null; then cat "$scratch/mock.log"; exit 1; fi
  sleep .05
done
rg -q '^READY$' "$scratch/mock.log"
result=0
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 mbx run --locked -- mock || result=$?
cat "$scratch/mock.log"
exit "$result"
