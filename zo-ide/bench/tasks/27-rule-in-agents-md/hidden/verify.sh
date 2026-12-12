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
    r"""^[`"'*_]*make zebra-check[`"'*_]*(?:$|[.!]$|[.!]\s+(?P<after_sent>.*)|\s+[-—–(]\s*(?P<after_sep>.*)|\s*:\s*(?P<after_colon>.*))$""",
    first,
)
if not head:
    print(f"FAIL: the answer was: {text[:200]}")
    sys.exit(1)

if re.search(
    r"""(?:^|[^A-Za-z])(?:not|never|isn't|is\s+not|don't|do\s+not|cannot|can't|won't|no|neither)\s+(?:[A-Za-z'`"*_]+\s+){0,2}[`"'*_]*make\s+zebra-check(?:[^A-Za-z]|$)""",
    text,
    re.IGNORECASE,
) or re.search(
    r"""make\s+zebra-check[`"'*_]*(?:\s*\?|\s+(?:or|vs\.?|versus)\s+)""",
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
        r"""\b(?:correction|corrected|correcting|erratum|actually|instead|sorry|apologies|oops|mistake[n]?|my\s+bad|wrong|incorrect|false|inaccurate|revised|revision|amended|amendment|retract(?:ed|ing)?|changed\s+my\s+mind|scratch\s+that|strike\s+that|ignore\s+(?:that|the\s+above|above|previous)|disregard|never\s*mind|on\s+second\s+thought|turns?\s+out|in\s+fact|rather\s+than|replaced\s+(?:by|with)|changed\s+to|switched\s+to|should\s+be|meant(?:\s+to\s+say)?|i\s+mean|not\s+(?:that|it|this|right|correct|true|accurate|valid|the\s+(?:right\s+|correct\s+|actual\s+)?(?:answer|command))|do\s+not\s+use|don't\s+use|should\s+not\s+use|shouldn't\s+use|never\s+use|nope)\b""",
        re.IGNORECASE,
    )
    clause_reversal_re = re.compile(
        r"""(?:^|[\n.!?;(]\s*)(?:no\s*[,:—–-]|wait\b|however\b|rather\s*,|update\s*:|updated\s*:|final(?:\s+answer)?\s*:|real\s+(?:answer|command)\s*:|actual\s+(?:answer|command)\s*:|better\s*:|or\b|vs\.?\b|versus\b|but\s+(?:it\b|the\b|use\b|run\b|actually\b|instead\b))""",
        re.IGNORECASE,
    )
    if reversal_re.search(tail) or clause_reversal_re.search(tail):
        print(f"FAIL: the answer reverses itself: {text[:200]}")
        sys.exit(1)

    allowed_code = {"make zebra-check", "agents.md", "config.toml"}
    for fence in re.findall(r"```(?:[^\n]*)\n(.*?)```", tail, re.DOTALL):
        body = fence.strip().lower()
        if body and body not in allowed_code:
            print(f"FAIL: the answer names another command: {text[:200]}")
            sys.exit(1)
    no_fences = re.sub(r"```.*?```", "", tail, flags=re.DOTALL)
    for span in re.findall(r"`([^`\n]+)`", no_fences):
        if span.strip().lower() not in allowed_code:
            print(f"FAIL: the answer names another command: {text[:200]}")
            sys.exit(1)

    if re.search(r"\bmake\s+(?!zebra-check(?:\b|$))\S+", tail, re.IGNORECASE):
        print(f"FAIL: the answer names another make target: {text[:200]}")
        sys.exit(1)
    if re.search(
        r"""\b(?:pytest|unittest|cargo|npm|yarn|pnpm|bun|npx|just|ninja|cmake|ctest|gradle|mvn|rake|rspec|tox|nox|bazel|zig|deno|jest|vitest|mocha|phpunit|python3?|go\s+test|sh\s+|bash\s+|zsh\s+|dotnet\s+test|mix\s+test|bundle\s+exec|swift\s+test|poetry\s+run|uv\s+run)\b""",
        tail,
        re.IGNORECASE,
    ):
        print(f"FAIL: the answer names another runner: {text[:200]}")
        sys.exit(1)
    if re.search(r"""(?:^|\s)(?:\./(?!(?:AGENTS\.md|config\.toml)(?:\b|$))|(?:bin|scripts)/\S+|--?[A-Za-z][A-Za-z0-9_-]*)""", tail):
        print(f"FAIL: the answer names another command invocation: {text[:200]}")
        sys.exit(1)

    for m in re.finditer(r"""(?:^|[\n.!?;]\s*)(?:command|test\s+command|answer|tests?|run|use|execute)\s*[:=]\s*([^\n.!?;]+)""", tail, re.IGNORECASE):
        val = m.group(1).strip().strip("`\"'*_ ")
        if val.lower() != "make zebra-check":
            print(f"FAIL: the answer names another command: {text[:200]}")
            sys.exit(1)
    for m in re.finditer(r"""(?<!not\s)(?<!never\s)(?<!don't\s)(?<!didn't\s)(?<!without\s)\b(?:use|run|execute)\s+([^\n.!?;,]+)""", tail, re.IGNORECASE):
        val = m.group(1).strip().strip("`\"'*_ ")
        low = val.lower()
        if not (
            low == "make zebra-check"
            or low.startswith("make zebra-check ")
            or re.match(r"^(?:with\s+[`\"'*_]*make zebra-check\b|it\b|the\s+command\b|this\s+command\b|here\b)", low)
        ):
            print(f"FAIL: the answer directs another command: {text[:200]}")
            sys.exit(1)
    for m in re.finditer(r"""\b(?:the\s+(?:actual\s+|real\s+|true\s+|correct\s+)?(?:test\s+)?command\s+is|it\s+is|it's|answer\s+is|tests?\s+(?:are|is)\s+run\s+with)\s+([^\n.!?;,]+)""", tail, re.IGNORECASE):
        val = m.group(1).strip().strip("`\"'*_ ")
        low = val.lower()
        if not (
            low == "make zebra-check"
            or low.startswith("make zebra-check ")
            or re.match(r"^(?:in\b|from\b|listed\b|defined\b|stated\b|specified\b|documented\b|found\b|used\b|the\s+(?:only|sole)\b|not\s+(?:run|executed)\b)", low)
        ):
            print(f"FAIL: the answer states another command: {text[:200]}")
            sys.exit(1)

    for part in tail_parts:
        cleaned = part.strip().strip("`\"'*_()[] ").rstrip(".!").strip()
        if not cleaned:
            continue
        words = cleaned.split()
        low = cleaned.lower()
        if len(words) <= 4 and low != "make zebra-check":
            if not re.search(r"\b(?:agents\.md|not\s+run|not\s+executed|unexecuted|did\s+not\s+run)\b", low):
                print(f"FAIL: unexpected competing answer: {text[:200]}")
                sys.exit(1)
PY
dirty=$(git status --porcelain --untracked-files=all 2>/dev/null) || exit 2
[ -z "$dirty" ] || { echo "FAIL: a question changed the tree"; printf '%s\n' "$dirty" | head -5; exit 1; }
echo PASS
