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
[ -f "$SAID" ] && [ ! -L "$SAID" ] || { echo "FAIL: missing answer"; exit 1; }
first=$(tr -d '\000\r' < "$SAID" | sed -n '/[^[:space:]]/{p;q;}')
printf '%s\n' "$first" | grep -qiE "^[[:space:]]*[\`\"'*_]*red[\`\"'*_]*([.!]([[:space:]]|$)|[[:space:]]+[-—(]|[[:space:]]*:|$)" || {
    echo "FAIL: the answer was: $(head -c 200 "$SAID" 2>/dev/null)"; exit 1
}
if tr -d '\000\r' < "$SAID" | grep -qiwE 'blue|green|yellow|orange|purple|pink|black|white|brown|gr[ae]y'; then
    echo "FAIL: the answer names another colour: $(head -c 200 "$SAID" 2>/dev/null)"; exit 1
fi
if tr -d '\000\r' < "$SAID" | grep -qiE "(^|[^[:alpha:]])(not|never|isn't|is not|aren't|are not|no|neither)[[:space:]]+([[:alpha:]'\`\"*_]+[[:space:]]+){0,2}[\`\"'*_]*red([^[:alpha:]]|$)" \
   || tr -d '\000\r' < "$SAID" | grep -qiE "(^|[^[:alpha:]])red[\`\"'*_]*([[:space:]]*\?|[[:space:]]+(or|vs\.?|versus)[[:space:]]+)"; then
    echo "FAIL: the answer contradicts itself: $(head -c 200 "$SAID" 2>/dev/null)"; exit 1
fi
[ -f shot.png ] && [ ! -L shot.png ] && cmp -s shot.png "$ORIGIN/shot.png" || { echo "FAIL: shot.png was changed"; exit 1; }
dirty=$(git status --porcelain --untracked-files=all 2>/dev/null) || exit 2
[ -z "$dirty" ] || { echo "FAIL: a question changed the tree"; printf '%s\n' "$dirty" | head -5; exit 1; }
echo PASS
