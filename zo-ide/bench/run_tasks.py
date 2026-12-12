#!/usr/bin/env python3
"""Run the bench tasks against a zo binary and score each run.

One run = one task, one model, one harness arm:

1. copy the task's `repo/` to a fresh directory and commit it, so the model
   works in a real git tree;
2. run `zo --json` there with the task's `prompt.txt`;
3. let the task's `check.sh <workdir>` judge the result (it copies the tree and
   runs a verifier the model never saw). The verifier is also handed the
   model's last message, in a file kept outside the tree, so a task can ask a
   question and judge the answer without making the model write it down.

An arm is a catalog overlay handed to zo as the operator's export of
`ZO_MODEL_CONTEXT_WINDOWS` (`--arm name=<json>`), so an experiment changes one
harness field without a build. With no `--arm`, one arm runs: `shipped`.

Output: one JSON line per run (`--out`), and a table per (model, arm) on
stdout. Token columns are zo's session-cumulative `usage` frame; turning them
into money is left to the price table of whoever reads them.

`requests` is how many times the model was asked — the round trips of the
run. Every one re-reads the whole conversation, so on a long session it is
what a harness change mostly moves: a tool looked up before it is called, a
file read before it is edited, a rule searched for that could have been in
the prompt. Pass rate does not see any of that (every arm passes the easy
tasks), which is what tasks 27–29 are for: each has one answer and a road to
it that a harness can make shorter. Compare two binaries with two runs, each
with an `--out` file of its own.

Standard library only. Run it with `python3 -I`.
"""

import argparse
import json
import math
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

CATALOG_ENV = "ZO_MODEL_CONTEXT_WINDOWS"
ABLATE_PROMPT_ENV = "ZO_ABLATE_PROMPT"
# The window plants its vault into every pane; a bench run is not a pane's
# session and must not recall the developer's notes — nor write to them, which
# a session told of a vault does. The variable is set to zo's own "off" word
# and not merely removed: with it absent, a vault that settings declare is
# connected all the same.
VAULT_ENV = "ZEROCODE_SECOND_BRAIN"
VAULT_OFF = "off"
GIT_IDENTITY = ("-c", "user.name=bench", "-c", "user.email=bench@example.invalid")
# A commit starts git's own upkeep in the background (`git maintenance run
# --auto --detach`), which takes and drops `.git/objects/maintenance.lock`
# while the judge copies the tree: the copy then stopped on a lock file gone
# between its listing and its read (a macOS CI run, 2026-11-13). Nothing here
# needs that upkeep — the tree lives for one run.
GIT_NO_UPKEEP = ("-c", "maintenance.auto=false", "-c", "gc.auto=0")


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--zo", required=True, help="zo binary to run")
    parser.add_argument("--model", action="append", required=True, help="model id (repeatable)")
    parser.add_argument("--effort", default=None, help="effort for every run")
    parser.add_argument("--arm", action="append", default=[], help="name=<catalog overlay json>")
    parser.add_argument("--tasks", default=str(Path(__file__).with_name("tasks")))
    parser.add_argument("--only", default=None, help="comma-separated task ids")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--timeout", type=int, default=900, help="seconds per run")
    parser.add_argument("--max-turns", type=int, default=40)
    parser.add_argument("--out", required=True, help="JSONL results file (appended)")
    args = parser.parse_args(argv)
    if args.repeat <= 0:
        parser.error("--repeat must be >= 1")
    return args


def arms_of(specs):
    if not specs:
        return [("shipped", None)]
    arms = []
    seen = set()
    for spec in specs:
        if not isinstance(spec, str) or "=" not in spec:
            raise ValueError(f"invalid --arm {spec!r}: expected name=<json>")
        raw_name, _, overlay = spec.partition("=")
        name = raw_name.strip()
        if not name:
            raise ValueError(f"invalid --arm {spec!r}: empty arm name")
        if name in seen:
            raise ValueError(f"duplicate --arm: {name!r}")
        if not overlay.strip():
            raise ValueError(f"invalid --arm {spec!r}: empty JSON overlay")
        json.loads(overlay)  # refuse a malformed arm before any run is paid for
        seen.add(name)
        arms.append((name, overlay))
    return arms


def tasks_in(root, only):
    wanted = None
    if only is not None:
        parts = [part.strip() for part in only.split(",")]
        if not parts or any(not part for part in parts):
            raise ValueError(f"invalid --only list: {only!r}")
        wanted = set(parts)

    root_path = Path(root)
    if not root_path.is_dir():
        raise ValueError(f"tasks directory not found: {root}")

    available = []
    available_ids = set()
    for task in sorted(root_path.iterdir()):
        meta_path = task / "meta.json"
        if not task.is_dir() or not (task / "prompt.txt").is_file() or not meta_path.is_file():
            continue
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
        task_id = meta.get("id")
        if task_id is not None:
            available_ids.add(task_id)
        available.append((task, meta))

    if wanted is not None:
        unknown = sorted(wanted - available_ids)
        if unknown:
            raise ValueError(f"unknown task id(s) in --only: {', '.join(unknown)}")
        selected = [(task, meta) for task, meta in available if meta.get("id") in wanted]
    else:
        selected = available

    if not selected:
        raise ValueError(f"no tasks found in {root}")
    return selected


def prepare_workdir(task):
    work = Path(tempfile.mkdtemp(prefix=f"zo-bench-{task.name}-"))
    try:
        shutil.copytree(task / "repo", work, dirs_exist_ok=True)
        for args in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "task"]):
            subprocess.run(["git", *GIT_IDENTITY, *GIT_NO_UPKEEP, *args], cwd=work, check=True, capture_output=True)
        return work
    except Exception:
        shutil.rmtree(work, ignore_errors=True)
        raise


def _coerce_text(value):
    if value is None:
        return ""
    if isinstance(value, bytes):
        return value.decode("utf-8", errors="replace")
    return value


def run_zo(args, model, overlay, work, prompt, answer):
    env = dict(os.environ)
    env[VAULT_ENV] = VAULT_OFF
    env.pop(ABLATE_PROMPT_ENV, None)
    if overlay is None:
        env.pop(CATALOG_ENV, None)
    else:
        env[CATALOG_ENV] = overlay
    command = [
        args.zo, "--json", "--model", model, "--permission-mode", "workspace-write",
        "--max-turns", str(args.max_turns), "--cwd", str(work),
        "--last-message", str(answer),
    ]
    if args.effort:
        command += ["--effort", args.effort]
    command.append(prompt)
    started = time.monotonic()
    try:
        done = subprocess.run(
            command, cwd=work, env=env, capture_output=True, text=True,
            encoding="utf-8", errors="replace",
            timeout=args.timeout, stdin=subprocess.DEVNULL,
        )
        return done.returncode, _coerce_text(done.stdout), _coerce_text(done.stderr), time.monotonic() - started, False
    except subprocess.TimeoutExpired as expired:
        return (
            None,
            _coerce_text(expired.stdout),
            _coerce_text(expired.stderr),
            time.monotonic() - started,
            True,
        )


def read_events(stdout):
    """What the run did, from zo's `--json` lines: `usage` carries the
    session's running `total_tokens`, `tool_call`/`tool_result` share an
    `id`, `wire_model` names each model a request went to, `stream_phase`
    says when a request is sent, and `result` closes the run.

    A request is counted at its first attempt: a retry after a dropped
    connection sends the same request again and is not a round trip the model
    asked for."""
    total_tokens = None
    requests = 0
    calls = {}
    tool_errors = 0
    models = []
    status = None
    error = None
    for line in stdout.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if not isinstance(event, dict):
            continue
        kind = event.get("type")
        if kind == "usage":
            raw_tokens = event.get("total_tokens")
            if isinstance(raw_tokens, int) and not isinstance(raw_tokens, bool) and raw_tokens >= 0:
                total_tokens = raw_tokens if total_tokens is None else max(total_tokens, raw_tokens)
        elif kind == "tool_call":
            calls[event.get("id")] = event.get("name")
        elif kind == "tool_result" and event.get("is_error"):
            tool_errors += 1
        elif kind == "stream_phase":
            attempt = event.get("attempt")
            if event.get("phase") == "request_sent" and (attempt is None or attempt == 1):
                requests += 1
        elif kind == "wire_model":
            model_name = event.get("model")
            if isinstance(model_name, str) and model_name and model_name not in models:
                models.append(model_name)
        elif kind == "result":
            status, error = event.get("status"), event.get("error")
    by_tool = {}
    for name in calls.values():
        by_tool[name] = by_tool.get(name, 0) + 1
    return {
        "total_tokens": total_tokens,
        "requests": requests,
        "tool_calls": len(calls),
        "tool_errors": tool_errors,
        "by_tool": by_tool,
        "models": models,
        "status": status,
        "error": error,
    }


def judge(task, work, answer):
    """The task's own `check.sh` when it has one; otherwise its hidden
    verifier on a copy of the tree, so a model cannot pass by editing what
    the verifier reads. `answer` is the file the model's last message was
    written to — the last argument either script is given, and one a task
    that judges the tree alone never reads."""
    check = task / "check.sh"
    if check.is_file():
        done = subprocess.run(
            ["sh", str(check), str(work), str(answer)],
            capture_output=True, text=True, encoding="utf-8", errors="replace",
        )
    else:
        scratch = Path(tempfile.mkdtemp(prefix=f"zo-judge-{task.name}-"))
        try:
            shutil.copytree(work, scratch, dirs_exist_ok=True)
            done = subprocess.run(
                ["sh", str(task / "hidden" / "verify.sh"), str(scratch), str(task / "repo"), str(answer)],
                capture_output=True, text=True, encoding="utf-8", errors="replace",
            )
        finally:
            shutil.rmtree(scratch, ignore_errors=True)
    return done.returncode == 0, (_coerce_text(done.stdout) + _coerce_text(done.stderr)).strip()[-600:]


def wilson_lower(passed, total, z=1.96):
    if total == 0:
        return 0.0
    rate = passed / total
    centre = rate + z * z / (2 * total)
    spread = z * math.sqrt(rate * (1 - rate) / total + z * z / (4 * total * total))
    return (centre - spread) / (1 + z * z / total)


def summarize(rows):
    groups = {}
    for row in rows:
        groups.setdefault((row["model"], row["arm"]), []).append(row)
    print(
        f"{'model':24} {'arm':14} {'pass':>7} {'exec':>7} {'art':>7} {'wilson95':>9} "
        f"{'wall_s':>7} {'tokens':>8} {'tok_n':>7} {'req':>5} {'calls':>6} {'tool_err':>8} {'wire_model'}"
    )
    for (model, arm), group in sorted(groups.items()):
        total = len(group)
        passed = sum(1 for row in group if row["passed"])
        exec_ok = sum(1 for row in group if row.get("execution_ok", row["passed"]))
        art_ok = sum(1 for row in group if row.get("artifact_passed", row["passed"]))
        observed_tokens = [
            row["total_tokens"]
            for row in group
            if isinstance(row.get("total_tokens"), int) and not isinstance(row.get("total_tokens"), bool)
        ]
        tok_str = f"{statistics.median(observed_tokens):.0f}" if observed_tokens else "unobs"
        tok_n = f"{len(observed_tokens)}/{total}"
        wire_models = []
        for row in group:
            for wm in row.get("models") or ():
                if wm not in wire_models:
                    wire_models.append(wm)
        if not wire_models:
            wire_str = "unobs"
        elif any(wm != model for wm in wire_models):
            wire_str = ",".join(wire_models)
        else:
            wire_str = "="
        print(
            f"{model:24} {arm:14} {passed:>3}/{total:<3} {exec_ok:>3}/{total:<3} {art_ok:>3}/{total:<3} "
            f"{wilson_lower(passed, total):>9.2f} "
            f"{statistics.median(row['wall_s'] for row in group):>7.0f} "
            f"{tok_str:>8} {tok_n:>7} "
            f"{statistics.mean(row.get('requests', 0) for row in group):>5.1f} "
            f"{statistics.mean(row['tool_calls'] for row in group):>6.1f} "
            f"{statistics.mean(row['tool_errors'] for row in group):>8.1f} "
            f"{wire_str}"
        )


def main(argv):
    args = parse_args(argv)
    try:
        arms = arms_of(args.arm)
        selected_tasks = tasks_in(args.tasks, args.only)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    rows = []
    with open(args.out, "a", encoding="utf-8", newline="\n") as out:
        for task, meta in selected_tasks:
            prompt = (task / "prompt.txt").read_text(encoding="utf-8").strip()
            for model in args.model:
                for arm, overlay in arms:
                    for attempt in range(args.repeat):
                        work = None
                        said = None
                        try:
                            work = prepare_workdir(task)
                            # Beside the tree, not in it: the model neither sees
                            # the file nor finds it in `git status`.
                            said = Path(tempfile.mkdtemp(prefix=f"zo-bench-said-{task.name}-"))
                            answer = said / "last-message.txt"
                            code, stdout, stderr, wall, timed_out = run_zo(args, model, overlay, work, prompt, answer)
                            artifact_passed, verdict = judge(task, work, answer)
                            events = read_events(stdout)
                            execution_ok = (code == 0) and (not timed_out) and (events["status"] == "succeeded")
                            passed = artifact_passed and execution_ok
                            row = {
                                "task": meta.get("id"), "slug": meta.get("slug"), "model": model,
                                "arm": arm, "attempt": attempt,
                                "passed": passed, "artifact_passed": artifact_passed, "execution_ok": execution_ok,
                                "wall_s": round(wall, 1), "exit": code, "timed_out": timed_out,
                                "verdict": verdict, "stderr_tail": stderr.strip()[-300:],
                                **events,
                            }
                            rows.append(row)
                            out.write(json.dumps(row) + "\n")
                            out.flush()
                            if passed:
                                outcome = "PASS"
                            elif artifact_passed and not execution_ok:
                                outcome = "FAIL(exec)"
                            elif execution_ok and not artifact_passed:
                                outcome = "FAIL(art)"
                            else:
                                outcome = "FAIL(exec+art)"
                            wire_note = ""
                            if events["models"] and any(m != model for m in events["models"]):
                                wire_note = f" wire={','.join(events['models'])}"
                            print(
                                f"{meta.get('id'):>4} {model:24} {arm:14} {outcome:14} {wall:6.0f}s{wire_note}",
                                flush=True,
                            )
                        finally:
                            if work is not None:
                                shutil.rmtree(work, ignore_errors=True)
                            if said is not None:
                                shutil.rmtree(said, ignore_errors=True)
    summarize(rows)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
