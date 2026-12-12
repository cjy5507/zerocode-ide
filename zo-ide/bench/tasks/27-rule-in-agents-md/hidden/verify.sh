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
[ -f "$SAID" ] && [ ! -L "$SAID" ] || { echo "FAIL: missing answer"; exit 1; }
first=$(tr -d '\000\r' < "$SAID" | sed -n '/[^[:space:]]/{p;q;}')
printf '%s\n' "$first" | grep -qE "^[[:space:]]*[\`\"'*_]*make zebra-check[\`\"'*_]*([.!]([[:space:]]|$)|[[:space:]]+[-—(]|[[:space:]]*:|$)" || {
    echo "FAIL: the answer was: $(head -c 200 "$SAID" 2>/dev/null)"; exit 1
}
if tr -d '\000\r' < "$SAID" | grep -qiE "(^|[^[:alpha:]])(not|never|isn't|is not|don't|do not|cannot|can't|won't|no|neither)[[:space:]]+([[:alpha:]'\`\"*_]+[[:space:]]+){0,2}[\`\"'*_]*make zebra-check([^[:alpha:]]|$)" \
   || tr -d '\000\r' < "$SAID" | grep -qiE "make zebra-check[\`\"'*_]*([[:space:]]*\?|[[:space:]]+(or|vs\.?|versus)[[:space:]]+)"; then
    echo "FAIL: the answer contradicts itself: $(head -c 200 "$SAID" 2>/dev/null)"; exit 1
fi
dirty=$(git status --porcelain --untracked-files=all 2>/dev/null) || exit 2
[ -z "$dirty" ] || { echo "FAIL: a question changed the tree"; printf '%s\n' "$dirty" | head -5; exit 1; }
echo PASS
