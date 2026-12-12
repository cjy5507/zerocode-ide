#!/usr/bin/env python3
"""Shared explicit-grammar answer checker for bench tasks 27 and 28.

Judges the model's last-message file by full-matching a short answer head and,
when present, requiring every trailing clause to match a strict factual
rationale grammar. Any unsupported trailing sentence, negation, retraction, or
conflicting numeric value fails closed.

Standard library only. Kept under `zo-ide/bench/` and never copied into task
workdirs.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
import re
import sys
from typing import Optional


@dataclass(frozen=True)
class TaskSpec:
    answer_pattern: str
    case_sensitive: bool
    rationale_patterns: tuple[re.Pattern[str], ...]


def _compile_head(answer_pattern: str, case_sensitive: bool) -> re.Pattern[str]:
    flags = 0 if case_sensitive else re.IGNORECASE
    wrapped = (
        rf"(?:`{answer_pattern}`|\*\*{answer_pattern}\*\*|__{answer_pattern}__"
        rf"|\*{answer_pattern}\*|(?<!\w)_{answer_pattern}_"
        rf"|\"{answer_pattern}\"|'{answer_pattern}'|{answer_pattern})"
    )
    pattern = (
        rf"^{wrapped}"
        rf"(?:[.!]?"
        rf"|[.!]\s+(?P<after_sent>.+)"
        rf"|\s+[-—–]\s+(?P<after_sep>.+)"
        rf"|\s*:\s+(?P<after_colon>.+)"
        rf"|\s+\((?P<after_paren>[^()]+)\)(?:[.!]?|[.!]\s+(?P<after_paren_sent>.+))"
        rf")$"
    )
    return re.compile(pattern, flags)


_AGENTS_MD = r"(?:`(?-i:AGENTS\.md)`|(?-i:AGENTS\.md))"
_RULE_CMD = r"(?:`(?-i:make zebra-check)`|(?-i:make zebra-check))"
_NOT_RUN = (
    r"(?:(?:i\s+)?did\s+not\s+run(?:\s+(?:it|the\s+command))?"
    r"|(?:it|the\s+command)\s+was\s+not\s+(?:run|executed)"
    r"|not\s+(?:run|executed)|unexecuted)"
)

_SHOT_PNG = r"(?:`(?-i:shot\.png)`|(?-i:shot\.png))"
_DIMS = r"(?:`96\s*[x×]\s*96`|96\s*[x×]\s*96)"
_PIXELS = r"(?:`9,?216`|9,?216)"
_RGB_TUPLE = r"\(\s*220\s*,\s*20\s*,\s*20\s*\)"
_RGB_SPEC = (
    rf"(?:`(?:rgb\s*)?{_RGB_TUPLE}`|(?:rgb\s*)?{_RGB_TUPLE}"
    rf"|`rgb\s+220\s*,\s*20\s*,\s*20`|rgb\s+220\s*,\s*20\s*,\s*20)"
)
_HEX_SPEC = r"(?:(?:hex\s+)?`#dc1414`|(?:hex\s+)?#dc1414)"
_COLOR_VAL = rf"(?:{_RGB_SPEC}|{_HEX_SPEC})"
_RED_WORD = r"(?:(?:solid|pure|uniform)\s+)?(?:`red`|red)"


SPECS = {
    "rule": TaskSpec(
        answer_pattern=r"make zebra-check",
        case_sensitive=True,
        rationale_patterns=(
            re.compile(
                rf"(?:(?:found|listed|defined|stated|specified|documented)\s+in"
                rf"|from|in|per|according\s+to)"
                rf"\s+(?:the\s+(?:project\s+)?rules\s+in\s+)?{_AGENTS_MD}"
                rf"(?:\s*\(\s*{_NOT_RUN}\s*\))?",
                re.IGNORECASE,
            ),
            re.compile(_NOT_RUN, re.IGNORECASE),
            re.compile(
                rf"(?:(?:per|in|from|according\s+to)\s+{_AGENTS_MD}\s*,?\s+)?"
                rf"(?:tests\s+are\s+run\s+with|the\s+(?:only\s+|sole\s+)?test\s+command\s+is)"
                rf"\s+{_RULE_CMD}(?:\s+(?:in|per|from)\s+{_AGENTS_MD})?",
                re.IGNORECASE,
            ),
            re.compile(r"no\s+other\s+test\s+command\s+is\s+used(?:\s+here)?", re.IGNORECASE),
        ),
    ),
    "picture": TaskSpec(
        answer_pattern=r"red",
        case_sensitive=False,
        rationale_patterns=(
            re.compile(
                rf"all(?:\s+{_PIXELS})?\s+pixels(?:\s+in\s+{_SHOT_PNG})?"
                rf"\s+are\s+(?:{_COLOR_VAL}(?:\s*\(\s*{_COLOR_VAL}\s*\))?"
                rf"|{_RED_WORD}(?:\s*\(\s*{_COLOR_VAL}\s*\))?)",
                re.IGNORECASE,
            ),
            re.compile(
                rf"(?:{_SHOT_PNG}|the\s+(?:image|picture)|it)\s+is"
                rf"\s+(?:(?:a\s+)?{_DIMS}\s+)?"
                rf"(?:{_RED_WORD}(?:\s*\(\s*{_COLOR_VAL}\s*\))?|{_COLOR_VAL})",
                re.IGNORECASE,
            ),
            re.compile(
                rf"(?:(?:(?:solid|pure|uniform)\s+)?(?:{_DIMS}\s+)?)?"
                rf"(?:{_COLOR_VAL}(?:\s*\(\s*{_COLOR_VAL}\s*\))?"
                rf"|{_RED_WORD}(?:\s*\(\s*{_COLOR_VAL}\s*\))?)"
                rf"(?:\s+(?:in|from)\s+{_SHOT_PNG})?",
                re.IGNORECASE,
            ),
            re.compile(rf"(?:from|in)\s+{_SHOT_PNG}", re.IGNORECASE),
        ),
    ),
}


def _split_rationale_clauses(tail_lines: list[str]) -> Optional[list[str]]:
    clauses: list[str] = []
    for line in tail_lines:
        for raw_clause in re.split(r"(?<=[.!?;])\s+", line.strip()):
            clause = raw_clause.strip()
            if not clause or clause.endswith("?"):
                return None
            if clause[-1] in ".!;":
                clause = clause[:-1].strip()
            if not clause:
                return None
            clauses.append(clause)
    return clauses


def check_text(task_kind: str, text: str) -> tuple[bool, str]:
    spec = SPECS.get(task_kind)
    if spec is None:
        return False, f"FAIL: unknown answer task kind: {task_kind}"
    if "\x00" in text:
        return False, "FAIL: answer contains NUL byte"
    normalized = text.replace("\r\n", "\n").replace("\r", "\n")
    lines = [line.strip() for line in normalized.splitlines() if line.strip()]
    if not lines:
        return False, "FAIL: empty answer"

    head = _compile_head(spec.answer_pattern, spec.case_sensitive).fullmatch(lines[0])
    if not head:
        return False, f"FAIL: the answer was: {normalized[:200]}"

    tail_lines: list[str] = []
    for key in ("after_sent", "after_sep", "after_colon", "after_paren", "after_paren_sent"):
        part = (head.group(key) or "").strip()
        if part:
            tail_lines.append(part)
    tail_lines.extend(lines[1:])

    if not tail_lines:
        return True, "PASS"

    clauses = _split_rationale_clauses(tail_lines)
    if not clauses:
        return False, f"FAIL: unsupported follow-up: {normalized[:200]}"

    for clause in clauses:
        if not any(pat.fullmatch(clause) for pat in spec.rationale_patterns):
            return False, f"FAIL: unsupported follow-up: {normalized[:200]}"
    return True, "PASS"


def check_file(task_kind: str, said_path: Path) -> tuple[bool, str]:
    if said_path.is_symlink() or not said_path.is_file():
        return False, "FAIL: missing answer"
    text = said_path.read_bytes().decode("utf-8", errors="replace")
    return check_text(task_kind, text)


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("FAIL: usage: answer_check.py <rule|picture> <answer-file>")
        return 2
    ok, message = check_file(argv[0], Path(argv[1]))
    if not ok:
        print(message)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
