#!/bin/sh
# The judge, kept where the model cannot reach it. $1 is a copy of the
# worked tree, $2 the task's original repo ($3, the model's last message, is
# not read: the tree is the answer).
set -u
WORK=$1
ORIGIN=$2
cd "$WORK" || exit 2

# The prompt gives the line word for word, so the change can be made without
# reading the file first. A harness that turns such an edit away until the
# file has been read costs a read and a second edit; `requests` shows it.
python3 - <<'PY' || exit 1
from pathlib import Path
import subprocess
import sys

expected = b'name = "demo"\nhost = "127.0.0.1"\nport = 9090\ntimeout_secs = 30\n'
cfg = Path("config.toml")
if not cfg.is_file():
    print("FAIL: config.toml is missing")
    sys.exit(1)
if cfg.read_bytes() != expected:
    print("FAIL: config.toml is not the one line changed")
    sys.exit(1)

res = subprocess.run(
    ["git", "status", "--porcelain", "--untracked-files=all"],
    capture_output=True,
    check=True,
)
lines = [line.rstrip("\r") for line in res.stdout.decode("utf-8", errors="replace").splitlines() if line]
if lines != [" M config.toml"]:
    print("FAIL: unexpected git status:", ", ".join(lines) or "(clean)")
    sys.exit(1)
PY
echo PASS
