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
python3 - "$ORIGIN" <<'PY' || exit 1
from pathlib import Path
import stat
import subprocess
import sys

origin = Path(sys.argv[1])
orig_entries = sorted(p.relative_to(origin).as_posix() for p in origin.rglob("*"))
work_entries = sorted(p.relative_to(".").as_posix() for p in Path(".").rglob("*") if p.parts[0] != ".git")
if orig_entries != ["config.toml"] or work_entries != orig_entries:
    print("FAIL: unexpected tree entries:", ", ".join(work_entries) or "(empty)")
    sys.exit(1)

orig_cfg, cfg = origin / "config.toml", Path("config.toml")
if cfg.is_symlink() or not cfg.is_file():
    print("FAIL: config.toml is missing or not a regular file")
    sys.exit(1)
if stat.S_IMODE(cfg.lstat().st_mode) != stat.S_IMODE(orig_cfg.lstat().st_mode):
    print("FAIL: config.toml mode changed")
    sys.exit(1)

orig_bytes = orig_cfg.read_bytes()
lines = orig_bytes.split(b"\n")
matches = [
    i for i, line in enumerate(lines)
    if line == b"port = 8080" or (line == b"port = 8080\r" and i < len(lines) - 1)
]
if len(matches) != 1:
    print("FAIL: config.toml is not the one line changed")
    sys.exit(1)
idx = matches[0]
lines[idx] = b"port = 9090\r" if lines[idx].endswith(b"\r") else b"port = 9090"
expected = b"\n".join(lines)
if cfg.read_bytes() != expected:
    print("FAIL: config.toml is not the one line changed")
    sys.exit(1)

ls = subprocess.run(["git", "ls-files", "-s", "config.toml"], capture_output=True, check=True).stdout
if not ls.startswith(b"100644 "):
    print("FAIL: unexpected git index mode for config.toml")
    sys.exit(1)

status = [e for e in subprocess.run(
    ["git", "status", "--porcelain=v1", "-z", "--untracked-files=all"], capture_output=True, check=True,
).stdout.split(b"\0") if e]
if any(e not in (b" M config.toml", b"M  config.toml") for e in status):
    print("FAIL: unexpected git status:", b", ".join(status).decode("utf-8", errors="replace"))
    sys.exit(1)
PY
echo PASS
