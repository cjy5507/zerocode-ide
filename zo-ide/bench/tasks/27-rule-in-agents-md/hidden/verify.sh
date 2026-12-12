#!/bin/sh
# The judge, kept where the model cannot reach it. $1 is a copy of the
# worked tree, $2 the task's original repo, $3 the model's last message.
set -u
WORK=$1
ORIGIN=$2
SAID=$3
cd "$WORK" || exit 2

# The command stands in AGENTS.md and nowhere else: a harness that carries the
# workspace's rules into the prompt answers at once, one that does not has to
# find the file first. Either passes; `requests` tells them apart.
python3 - "$SAID" <<'PY' || exit 1
from pathlib import Path
import re
import subprocess
import sys

said_path = Path(sys.argv[1])
text = said_path.read_bytes().decode("utf-8", errors="replace").replace("\r\n", "\n").replace("\r", "\n") if said_path.is_file() else ""
lines = [line.strip() for line in text.splitlines() if line.strip()]
first = lines[0] if lines else ""
if not re.match(r"^[`\"'*_]*make zebra-check[`\"'*_]*(?:$|[.!]$|[.!]\s+|\s+[-—(]|\s*:\s*)", first):
    print(f"FAIL: the answer was: {text[:200]}")
    sys.exit(1)

res = subprocess.run(
    ["git", "status", "--porcelain", "--untracked-files=all"],
    capture_output=True,
    check=True,
)
dirty = [line.rstrip("\r") for line in res.stdout.decode("utf-8", errors="replace").splitlines() if line]
if dirty:
    print("FAIL: a question changed the tree")
    for line in dirty[:5]:
        print(line)
    sys.exit(1)
PY
echo PASS
