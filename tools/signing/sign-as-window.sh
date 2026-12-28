#!/bin/bash
# Sign a window or a test program built here as the installed window is signed:
# the Computer Use helper answers nothing else (CallerGate.swift). With --run it
# starts too, which is how `just shell` uses it (cargo's `runner`); a window that
# could not be signed starts all the same, without Computer Use.
set -euo pipefail
SIGNING_DIR=$(cd "$(dirname "$0")" && pwd)
sign() {
  local fingerprint
  fingerprint=$(bash "$SIGNING_DIR/ensure-local-identity.sh") &&
    codesign --force --sign "$fingerprint" --timestamp=none --identifier dev.zerocode.app "$1"
}
if [ "${1:-}" = --run ]; then
  shift
  sign "$1" || echo "not signed, so Computer Use will not answer it: $1" >&2
  exec "$@"
fi
sign "${1:?usage: sign-as-window.sh [--run] program [argument...]}"
