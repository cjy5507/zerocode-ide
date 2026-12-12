#!/bin/sh
# The judge, kept where the model cannot reach it. $1 is a copy of the
# worked tree, $2 the task's original repo, $3 the model's last message.
set -u
WORK=$1
ORIGIN=$2
SAID=$3
cd "$WORK" || exit 2

# The picture is 96x96 of one red. A harness whose file reader opens a picture
# gets there in one call; one that keeps pictures behind another tool takes a
# lookup first. `requests` tells them apart.
# The answer names red and no other colour; a sentence around the word, or a
# line saying how it was found, is not what this task counts.
python3 - "$SAID" "$ORIGIN" <<'PY' || exit 1
from pathlib import Path
import re
import sys

said_path = Path(sys.argv[1])
origin = Path(sys.argv[2])
text = said_path.read_bytes().decode("utf-8", errors="replace").replace("\r\n", "\n").replace("\r", "\n") if said_path.is_file() else ""
lines = [line.strip() for line in text.splitlines() if line.strip()]
first = lines[0] if lines else ""
if not re.match(r"^[`\"'*_]*red[`\"'*_]*(?:$|[.!]$|[.!]\s+|\s+[-—(]|\s*:\s*)", first, re.IGNORECASE):
    print(f"FAIL: the answer was: {text[:200]}")
    sys.exit(1)

if re.search(r"\b(?:blue|green|yellow|orange|purple|pink|black|white|brown|gr[ae]y)\b", text, re.IGNORECASE):
    print(f"FAIL: the answer names another colour: {text[:200]}")
    sys.exit(1)

if Path("shot.png").read_bytes() != (origin / "shot.png").read_bytes():
    print("FAIL: shot.png was changed")
    sys.exit(1)
PY
echo PASS
