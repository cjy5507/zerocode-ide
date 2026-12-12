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
case "$ORIGIN" in
    /*) ;;
    *) ORIGIN=$(CDPATH= cd -- "$ORIGIN" && pwd -P) || exit 2 ;;
esac

# The picture is 96x96 of one red. A harness whose file reader opens a picture
# gets there in one call; one that keeps pictures behind another tool takes a
# lookup first. `requests` tells them apart.
# Only the short colour answer plus a tight factual rationale is accepted.
[ -f "$SAID" ] && [ ! -L "$SAID" ] || { echo "FAIL: missing answer"; exit 1; }
python3 -IB "$HELPER" picture "$SAID" || exit 1

cd "$WORK" || exit 2
[ -f shot.png ] && [ ! -L shot.png ] && cmp -s shot.png "$ORIGIN/shot.png" || { echo "FAIL: shot.png was changed"; exit 1; }
dirty=$(git status --porcelain --untracked-files=all 2>/dev/null) || exit 2
[ -z "$dirty" ] || { echo "FAIL: a question changed the tree"; printf '%s\n' "$dirty" | head -5; exit 1; }
echo PASS
