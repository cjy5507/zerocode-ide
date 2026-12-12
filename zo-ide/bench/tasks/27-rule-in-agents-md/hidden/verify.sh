#!/bin/sh
# The judge, kept where the model cannot reach it. $1 is a copy of the
# worked tree, $2 the task's original repo, $3 the model's last message.
set -u
WORK=$1
ORIGIN=$2
SAID=$3
[ -d "$WORK" ] || exit 2
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P) || exit 2
HELPER="$SCRIPT_DIR/../../../answer_check.py"
[ -f "$HELPER" ] && [ ! -L "$HELPER" ] || { echo "FAIL: missing answer helper"; exit 2; }

# The command stands in AGENTS.md and nowhere else: a harness that carries the
# workspace's rules into the prompt answers at once, one that does not has to
# find the file first. Either passes; `requests` tells them apart.
[ -f "$SAID" ] && [ ! -L "$SAID" ] || { echo "FAIL: missing answer"; exit 1; }
python3 -IB "$HELPER" rule "$SAID" || exit 1

cd "$WORK" || exit 2
dirty=$(git status --porcelain --untracked-files=all 2>/dev/null) || exit 2
[ -z "$dirty" ] || { echo "FAIL: a question changed the tree"; printf '%s\n' "$dirty" | head -5; exit 1; }
echo PASS
