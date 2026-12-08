#!/bin/bash
# Rerun when zo_isolation.rs settings, env, or argv change; when the waits or
# probes in streaming_turn.rs:411-451,846-883 change; or when the provider HTTP
# client, the model catalog, or the bundled zo version changes.
set -euo pipefail
umask 077

if [[ ${1:-} == --observe ]]; then
    shift
    out=${BOT_ZO_MEASURE_DIR:?Cargo must start the observer}
    predicate='process == "kernel" AND (eventMessage CONTAINS " network-outbound " OR eventMessage CONTAINS " file-read")'
    /usr/bin/log stream --timeout 1m --level debug --style compact --predicate "$predicate" \
        > "$out/sandbox.log" 2> "$out/sandbox.stderr" &
    observer=$!
    # Each sandboxed parent waits for both of its control events before spawning Zo.
    proof_rc=0
    "$@" > "$out/proof.log" 2>&1 || proof_rc=$?
    early_exit=0
    kill -0 "$observer" 2>/dev/null || early_exit=1
    stream_rc=0
    wait "$observer" || stream_rc=$?
    printf '%s %s %s\n' "$proof_rc" "$stream_rc" "$early_exit" > "$out/observer-status"
    cat "$out/proof.log"
    exit "$proof_rc"
fi

if [[ $# != 1 || -z $1 ]]; then
    printf 'Usage: %s <checkout_dir>\n' "$0" >&2
    exit 2
fi
case "$(uname -sm)" in
    'Darwin arm64') tuple=AARCH64_APPLE_DARWIN ;;
    'Darwin x86_64') tuple=X86_64_APPLE_DARWIN ;;
    *) printf 'This measurement requires macOS.\n' >&2; exit 1 ;;
esac
script=$(cd -- "$(dirname -- "$0")" && pwd -P)/$(basename -- "$0")
cd -- "$1"
out=$(mktemp -d /tmp/measure-bots-zo.XXXXXXXX)
trap 'rm -rf -- "$out"' EXIT
out=$(cd -- "$out" && pwd -P)
# Cargo splits the runner into words. Use a path without spaces even when the
# checkout path has them. Observe only the test run, after compilation.
ln -s "$script" "$out/observe"
cargo_rc=0
zo line run --quiet --what 'stage-c1 bots isolation measurement' -- nice -n 15 env CARGO_INCREMENTAL=0 \
    "BOT_ZO_MEASURE_DIR=$out" "CARGO_TARGET_${tuple}_RUNNER=$out/observe --observe" \
    cargo test --manifest-path zo-ide/Cargo.toml -p zo-ide --test bots_zo_isolation_proof -- --nocapture \
    || cargo_rc=$?

python3 - "$out" "$cargo_rc" <<'PY'
from collections import defaultdict
from pathlib import Path
import re
import sys

out = Path(sys.argv[1])
cargo_rc = int(sys.argv[2])
print(f"Cargo proof exit code: {cargo_rc}", flush=True)
if not (out / "observer-status").exists():
    sys.exit("No counts: the Cargo runner did not record its exits.")
proof_rc, stream_rc, early_exit = map(int, (out / "observer-status").read_text().split())
print(f"Proof exit code: {proof_rc}; log stream exit code: {stream_rc}", flush=True)
stream = (out / "sandbox.log").read_text(errors="replace")
stderr = (out / "sandbox.stderr").read_text(errors="replace")
dropped = stream.count("Messages dropped") + stderr.count("Messages dropped")
print(f"Count source: live macOS log stream. Messages dropped: {dropped} notices.", flush=True)
if dropped:
    sys.exit("No counts: the live log reported dropped messages.")
if stream_rc or early_exit:
    sys.exit(f"No counts: the live log did not cover the complete proof.\n{stderr}")
if cargo_rc or proof_rc:
    sys.exit("No counts: the Cargo proof did not pass.")

cases = ["success", "keyed", "server-error", "rate-limit", "overloaded",
         "catalog-overloaded", "refusal", "redirect", "closed"]
proof = (out / "proof.log").read_text()
records = re.findall(
    r"^proof pid: case=([\w-]+) zo=(\d+) parent=(\d+) forbidden=127\.0\.0\.1:(\d+) person=(/.+)$",
    proof, re.M,
)
if ([row[0] for row in records] != cases
        or len({pid for _, zo, parent, _, _ in records for pid in (zo, parent)}) != 2 * len(cases)):
    sys.exit("No counts: missing, duplicate, or unexpected fixture PIDs.")

events = defaultdict(list)
for line in stream.splitlines():
    match = re.search(r"Sandbox: .+?\((\d+)\) deny\(\d+\) (network-outbound|file-read[\w-]*)(?:\s+(.*))?$", line)
    if match:
        pid, operation, target = match.groups()
        events[pid].append((operation, target or ""))

network_controls = file_controls = network_denials = file_denials = 0
for case, zo, parent, port, person in records:
    network_control = any(op == "network-outbound" and target.rsplit(":", 1)[-1] == port
                          for op, target in events[parent])
    file_control = any(op.startswith("file-read") and target == f"{person}/.zo/credentials.json"
                       for op, target in events[parent])
    network_controls += network_control
    file_controls += file_control
    # The profile denies reads under the fake home. Count any file-read denial
    # from Zo, even if macOS does not include a path in the event.
    network = [(op, target) for op, target in events[zo] if op == "network-outbound"]
    files = [(op, target) for op, target in events[zo] if op.startswith("file-read")]
    print(f"{case} (Zo PID {zo}): network-outbound: {len(network)} denials; file-read: {len(files)} denials."
          f" Parent controls: network-outbound {int(network_control)}/1; file-read {int(file_control)}/1.")
    for operation, target in network + files:
        print(f"  {operation}: {target}")
    if not (network_control and file_control):
        print(f"  Captured sandbox events for parent PID {parent}: {events[parent]!r}")
    network_denials += len(network)
    file_denials += len(files)

trials = len(cases)
print(f"Parent controls: {network_controls + file_controls}/{2 * trials} detected"
      f" (network-outbound {network_controls}/{trials}; file-read {file_controls}/{trials}).", flush=True)
if network_controls != trials or file_controls != trials:
    sys.exit("No counts: the live log did not capture both parent controls in every trial.")
print(f"Zo totals across {trials} trials: network-outbound: {network_denials} denials;"
      f" file-read: {file_denials} denials.", flush=True)
if network_denials or file_denials:
    sys.exit("Unexpected sandbox denials for Zo.")
PY
