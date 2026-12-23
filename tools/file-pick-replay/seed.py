#!/usr/bin/env python3
"""Choose recent zo transcripts containing successful file edits.

This seed picker records local transcript/workspace locators and counts edit
results. It does not copy prompts, tool output, or edited-file paths into the
seed. The Rust replay loads each transcript and asks the production file-pick
seat at each eligible user turn, then labels it with that turn's actual edits.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import sys
import time
from pathlib import Path


def load_picker(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules.setdefault(name, module)
    spec.loader.exec_module(module)
    return module


_TOOLS = Path(__file__).resolve().parents[1]
picker = load_picker("file_pick_compaction_replay_seed", _TOOLS / "compaction-replay" / "seed.py")

SEED_LOOKBACK_DAYS = 7

# `EDIT_RESULT_TOOL_NAMES` in `zo-ide/crates/runtime/src/compact/mod.rs`: the
# tools whose result records a file mutation.
EDIT_RESULT_TOOL_NAMES = ("Edit", "MultiEdit", "Write", "NotebookEdit", "edit_file", "write_file")

# `EDIT_RESULT_TOOL_LEAF_VERBS` in the same file: a namespaced tool
# (`mcp__<server>__write_file`) whose leaf is one of these is a mutation too.
EDIT_RESULT_TOOL_LEAF_VERBS = ("write_file", "edit_file")


def is_edit(tool_name: str) -> bool:
    """The runtime's `is_edit_result_tool`, as a count needs it."""
    if tool_name in EDIT_RESULT_TOOL_NAMES:
        return True
    leaf = tool_name.rsplit("__", 1)[-1]
    return leaf != tool_name and leaf in EDIT_RESULT_TOOL_LEAF_VERBS


def started_at_ms(path: Path) -> int | None:
    slug = path.name.removeprefix("session-").split("-", 1)[0]
    try:
        return int(slug)
    except ValueError:
        return None


def session_cwd(path: Path) -> Path | None:
    """The folder a session ran in, from the `.cwd` file beside its transcript."""
    try:
        raw = json.loads(path.with_suffix(".cwd").read_text())
    except (OSError, json.JSONDecodeError):
        return None
    cwd = raw.get("cwd") if isinstance(raw, dict) else None
    return Path(cwd) if isinstance(cwd, str) and cwd.strip() else None


def describe(path: Path, cwd: Path) -> dict | None:
    rows = picker.read_rows(path)
    edit_results = 0
    messages = 0
    model = None
    for row in rows:
        if row.get("type") != "message":
            continue
        messages += 1
        message = row.get("message") or {}
        model = model or message.get("model")
        for block in message.get("blocks") or []:
            if (
                block.get("type") == "tool_result"
                and not block.get("is_error")
                and is_edit(block.get("tool_name") or "")
            ):
                edit_results += 1
    if edit_results == 0:
        return None
    return {
        "path": str(path),
        "messages": messages,
        "model": model,
        "edit_results": edit_results,
        "cwd": str(cwd),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--project",
        type=Path,
        action="append",
        help="a projects directory to read (default: $ZO_STATE_DIR/projects or ~/.zo/projects)",
    )
    parser.add_argument("--days", type=int, default=SEED_LOOKBACK_DAYS)
    parser.add_argument("--out", type=Path, help="write the seed here instead of stdout")
    args = parser.parse_args()

    state_root = Path(os.environ.get("ZO_STATE_DIR", Path.home() / ".zo")).expanduser()
    roots = args.project or [state_root / "projects"]
    cutoff_ms = int((time.time() - max(1, args.days) * 24 * 60 * 60) * 1_000)
    selected = []
    for path in picker.transcripts([root.expanduser() for root in roots if root.is_dir()]):
        started = started_at_ms(path)
        if started is None or started < cutoff_ms:
            continue
        cwd = session_cwd(path)
        if cwd is None or not cwd.is_dir():
            continue
        row = describe(path, cwd)
        if row is not None:
            selected.append(row)
    selected.sort(key=lambda row: row["path"])
    seed = {"lookbackDays": max(1, args.days), "transcripts": selected}
    rendered = json.dumps(seed, indent=1) + "\n"
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(rendered)
        print(f"{len(selected)} transcripts with successful edits -> {args.out}", file=sys.stderr)
    else:
        sys.stdout.write(rendered)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
