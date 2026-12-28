#!/bin/bash
# Sign a window or a test program built here as the installed window is signed:
# the Computer Use helper answers nothing else (CallerGate.swift). With --run it
# starts too, which is how `just shell` uses it (cargo's `runner`); a window that
# could not be signed starts all the same, without Computer Use.
set -euo pipefail
SIGNING_DIR=$(cd "$(dirname "$0")" && pwd)
sign() {
  local fingerprint keys signed=0
  fingerprint=$(bash "$SIGNING_DIR/ensure-local-identity.sh") && keys=$(mktemp) || return
  # As in sign-app-bundle.sh: without a Team ID, Chromium's library loads only
  # with library validation off.
  plutil -insert 'com\.apple\.security\.cs\.disable-library-validation' -bool true -o "$keys" \
    "$SIGNING_DIR/../../crates/zerocode-shell/app.entitlements.plist" &&
    codesign --force --options runtime --entitlements "$keys" --sign "$fingerprint" --timestamp=none \
      --identifier dev.zerocode.app "$1" || signed=$?
  rm -f "$keys"
  return "$signed"
}
if [ "${1:-}" = --run ]; then
  shift
  sign "$1" || echo "not signed, so Computer Use will not answer it: $1" >&2
  exec "$@"
fi
sign "${1:?usage: sign-as-window.sh [--run] program [argument...]}"
