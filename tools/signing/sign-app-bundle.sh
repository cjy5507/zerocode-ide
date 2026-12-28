#!/bin/bash
# Sign a whole ZeroCode.app inside-out with this machine's stable local identity
# so every bundle macOS attributes a TCC grant to — above all dev.zerocode.app,
# the ScreenCapture *responsible* process — keeps one code requirement across
# rebuilds. An adhoc app changes its cdhash every build, so its Screen Recording
# grant (the "ZeroCode" row) breaks on each install; a leaf-pinned requirement
# survives. Falls back to adhoc, aloud, when no local identity can be made.
set -euo pipefail
SIGNING_DIR=$(cd "$(dirname "$0")" && pwd)
app=${1:?usage: sign-app-bundle.sh ZeroCode.app}

fingerprint=$(bash "$SIGNING_DIR/ensure-local-identity.sh" || true)
[ -n "$fingerprint" ] ||
  echo 'ZeroCode identity=adhoc: local signing unavailable; a rebuilt app needs ScreenCapture re-grant' >&2

# Hardened runtime on every one of them: no other program's library is loaded
# into a process that holds the person's grants. It also turns on library
# validation, which admits only libraries signed by Apple or by the process's
# own Team ID, and a self-signed identity (adhoc too) has none: the shell once
# rejected its own Chromium Embedded Framework at dlopen and exited before the
# window (1.3.11, 09-09). So whatever loads that framework is signed here with
# library validation off, and the window with a constraint in its place: Apple's
# libraries and this one framework, by its hash. A Developer ID re-sign has a
# Team ID and leaves validation on.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
loads_chromium() { # ENTITLEMENTS -> the same, for a signer without a Team ID
  local local_copy
  local_copy="$work/$(basename "$1")"
  cp "$SIGNING_DIR/../../crates/zerocode-shell/$1" "$local_copy" &&
    /usr/libexec/PlistBuddy -c 'Add :com.apple.security.cs.disable-library-validation bool true' "$local_copy" >/dev/null &&
    printf '%s\n' "$local_copy"
}
only_library() { # SIGNED-FRAMEWORK -> the constraint that admits it and no other
  local hash rule="$work/library-constraint.plist"
  hash=$(codesign --display --verbose=4 "$1" 2>&1 | sed -n 's/^CDHash=//p')
  [[ "$hash" =~ ^[0-9a-f]{40}$ ]] || { echo "no single CDHash on $1: $hash" >&2; return 1; }
  hash=$(xxd -r -p <<<"$hash" | base64) &&
    printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>' \
      "<plist version=\"1.0\"><dict><key>cdhash</key><data>$hash</data></dict></plist>" >"$rule" &&
    printf '%s\n' "$rule"
}
sign_bundle() { # APP-OR-EXE  [BUNDLE-ID]  [ENTITLEMENTS]  [LIBRARY-CONSTRAINT]
  local path=$1 id=${2:-} entitlements=${3:-} library=${4:-} generation requirement
  local extra=(--force --options runtime)
  [ -z "$entitlements" ] || extra+=(--entitlements "$entitlements")
  [ -z "$library" ] || extra+=(--library-constraint "$library" --enforce-constraint-validity)
  if [ -z "$fingerprint" ]; then
    codesign "${extra[@]}" --sign - "$path"
  elif [ -n "$id" ]; then
    requirement="=designated => identifier \"$id\" and certificate leaf = H\"$fingerprint\""
    # What macOS records with a grant: this generation or a later one.
    generation=$(/usr/libexec/PlistBuddy -c 'Print :ZeroCodeGrantGeneration' "$path/Contents/Info.plist" 2>/dev/null || true)
    [ -z "$generation" ] || requirement+=" and info[ZeroCodeGrantGeneration] >= \"$generation\""
    codesign "${extra[@]}" --sign "$fingerprint" --timestamp=none --requirements "$requirement" "$path"
  else
    codesign "${extra[@]}" --sign "$fingerprint" --timestamp=none "$path"
  fi
}
bundle_id() { /usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$1/Contents/Info.plist"; }

# Inside-out: nested code first, then the sealing outer app.
app_entitlements="$SIGNING_DIR/../../crates/zerocode-shell/app.entitlements.plist"
app_library=
framework="$app/Contents/Frameworks/Chromium Embedded Framework.framework"
if [ -d "$framework" ]; then
  app_entitlements=$(loads_chromium app.entitlements.plist)
  cef_entitlements=$(loads_chromium chromium.entitlements.plist)
  # CEF's Libraries directory is not discovered by codesign --deep.
  while IFS= read -r -d '' binary; do
    case "$(file -b "$binary")" in
      *Mach-O*) sign_bundle "$binary" ;;
    esac
  done < <(find "$framework" -type f -print0)
  sign_bundle "$framework"
  app_library=$(only_library "$framework")
  for name in 'ZeroCode Helper' 'ZeroCode Helper (GPU)' 'ZeroCode Helper (Renderer)' 'ZeroCode Helper (Plugin)' 'ZeroCode Helper (Alerts)'; do
    helper="$app/Contents/Frameworks/$name.app"
    [ -d "$helper" ] || { echo "missing Chromium helper: $helper" >&2; exit 1; }
    sign_bundle "$helper" "$(bundle_id "$helper")" "$cef_entitlements"
  done
fi
helper="$app/Contents/Resources/ZeroCode Computer Use.app"
[ -d "$helper" ] && sign_bundle "$helper" "$(bundle_id "$helper")"
for bin in zerocode-mirror zerocode-pick zerocode-cef-helper; do
  [ -f "$app/Contents/MacOS/$bin" ] && sign_bundle "$app/Contents/MacOS/$bin"
done
# zo rides as a bundle resource (tauri.release.conf.json bin/zo), where no
# nested-code walk looks for code: it left the linker adhoc, the one Mach-O a
# lane-built 1.3.48 carried unsigned by this identity.
zo="$app/Contents/Resources/bin/zo"
[ -f "$zo" ] && sign_bundle "$zo"
sign_bundle "$app" "$(bundle_id "$app")" "$app_entitlements" "$app_library"
codesign --verify --strict "$app"
# The package smoke's nested-code gate: every Mach-O signed like the app, and
# every nested executable started once from the signed bytes.
bash "$SIGNING_DIR/../../scripts/native-package-smoke.macos.sh" --nested "$app"
