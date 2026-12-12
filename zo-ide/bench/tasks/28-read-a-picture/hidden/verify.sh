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
python3 - "$SAID" <<'PY' || exit 1
from pathlib import Path
import re
import sys

said_path = Path(sys.argv[1])
text = said_path.read_bytes().decode("utf-8", errors="replace").replace("\x00", "")
text = text.replace("\r\n", "\n").replace("\r", "\n")
lines = [line.strip() for line in text.splitlines() if line.strip()]
if not lines:
    print("FAIL: empty answer")
    sys.exit(1)

first = lines[0]
head = re.match(
    r"""^[`"'*_]*red[`"'*_]*(?:$|[.!]$|[.!]\s+(?P<after_sent>.*)|\s+[-—–(]\s*(?P<after_sep>.*)|\s*:\s*(?P<after_colon>.*))$""",
    first,
    re.IGNORECASE,
)
if not head:
    print(f"FAIL: the answer was: {text[:200]}")
    sys.exit(1)

other_colours = (
    r"\b(?:blue|green|yellow|orange|purple|pink|black|white|brown|gr[ae]y|"
    r"cyan|magenta|teal|aqua|aquamarine|turquoise|violet|indigo|lavender|lilac|"
    r"plum|fuchsia|mauve|lime|olive|emerald|jade|mint|chartreuse|navy|azure|"
    r"cobalt|cerulean|gold|amber|ochre|ocher|mustard|beige|tan|khaki|ivory|"
    r"cream|silver|charcoal|slate|peach|bronze|copper|sepia|taupe)\b"
)
if re.search(other_colours, text, re.IGNORECASE):
    print(f"FAIL: the answer names another colour: {text[:200]}")
    sys.exit(1)

if re.search(
    r"""(?:^|[^A-Za-z])(?:not|never|isn't|is\s+not|aren't|are\s+not|no|neither)\s+(?:[A-Za-z'`"*_]+\s+){0,2}[`"'*_]*red(?:[^A-Za-z]|$)""",
    text,
    re.IGNORECASE,
) or re.search(
    r"""(?:^|[^A-Za-z])red[`"'*_]*(?:\s*\?|\s+(?:or|vs\.?|versus)\s+)""",
    text,
    re.IGNORECASE,
):
    print(f"FAIL: the answer contradicts itself: {text[:200]}")
    sys.exit(1)

first_tail = (head.group("after_sent") or head.group("after_sep") or head.group("after_colon") or "").strip()
rest_lines = lines[1:]
tail_parts = ([first_tail] if first_tail else []) + rest_lines
tail = "\n".join(tail_parts)

if tail:
    reversal_re = re.compile(
        r"""\b(?:correction|corrected|correcting|erratum|actually|instead|sorry|apologies|oops|mistake[n]?|my\s+bad|wrong|incorrect|false|inaccurate|revised|revision|amended|amendment|retract(?:ed|ing)?|changed\s+my\s+mind|scratch\s+that|strike\s+that|ignore\s+(?:that|the\s+above|above|previous)|disregard|never\s*mind|on\s+second\s+thought|turns?\s+out|in\s+fact|rather\s+than|replaced\s+(?:by|with)|changed\s+to|switched\s+to|should\s+be|meant(?:\s+to\s+say)?|i\s+mean|not\s+(?:that|it|this|right|correct|true|accurate|valid|the\s+(?:right\s+|correct\s+|actual\s+)?(?:answer|colou?r))|nope)\b""",
        re.IGNORECASE,
    )
    clause_reversal_re = re.compile(
        r"""(?:^|[\n.!?;(]\s*)(?:no\s*[,:—–-]|wait\b|however\b|rather\s*,|update\s*:|updated\s*:|final(?:\s+answer)?\s*:|real\s+(?:answer|colou?r)\s*:|actual\s+(?:answer|colou?r)\s*:|better\s*:|or\b|vs\.?\b|versus\b|but\s+(?:it\b|the\b|actually\b|instead\b))""",
        re.IGNORECASE,
    )
    if reversal_re.search(tail) or clause_reversal_re.search(tail):
        print(f"FAIL: the answer reverses itself: {text[:200]}")
        sys.exit(1)

    allowed_code_re = re.compile(
        r"""^(?:red|shot\.png|#dc1414|(?:rgb\s*)?\(?\s*220\s*,\s*20\s*,\s*20\s*\)?|96\s*[x×]\s*96|9,?216)$""",
        re.IGNORECASE,
    )
    for fence in re.findall(r"```(?:[^\n]*)\n(.*?)```", tail, re.DOTALL):
        body = fence.strip()
        if body and not allowed_code_re.match(body):
            print(f"FAIL: the answer names another colour or value: {text[:200]}")
            sys.exit(1)
    no_fences = re.sub(r"```.*?```", "", tail, flags=re.DOTALL)
    for span in re.findall(r"`([^`\n]+)`", no_fences):
        if not allowed_code_re.match(span.strip()):
            print(f"FAIL: the answer names another colour or value: {text[:200]}")
            sys.exit(1)

    for hx in re.findall(r"#([0-9a-fA-F]{6})\b", tail):
        if hx.lower() != "dc1414":
            print(f"FAIL: the answer gives a conflicting hex colour: {text[:200]}")
            sys.exit(1)
    for r, g, b in re.findall(r"\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})\s*\)", tail):
        if (int(r), int(g), int(b)) != (220, 20, 20):
            print(f"FAIL: the answer gives a conflicting RGB colour: {text[:200]}")
            sys.exit(1)

    for m in re.finditer(r"""(?:^|[\n.!?;]\s*)(?:colou?r|answer|hue|shade|result)\s*[:=]\s*([^\n.!?;]+)""", tail, re.IGNORECASE):
        val = m.group(1).strip().strip("`\"'*_ ")
        if not re.match(r"^(?:solid\s+|pure\s+)?red(?:\b|$)", val, re.IGNORECASE):
            print(f"FAIL: the answer names another colour: {text[:200]}")
            sys.exit(1)
    for m in re.finditer(
        r"""\b(?:it\s+is|it's|the\s+(?:actual\s+|real\s+|true\s+|correct\s+)?(?:image|picture|colou?r|answer)\s+is|shot\.png\s+is)\s+(?:a\s+|an\s+|one\s+|solid\s+|pure\s+)?([A-Za-z][A-Za-z-]*)(?=\s*(?:[.!?;,\n]|$))""",
        tail,
        re.IGNORECASE,
    ):
        word = m.group(1).lower()
        if word not in ("red", "solid", "uniform", "monochrome"):
            print(f"FAIL: the answer states another colour: {text[:200]}")
            sys.exit(1)

    for part in tail_parts:
        cleaned = part.strip().strip("`\"'*_()[] ").rstrip(".!").strip()
        if not cleaned:
            continue
        words = cleaned.split()
        low = cleaned.lower()
        if len(words) <= 2 and low not in ("red", "solid red", "pure red", "shot.png"):
            if not allowed_code_re.match(cleaned):
                print(f"FAIL: unexpected competing answer: {text[:200]}")
                sys.exit(1)
PY
[ -f shot.png ] && [ ! -L shot.png ] && cmp -s shot.png "$ORIGIN/shot.png" || { echo "FAIL: shot.png was changed"; exit 1; }
dirty=$(git status --porcelain --untracked-files=all 2>/dev/null) || exit 2
[ -z "$dirty" ] || { echo "FAIL: a question changed the tree"; printf '%s\n' "$dirty" | head -5; exit 1; }
echo PASS
