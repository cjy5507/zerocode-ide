#!/usr/bin/env python3
"""Shared JSONL reading and Jev ledger discovery helpers for `tools/*-replay/`."""

from __future__ import annotations

import json
import os
from collections.abc import Iterator
from pathlib import Path


def default_jev_dir() -> Path:
    """Return the window's Jev ledger directory under `$ZO_CONFIG_HOME`, `$ZO_HOME`, or `~/.zo`."""
    home = os.environ.get("ZO_CONFIG_HOME") or os.environ.get("ZO_HOME") or str(Path.home() / ".zo")
    return Path(home) / "jev"


def iter_jsonl_rows(path: Path, *, ignore_missing: bool = True) -> Iterator[tuple[int, dict]]:
    """Yield `(line_no, row)` for each JSON object line in `path`.

    Blank lines and torn or invalid JSON lines are skipped. When `ignore_missing`
    is true, `OSError` ends iteration cleanly; otherwise it propagates.
    """
    try:
        with path.open(encoding="utf-8", errors="replace") as handle:
            for line_no, line in enumerate(handle):
                line = line.strip()
                if not line:
                    continue
                try:
                    row = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if isinstance(row, dict):
                    yield line_no, row
    except OSError:
        if not ignore_missing:
            raise


def read_jsonl_rows(path: Path, *, ignore_missing: bool = True) -> list[dict]:
    """Read a JSONL file line by line and return all parsed JSON object rows."""
    return [row for _, row in iter_jsonl_rows(path, ignore_missing=ignore_missing)]


def find_ledgers(
    root: Path,
    filename: str,
    *,
    ledger_dir: tuple[str, ...] = ("state", "smart-router"),
) -> list[Path]:
    """Return sorted ledger files named `filename` under `<root>/*/<ledger_dir>/`."""
    if not root.is_dir():
        return []
    found: list[Path] = []
    for project in sorted(root.iterdir()):
        path = project.joinpath(*ledger_dir, filename)
        if path.is_file():
            found.append(path)
    return found
