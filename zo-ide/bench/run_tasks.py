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
ANSWER_CHECK_ENV = "ZO_BENCH_ANSWER_CHECK"
ANSWER_CHECK_PATH = Path(__file__).with_name("answer_check.py")
JUDGE_TIMEOUT = 120
LEGACY_MULTI_FAIL_TASK_ID = "17"
LEGACY_MULTI_FAIL_TASK_SLUG = "pipe-exit-code"
LEGACY_MULTI_FAIL_MAX = 7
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


class JudgeError(RuntimeError):
    """Raised when grading itself fails rather than the model's answer."""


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
    arms, seen = [], set()
    for spec in specs:
        if not isinstance(spec, str) or "=" not in spec:
            raise ValueError(f"invalid --arm {spec!r}: expected name=<json>")
        raw_name, _, overlay = spec.partition("=")
        name = raw_name.strip()
        if not name or not overlay.strip():
            raise ValueError(f"invalid --arm {spec!r}: empty arm name or overlay")
        if name in seen:
            raise ValueError(f"duplicate --arm: {name!r}")
        json.loads(overlay)  # refuse a malformed arm before any run is paid for
        seen.add(name)
        arms.append((name, overlay))
    return arms


_MACOS_SYSTEM_ALIASES = (
    (Path("/tmp"), Path("/private/tmp")),
    (Path("/var"), Path("/private/var")),
)


def _macos_system_alias_target(path):
    if sys.platform != "darwin":
        return None
    for alias, target in _MACOS_SYSTEM_ALIASES:
        if path == alias:
            try:
                if path.resolve(strict=True) == target:
                    return target
            except OSError:
                return None
    return None


def _reject_symlink_path(raw, label):
    if not str(raw):
        raise ValueError(f"{label} must not be empty")
    raw_path = Path(raw)
    if raw_path.is_absolute():
        cur = Path(raw_path.anchor)
        parts = raw_path.parts[1:]
    else:
        cwd = Path.cwd()
        cur = Path(cwd.anchor)
        parts = (*cwd.parts[1:], *raw_path.parts)
    for part in parts:
        if part in ("", "."):
            continue
        if part == "..":
            if not cur.is_dir():
                raise ValueError(f"{label} not found: {raw}")
            cur = cur.parent
            continue
        cur = cur / part
        if cur.is_symlink():
            alias_target = _macos_system_alias_target(cur)
            if alias_target is not None:
                cur = alias_target
                continue
            raise ValueError(f"{label} must not traverse a symlink: {raw}")
    if cur.is_symlink():
        raise ValueError(f"{label} must not be a symlink: {raw}")
    return cur


def _ensure_within(path, root, label):
    if path.is_symlink():
        raise ValueError(f"{label} must not be a symlink: {path}")
    try:
        resolved = path.resolve(strict=True)
    except OSError as exc:
        raise ValueError(f"{label} not found: {path}") from exc
    try:
        resolved.relative_to(root)
    except ValueError as exc:
        raise ValueError(f"{label} escapes root {root}: {path}") from exc
    return resolved


def _check_optional_entry(path, root, label):
    if path.is_symlink() or path.exists():
        _ensure_within(path, root, label)


def _resolve_task_dir(task):
    abs_task = _reject_symlink_path(task, "task directory")
    if not abs_task.is_dir():
        raise ValueError(f"task directory not found: {task}")
    return abs_task.resolve(strict=True)


def _resolve_answer_checker(path=None):
    raw = ANSWER_CHECK_PATH if path is None else path
    try:
        abs_path = _reject_symlink_path(raw, "answer checker")
    except ValueError as exc:
        raise JudgeError(str(exc)) from exc
    if not abs_path.is_file():
        raise JudgeError(f"answer checker not found: {raw}")
    try:
        return abs_path.resolve(strict=True)
    except OSError as exc:
        raise JudgeError(f"answer checker not found: {raw}") from exc


def tasks_in(root, only):
    wanted = None
    if only is not None:
        parts = [part.strip() for part in only.split(",")]
        if any(not part for part in parts):
            raise ValueError(f"invalid --only list: {only!r}")
        wanted = set(parts)

    abs_root = _reject_symlink_path(root, "tasks directory")
    if not abs_root.is_dir():
        raise ValueError(f"tasks directory not found: {root}")
    root_path = abs_root.resolve(strict=True)

    available = []
    for task in sorted(root_path.iterdir()):
        if task.is_symlink():
            raise ValueError(f"task entry must not be a symlink: {task}")
        if not task.is_dir():
            continue
        task_path = _ensure_within(task, root_path, "task directory")
        meta_path = task_path / "meta.json"
        prompt_path = task_path / "prompt.txt"
        _check_optional_entry(meta_path, task_path, "task meta.json")
        _check_optional_entry(prompt_path, task_path, "task prompt.txt")
        if prompt_path.is_file() and meta_path.is_file():
            _check_optional_entry(task_path / "repo", task_path, "task repo")
            _check_optional_entry(task_path / "check.sh", task_path, "task check.sh")
            hidden_dir = task_path / "hidden"
            _check_optional_entry(hidden_dir, task_path, "task hidden directory")
            if hidden_dir.is_dir():
                _check_optional_entry(hidden_dir / "verify.sh", task_path, "task hidden/verify.sh")
            available.append((task_path, json.loads(meta_path.read_text(encoding="utf-8"))))

    if wanted is not None:
        unknown = sorted(wanted - {meta.get("id") for _, meta in available})
        if unknown:
            raise ValueError(f"unknown task id(s) in --only: {', '.join(unknown)}")
        available = [(task, meta) for task, meta in available if meta.get("id") in wanted]

    if not available:
        raise ValueError(f"no tasks found in {root}")
    return available


def prepare_workdir(task, dest=None):
    task_path = _resolve_task_dir(task)
    repo_path = _ensure_within(task_path / "repo", task_path, "task repo")
    work = Path(tempfile.mkdtemp(prefix=f"zo-bench-{task_path.name}-")) if dest is None else Path(dest)
    try:
        shutil.copytree(repo_path, work, dirs_exist_ok=True)
        for args in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "task"]):
            subprocess.run(["git", *GIT_IDENTITY, *GIT_NO_UPKEEP, *args], cwd=work, check=True, capture_output=True)
        return work
    except Exception:
        if dest is None:
            shutil.rmtree(work, ignore_errors=True)
        raise


def _timeout_text(value):
    return value.decode("utf-8", errors="replace") if isinstance(value, bytes) else (value or "")


def run_zo(args, model, overlay, work, prompt, answer):
    env = dict(os.environ)
    env[VAULT_ENV] = VAULT_OFF
    env.pop(ABLATE_PROMPT_ENV, None)
    env.pop(ANSWER_CHECK_ENV, None)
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
        return done.returncode, done.stdout or "", done.stderr or "", time.monotonic() - started, False
    except subprocess.TimeoutExpired as expired:
        return (
            None,
            _timeout_text(expired.stdout),
            _timeout_text(expired.stderr),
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
            call_id = event.get("id")
            if call_id is None or (isinstance(call_id, (str, int)) and not isinstance(call_id, bool)):
                calls[call_id] = event.get("name")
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
    complete = status is not None
    return {
        "total_tokens": total_tokens,
        "requests": requests if (complete or requests > 0) else None,
        "tool_calls": len(calls) if (complete or calls) else None,
        "tool_errors": tool_errors if (complete or tool_errors > 0) else None,
        "by_tool": by_tool,
        "models": models,
        "status": status,
        "error": error,
    }


def _judge_env(checker_path):
    env = dict(os.environ)
    env[ANSWER_CHECK_ENV] = str(checker_path)
    return env


def _is_legacy_task_17(task_path):
    meta_path = task_path / "meta.json"
    hidden_dir = task_path / "hidden"
    verify_sh = hidden_dir / "verify.sh"
    try:
        _check_optional_entry(meta_path, task_path, "task meta.json")
        _check_optional_entry(hidden_dir, task_path, "task hidden directory")
        if hidden_dir.is_dir():
            _check_optional_entry(verify_sh, task_path, "task hidden/verify.sh")
    except ValueError:
        return False
    if not meta_path.is_file() or not verify_sh.is_file():
        return False
    try:
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    return (
        isinstance(meta, dict)
        and meta.get("id") == LEGACY_MULTI_FAIL_TASK_ID
        and meta.get("slug") == LEGACY_MULTI_FAIL_TASK_SLUG
    )


def _is_legacy_check_failure_count(task_path, returncode, stdout, stderr):
    if not _is_legacy_task_17(task_path):
        return False
    if not (2 <= returncode <= LEGACY_MULTI_FAIL_MAX) or stderr:
        return False
    fail_lines = sum(1 for line in stdout.splitlines() if line.startswith("FAIL: "))
    return fail_lines == returncode


def judge(task, work, answer, timeout=None):
    """The task's own `check.sh` when it has one; otherwise its hidden
    verifier on a copy of the tree, so a model cannot pass by editing what
    the verifier reads. `answer` is the file the model's last message was
    written to — the last argument either script is given, and one a task
    that judges the tree alone never reads."""
    task_path = _resolve_task_dir(task)
    checker_path = _resolve_answer_checker()
    env = _judge_env(checker_path)
    effective_timeout = JUDGE_TIMEOUT if timeout is None else timeout
    if effective_timeout <= 0:
        raise ValueError(f"judge timeout must be > 0: {effective_timeout!r}")

    check = task_path / "check.sh"
    _check_optional_entry(check, task_path, "task check.sh")
    used_check_sh = check.is_file()
    try:
        if used_check_sh:
            done = subprocess.run(
                ["sh", str(check), str(work), str(answer)],
                env=env,
                capture_output=True, text=True, encoding="utf-8", errors="replace",
                timeout=effective_timeout, stdin=subprocess.DEVNULL,
            )
        else:
            hidden_dir = _ensure_within(task_path / "hidden", task_path, "task hidden directory")
            verify_sh = _ensure_within(hidden_dir / "verify.sh", task_path, "task hidden/verify.sh")
            if not verify_sh.is_file():
                raise JudgeError(f"task hidden/verify.sh is not a regular file: {verify_sh}")
            repo_path = _ensure_within(task_path / "repo", task_path, "task repo")
            if not repo_path.is_dir():
                raise JudgeError(f"task repo is not a directory: {repo_path}")
            with tempfile.TemporaryDirectory(prefix=f"zo-judge-{task_path.name}-") as scratch:
                shutil.copytree(work, scratch, symlinks=True, dirs_exist_ok=True)
                done = subprocess.run(
                    ["sh", str(verify_sh), scratch, str(repo_path), str(answer)],
                    env=env,
                    capture_output=True, text=True, encoding="utf-8", errors="replace",
                    timeout=effective_timeout, stdin=subprocess.DEVNULL,
                )
    except subprocess.TimeoutExpired as exc:
        tail = (_timeout_text(exc.stdout) + _timeout_text(exc.stderr)).strip()[-600:]
        detail = f": {tail}" if tail else ""
        raise JudgeError(
            f"verifier timed out after {effective_timeout}s for {task_path.name}{detail}"
        ) from exc
    except (OSError, shutil.Error) as exc:
        raise JudgeError(f"verifier execution failed for {task_path.name}: {exc}") from exc

    stdout = done.stdout or ""
    stderr = done.stderr or ""
    verdict = (stdout + stderr).strip()[-600:]
    if done.returncode == 0:
        return True, verdict
    if done.returncode == 1:
        return False, verdict
    if used_check_sh and _is_legacy_check_failure_count(task_path, done.returncode, stdout, stderr):
        return False, verdict
    detail = f": {verdict}" if verdict else ""
    raise JudgeError(
        f"verifier failed abnormally (exit {done.returncode}) for {task_path.name}{detail}"
    )


def wilson_lower(passed, total, z=1.96):
    if total == 0:
        return 0.0
    rate = passed / total
    centre = rate + z * z / (2 * total)
    spread = z * math.sqrt(rate * (1 - rate) / total + z * z / (4 * total * total))
    return (centre - spread) / (1 + z * z / total)


def _valid_count(row, key):
    val = row.get(key)
    return val if isinstance(val, int) and not isinstance(val, bool) and val >= 0 else None


def _session_incomplete(row):
    if row.get("timed_out") or row.get("tokens_partial"):
        return True
    return "status" in row and row.get("status") is None


def summarize(rows):
    groups = {}
    for row in rows:
        groups.setdefault((row["model"], row["arm"]), []).append(row)
    print(
        f"{'model':24} {'arm':14} {'pass':>7} {'exec':>7} {'art':>7} {'wilson95':>9} "
        f"{'wall_s':>7} {'tokens':>8} {'tok_n':>7} {'partial':>7} {'req':>5} {'calls':>6} {'tool_err':>8} {'wire_model'}"
    )
    for (model, arm), group in sorted(groups.items()):
        total = len(group)
        passed = sum(1 for row in group if row["passed"])
        exec_ok = sum(1 for row in group if row.get("execution_ok", row["passed"]))
        art_ok = sum(1 for row in group if row.get("artifact_passed", row["passed"]))
        complete_tokens = []
        partial_tokens = 0
        complete_requests = []
        complete_calls = []
        complete_errors = []
        for row in group:
            incomplete = _session_incomplete(row)
            tok = _valid_count(row, "total_tokens")
            if tok is not None:
                if incomplete:
                    partial_tokens += 1
                else:
                    complete_tokens.append(tok)
            if not incomplete:
                req = _valid_count(row, "requests")
                if req is not None:
                    complete_requests.append(req)
                calls = _valid_count(row, "tool_calls")
                if calls is not None:
                    complete_calls.append(calls)
                errs = _valid_count(row, "tool_errors")
                if errs is not None:
                    complete_errors.append(errs)
        tok_str = f"{statistics.median(complete_tokens):.0f}" if complete_tokens else "unobs"
        tok_n = f"{len(complete_tokens)}/{total}"
        req_str = f"{statistics.mean(complete_requests):.1f}" if complete_requests else "unobs"
        calls_str = f"{statistics.mean(complete_calls):.1f}" if complete_calls else "unobs"
        err_str = f"{statistics.mean(complete_errors):.1f}" if complete_errors else "unobs"
        wire_models = list(dict.fromkeys(wm for row in group for wm in (row.get("models") or ())))
        wire_str = "unobs" if not wire_models else (",".join(wire_models) if any(wm != model for wm in wire_models) else "=")
        print(
            f"{model:24} {arm:14} {passed:>3}/{total:<3} {exec_ok:>3}/{total:<3} {art_ok:>3}/{total:<3} "
            f"{wilson_lower(passed, total):>9.2f} "
            f"{statistics.median(row['wall_s'] for row in group):>7.0f} "
            f"{tok_str:>8} {tok_n:>7} {partial_tokens:>7} "
            f"{req_str:>5} "
            f"{calls_str:>6} "
            f"{err_str:>8} "
            f"{wire_str}"
        )


def run_one(args, task, meta, prompt, model, arm, overlay, attempt):
    with tempfile.TemporaryDirectory(prefix=f"zo-bench-{task.name}-") as work_dir, \
         tempfile.TemporaryDirectory(prefix=f"zo-bench-said-{task.name}-") as said_dir:
        work = prepare_workdir(task, work_dir)
        # Beside the tree, not in it: the model neither sees
        # the file nor finds it in `git status`.
        answer = Path(said_dir) / "last-message.txt"
        code, stdout, stderr, wall, timed_out = run_zo(args, model, overlay, work, prompt, answer)
        artifact_passed, verdict = judge(task, work, answer)
    events = read_events(stdout)
    execution_ok = (code == 0) and (not timed_out) and (events["status"] == "succeeded")
    passed = artifact_passed and execution_ok
    tokens_partial = (events["total_tokens"] is not None) and (timed_out or events["status"] is None)
    row = {
        "task": meta.get("id"), "slug": meta.get("slug"), "model": model,
        "arm": arm, "attempt": attempt,
        "passed": passed, "artifact_passed": artifact_passed, "execution_ok": execution_ok,
        "wall_s": round(wall, 1), "exit": code, "timed_out": timed_out,
        "tokens_partial": tokens_partial,
        "verdict": verdict, "stderr_tail": stderr.strip()[-300:],
        **events,
    }
    outcome = "PASS" if passed else (
        "FAIL(exec)" if artifact_passed else ("FAIL(art)" if execution_ok else "FAIL(exec+art)")
    )
    wire_note = f" wire={','.join(events['models'])}" if any(m != model for m in events["models"]) else ""
    print(f"{meta.get('id'):>4} {model:24} {arm:14} {outcome:14} {wall:6.0f}s{wire_note}", flush=True)
    return row


def _resolve_out_path(raw):
    if not raw:
        raise ValueError("output path must not be empty")
    return raw if os.path.isabs(raw) else os.path.join(os.getcwd(), raw)


def _open_out(out_path):
    flags_create = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_APPEND
    flags_append = os.O_WRONLY | os.O_APPEND
    for extra in ("O_CLOEXEC", "O_BINARY"):
        flag = getattr(os, extra, 0)
        flags_create |= flag
        flags_append |= flag
    created = False
    try:
        fd = os.open(out_path, flags_create, 0o666)
        created = True
    except FileExistsError:
        fd = os.open(out_path, flags_append)
    try:
        created_stat = os.fstat(fd) if created else None
        handle = os.fdopen(fd, "a", encoding="utf-8", newline="\n")
    except Exception:
        os.close(fd)
        raise
    return handle, created_stat


def _close_out(out, out_path, created_stat, wrote_any):
    if created_stat is None or wrote_any:
        out.close()
        return
    if os.name != "nt":
        try:
            cur = os.lstat(out_path)
            if os.path.samestat(cur, created_stat) and cur.st_size == 0:
                os.unlink(out_path)
        except OSError:
            pass
        finally:
            out.close()
        return
    out.close()
    try:
        cur = os.lstat(out_path)
        if cur.st_ino != 0 and os.path.samestat(cur, created_stat) and cur.st_size == 0:
            os.unlink(out_path)
    except OSError:
        pass


def main(argv):
    args = parse_args(argv)
    try:
        arms = arms_of(args.arm)
        selected_tasks = tasks_in(args.tasks, args.only)
        _resolve_answer_checker()
        out_path = _resolve_out_path(args.out)
        out, created_stat = _open_out(out_path)
    except (ValueError, JudgeError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    rows = []
    wrote_any = False
    try:
        for task, meta in selected_tasks:
            prompt = (task / "prompt.txt").read_text(encoding="utf-8").strip()
            for model in args.model:
                for arm, overlay in arms:
                    for attempt in range(args.repeat):
                        try:
                            row = run_one(args, task, meta, prompt, model, arm, overlay, attempt)
                        except (ValueError, JudgeError) as exc:
                            print(f"error: {exc}", file=sys.stderr)
                            return 2
                        try:
                            out.write(json.dumps(row) + "\n")
                            out.flush()
                        except OSError as exc:
                            print(f"error: {exc}", file=sys.stderr)
                            return 2
                        wrote_any = True
                        rows.append(row)
    finally:
        _close_out(out, out_path, created_stat, wrote_any)
    summarize(rows)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
