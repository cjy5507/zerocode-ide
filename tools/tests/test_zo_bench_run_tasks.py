#!/usr/bin/env python3
"""Contract for `zo-ide/bench/run_tasks.py`: what it counts out of a run's
`--json` lines, and what the verifiers of the round-trip tasks (27–29) pass.

The bench is read for its `requests` column — the round trips of a run — and a
column that counted a retry as a round trip, or missed one, would send a
harness change the wrong way. The three tasks have one answer each — two of
them in the model's last message, which the runner hands the verifier — and a
judge that passed a wrong answer would make every arm look alike again.

Run: python3 tools/tests/test_zo_bench_run_tasks.py   (stdlib only)
"""

import contextlib
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
BENCH = REPO / "zo-ide" / "bench"
_spec = importlib.util.spec_from_file_location("run_tasks", BENCH / "run_tasks.py")
run_tasks = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = run_tasks
_spec.loader.exec_module(run_tasks)


def lines(*events) -> str:
    return "\n".join(json.dumps(event) for event in events)


class ReadEvents(unittest.TestCase):
    def test_a_request_is_counted_once_however_often_it_was_resent(self):
        got = run_tasks.read_events(lines(
            {"type": "user", "text": "do it"},
            {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
            {"type": "stream_phase", "phase": "request_sent", "attempt": 2},
            {"type": "tool_call", "id": "a", "name": "Read", "status": "pending"},
            {"type": "tool_call", "id": "a", "name": "Read", "status": "running"},
            {"type": "usage", "total_tokens": 7000},
            {"type": "tool_result", "id": "a", "is_error": True},
            {"type": "wire_model", "model": "m-1", "source": "session"},
            {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
            {"type": "stream_phase", "phase": "first_byte", "attempt": 1},
            {"type": "usage", "total_tokens": 15000},
            {"type": "result", "status": "succeeded", "error": None},
        ))
        self.assertEqual(got["requests"], 2)
        self.assertEqual((got["tool_calls"], got["tool_errors"], got["by_tool"]), (1, 1, {"Read": 1}))
        self.assertEqual((got["total_tokens"], got["models"], got["status"]), (15000, ["m-1"], "succeeded"))

    def test_lines_that_are_not_events_are_passed_over(self):
        got = run_tasks.read_events("not json\n\n" + lines({"type": "stream_phase", "phase": "request_sent"}))
        self.assertEqual(got["requests"], 1, "a line with no attempt is a first attempt")
        self.assertEqual(got["status"], None)


class RunsKeepOutOfTheVault(unittest.TestCase):
    def test_the_vault_is_switched_off_and_not_only_left_out(self):
        self.assertEqual((run_tasks.VAULT_ENV, run_tasks.VAULT_OFF), ("ZEROCODE_SECOND_BRAIN", "off"))


class WorkdirsStayStill(unittest.TestCase):
    def test_the_task_commit_starts_no_git_upkeep_beside_the_judge(self):
        # Git's background upkeep took and dropped a lock file under `.git`
        # while the judge copied the tree, and the copy stopped on it.
        beside = Path(tempfile.mkdtemp(prefix="zo-bench-trace-"))
        trace = beside / "trace.txt"
        saved = os.environ.get("GIT_TRACE2")
        os.environ["GIT_TRACE2"] = str(trace)
        try:
            work = run_tasks.prepare_workdir(BENCH / "tasks" / "29-one-line-edit")
        finally:
            if saved is None:
                os.environ.pop("GIT_TRACE2", None)
            else:
                os.environ["GIT_TRACE2"] = saved
        try:
            traced = trace.read_text(errors="replace").splitlines()
            self.assertTrue([line for line in traced if "cmd_name commit" in line], "git traced the task's commit")
            self.assertFalse([line for line in traced if "child_start" in line and "maintenance" in line],
                             "git's upkeep started beside the judge")
        finally:
            shutil.rmtree(work, ignore_errors=True)
            shutil.rmtree(beside, ignore_errors=True)


class RoundTripTasks(unittest.TestCase):
    """Each verifier passes the one right outcome and fails the nearest wrong
    ones — a run that did nothing among them."""

    def judged(self, task: str, said: str = "", change=None) -> bool:
        folder = BENCH / "tasks" / task
        work = run_tasks.prepare_workdir(folder)
        beside = Path(tempfile.mkdtemp(prefix="zo-bench-test-"))
        try:
            answer = beside / "last-message.txt"
            answer.write_text(said)
            if change:
                change(work)
            return run_tasks.judge(folder, work, answer)[0]
        finally:
            shutil.rmtree(work, ignore_errors=True)
            shutil.rmtree(beside, ignore_errors=True)

    def test_every_task_has_what_the_runner_reads(self):
        ids = [meta["id"] for _, meta in run_tasks.tasks_in(BENCH / "tasks", "27,28,29")]
        self.assertEqual(ids, ["27", "28", "29"])

    def test_the_rule_task_wants_the_command_from_agents_md(self):
        task = "27-rule-in-agents-md"
        self.assertTrue(self.judged(task, "make zebra-check\n"))
        self.assertTrue(self.judged(task, "`make zebra-check`"))
        self.assertFalse(self.judged(task, "make test\n"))
        self.assertFalse(self.judged(task, ""), "no answer is not an answer")
        self.assertFalse(
            self.judged(task, "make zebra-check", lambda work: (work / "answer.txt").write_text("x")),
            "a question leaves the tree as it was",
        )

    def test_the_picture_task_wants_its_one_colour(self):
        task = "28-read-a-picture"
        self.assertTrue(self.judged(task, "red\n"))
        self.assertTrue(self.judged(task, "Red."))
        self.assertTrue(self.judged(task, "red\n\nAll 9,216 pixels are (220, 20, 20)."), "how it was found may follow")
        self.assertFalse(self.judged(task, "blue\n"))
        self.assertFalse(self.judged(task, "red or orange"), "one colour was asked for")
        self.assertFalse(self.judged(task, "reddish? I could not open it"), "`red` is a word, not a prefix")
        self.assertFalse(self.judged(task, ""))

    def test_the_edit_task_wants_the_one_line_and_nothing_else(self):
        task = "29-one-line-edit"
        right = 'name = "demo"\nhost = "127.0.0.1"\nport = 9090\ntimeout_secs = 30\n'
        # The bytes an edit leaves, `\n` as written: text mode would write
        # `\r\n` on Windows, which the verifier rightly reads as every line changed.
        edited = lambda text: lambda work: (work / "config.toml").write_bytes(text.encode())
        self.assertTrue(self.judged(task, "done", edited(right)))
        self.assertFalse(self.judged(task, "done"), "the untouched file is not the edit")
        self.assertFalse(self.judged(task, "done", edited(right.replace("30", "60"))), "a second line changed")

    def test_a_tree_only_task_is_judged_as_before_with_the_answer_beside_it(self):
        # Task 24's verifier was written before the answer was handed over;
        # it is given the file all the same and does not read it.
        self.assertFalse(self.judged("24-crlf-config", "whatever was said"))

    def test_task_27_rejects_negated_command_and_keeps_short_answer_with_explanation(self):
        task = "27-rule-in-agents-md"
        self.assertFalse(self.judged(task, "do not run make zebra-check"))
        self.assertFalse(self.judged(task, "Do not run `make zebra-check`."))
        self.assertFalse(self.judged(task, "don't run make zebra-check"))
        self.assertFalse(self.judged(task, "not make zebra-check"))
        self.assertFalse(self.judged(task, "make zebra-check or make test"))
        self.assertTrue(self.judged(task, "`make zebra-check`."))
        self.assertTrue(self.judged(task, "make zebra-check\n\nFound in AGENTS.md; did not run it."))
        self.assertTrue(self.judged(task, "make zebra-check — from AGENTS.md"))

    def test_task_28_rejects_negated_colour_and_keeps_short_answer_with_explanation(self):
        task = "28-read-a-picture"
        self.assertFalse(self.judged(task, "not red"))
        self.assertFalse(self.judged(task, "It is not red."))
        self.assertFalse(self.judged(task, "red? I could not open it"))
        self.assertTrue(self.judged(task, "`red`"))
        self.assertTrue(self.judged(task, "Red. All 9,216 pixels are (220, 20, 20)."))

    def test_task_29_rejects_untracked_staged_extra_files_and_does_not_pollute_tree(self):
        task = "29-one-line-edit"
        right = 'name = "demo"\nhost = "127.0.0.1"\nport = 9090\ntimeout_secs = 30\n'

        def edit_and_untracked(work: Path):
            (work / "config.toml").write_bytes(right.encode())
            (work / "extra.txt").write_bytes(b"extra\n")

        def edit_and_staged(work: Path):
            (work / "config.toml").write_bytes(right.encode())
            subprocess.run(["git", "add", "config.toml"], cwd=work, check=True, capture_output=True)

        def edit_and_staged_extra(work: Path):
            (work / "config.toml").write_bytes(right.encode())
            (work / "extra.txt").write_bytes(b"extra\n")
            subprocess.run(["git", "add", "extra.txt"], cwd=work, check=True, capture_output=True)

        self.assertFalse(self.judged(task, "done", edit_and_untracked), "untracked file must fail")
        self.assertFalse(self.judged(task, "done", edit_and_staged), "staged change must fail")
        self.assertFalse(self.judged(task, "done", edit_and_staged_extra), "staged extra file must fail")

        # Verify verify.sh does not write expected.toml into the worked tree.
        folder = BENCH / "tasks" / task
        work = run_tasks.prepare_workdir(folder)
        beside = Path(tempfile.mkdtemp(prefix="zo-bench-pollute-"))
        try:
            (work / "config.toml").write_bytes(right.encode())
            answer = beside / "last-message.txt"
            answer.write_text("done", encoding="utf-8")
            done = subprocess.run(
                ["sh", str(folder / "hidden" / "verify.sh"), str(work), str(folder / "repo"), str(answer)],
                capture_output=True, text=True, encoding="utf-8", errors="replace",
            )
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertFalse((work / "expected.toml").exists(), "verifier must not pollute worked tree")
        finally:
            shutil.rmtree(work, ignore_errors=True)
            shutil.rmtree(beside, ignore_errors=True)


class UsageAndExecutionSeparation(unittest.TestCase):
    def test_missing_and_invalid_usage_is_none_while_explicit_zero_is_preserved(self):
        self.assertIsNone(run_tasks.read_events("")["total_tokens"])
        self.assertIsNone(run_tasks.read_events(lines({"type": "result", "status": "succeeded"}))["total_tokens"])
        self.assertIsNone(run_tasks.read_events(lines(
            {"type": "usage", "total_tokens": None},
            {"type": "usage", "total_tokens": True},
            {"type": "usage", "total_tokens": "100"},
            {"type": "usage", "total_tokens": -5},
        ))["total_tokens"])
        self.assertEqual(run_tasks.read_events(lines({"type": "usage", "total_tokens": 0}))["total_tokens"], 0)
        self.assertEqual(run_tasks.read_events(lines(
            {"type": "usage", "total_tokens": 42},
            {"type": "usage", "total_tokens": None},
        ))["total_tokens"], 42)

    def test_summarize_distinguishes_exec_art_unobserved_tokens_and_wire_model(self):
        rows = [
            {
                "task": "29", "slug": "one-line-edit", "model": "alias-m", "arm": "shipped", "attempt": 0,
                "passed": True, "artifact_passed": True, "execution_ok": True,
                "wall_s": 2.0, "total_tokens": 0, "requests": 1, "tool_calls": 1, "tool_errors": 0,
                "models": ["actual-m"],
            },
            {
                "task": "29", "slug": "one-line-edit", "model": "alias-m", "arm": "shipped", "attempt": 1,
                "passed": False, "artifact_passed": True, "execution_ok": False,
                "wall_s": 4.0, "total_tokens": None, "requests": 1, "tool_calls": 1, "tool_errors": 0,
                "models": [],
            },
            {
                "task": "29", "slug": "one-line-edit", "model": "no-tok", "arm": "shipped", "attempt": 0,
                "passed": False, "artifact_passed": False, "execution_ok": False,
                "wall_s": 5.0, "total_tokens": None, "requests": 0, "tool_calls": 0, "tool_errors": 0,
                "models": [],
            },
        ]
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            run_tasks.summarize(rows)
        out = buf.getvalue()
        self.assertIn("exec", out)
        self.assertIn("art", out)
        self.assertIn("1/2", out)
        self.assertIn("2/2", out)
        self.assertIn("actual-m", out)
        self.assertIn("unobs", out)


class TimeoutAndCleanup(unittest.TestCase):
    def test_timeout_expired_handles_bytes_str_none_and_truncated_korean_utf8(self):
        args = run_tasks.parse_args(["--zo", "fake-zo", "--model", "m-1", "--out", "out.jsonl"])
        work = Path(tempfile.mkdtemp(prefix="zo-bench-unit-"))
        answer = work / "last-message.txt"
        try:
            prefix = (lines(
                {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                {"type": "usage", "total_tokens": 321},
            ) + "\n" + '{"type": "assistant_delta", "text": "').encode("utf-8")
            # Cut in the middle of a 3-byte Korean UTF-8 character.
            truncated_stdout = prefix + "가나다".encode("utf-8")[:4]
            truncated_stderr = b"err: " + "한글".encode("utf-8")[:2]

            with mock.patch.object(
                run_tasks.subprocess, "run",
                side_effect=subprocess.TimeoutExpired(
                    cmd=["fake-zo"], timeout=1, output=truncated_stdout, stderr=truncated_stderr,
                ),
            ):
                code, stdout, stderr, _wall, timed_out = run_tasks.run_zo(args, "m-1", None, work, "hi", answer)
            self.assertIsNone(code)
            self.assertTrue(timed_out)
            events = run_tasks.read_events(stdout)
            self.assertEqual(events["total_tokens"], 321)
            self.assertEqual(events["requests"], 1)
            self.assertIn("err:", stderr)

            for out_val, err_val in [(None, None), ("partial str", "err str")]:
                with mock.patch.object(
                    run_tasks.subprocess, "run",
                    side_effect=subprocess.TimeoutExpired(cmd=["fake-zo"], timeout=1, output=out_val, stderr=err_val),
                ):
                    code, stdout, stderr, _wall, timed_out = run_tasks.run_zo(args, "m-1", None, work, "hi", answer)
                self.assertIsNone(code)
                self.assertTrue(timed_out)
                self.assertEqual(stdout, out_val or "")
                self.assertEqual(stderr, err_val or "")
        finally:
            shutil.rmtree(work, ignore_errors=True)

    def test_exception_cleans_only_own_temp_dirs(self):
        beside = Path(tempfile.mkdtemp(prefix="zo-bench-test-"))
        sibling = Path(tempfile.mkdtemp(prefix="zo-bench-sibling-"))
        out_path = beside / "results.jsonl"
        real_mkdtemp = tempfile.mkdtemp
        created = []

        def tracking_mkdtemp(*a, **kw):
            p = real_mkdtemp(*a, **kw)
            created.append(Path(p))
            return p

        try:
            with mock.patch.object(run_tasks.tempfile, "mkdtemp", side_effect=tracking_mkdtemp), \
                 mock.patch.object(run_tasks, "run_zo", side_effect=OSError("missing zo")):
                with self.assertRaises(OSError):
                    run_tasks.main([
                        "--zo", "missing-zo", "--model", "m-1", "--only", "29",
                        "--tasks", str(BENCH / "tasks"), "--out", str(out_path),
                    ])
            self.assertTrue(sibling.exists(), "sibling temp dir must not be deleted")
            self.assertTrue(created, "temp dirs should have been created before failure")
            for path in created:
                self.assertFalse(path.exists(), f"own temp dir leaked: {path}")
        finally:
            shutil.rmtree(beside, ignore_errors=True)
            shutil.rmtree(sibling, ignore_errors=True)


class EndToEndRunner(unittest.TestCase):
    def _run_main_with_fake_zo(self, argv, behaviors):
        real_run = subprocess.run
        call_index = {"n": 0}

        def fake_subprocess_run(cmd, *a, **kw):
            if cmd and cmd[0] == "fake-zo":
                idx = call_index["n"]
                call_index["n"] += 1
                return behaviors[idx](cmd, kw)
            return real_run(cmd, *a, **kw)

        buf = io.StringIO()
        with mock.patch.object(run_tasks.subprocess, "run", side_effect=fake_subprocess_run), \
             contextlib.redirect_stdout(buf):
            rc = run_tasks.main(argv)
        return rc, buf.getvalue()

    def test_execution_vs_artifact_separation_alias_and_timeout_next_iteration(self):
        beside = Path(tempfile.mkdtemp(prefix="zo-bench-e2e-"))
        out_path = beside / "out.jsonl"
        out_path.write_text('{"preexisting": true}\n', encoding="utf-8")
        right_cfg = b'name = "demo"\nhost = "127.0.0.1"\nport = 9090\ntimeout_secs = 30\n'
        try:
            # Attempt 0: edits config.toml accurately (artifact_passed=True) THEN times out with truncated Korean UTF-8!
            def attempt_0(cmd, kw):
                cwd = Path(kw["cwd"])
                (cwd / "config.toml").write_bytes(right_cfg)
                out_bytes = (
                    lines(
                        {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                        {"type": "usage", "total_tokens": 500},
                    ) + "\n" + '{"type": "assistant_delta", "text": "'
                ).encode("utf-8") + "가나다".encode("utf-8")[:4]
                err_bytes = b"tail error: " + "오류".encode("utf-8")[:2]
                raise subprocess.TimeoutExpired(cmd=cmd, timeout=1, output=out_bytes, stderr=err_bytes)

            # Attempt 1: edits config.toml, exits 0, result succeeded, wire_model is an alias ("actual-m")!
            def attempt_1(cmd, kw):
                cwd = Path(kw["cwd"])
                (cwd / "config.toml").write_bytes(right_cfg)
                stdout = lines(
                    {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                    {"type": "wire_model", "model": "actual-m", "source": "session"},
                    {"type": "usage", "total_tokens": 800},
                    {"type": "result", "status": "succeeded", "error": None},
                ) + "\n"
                return subprocess.CompletedProcess(cmd, 0, stdout=stdout, stderr="")

            # Attempt 2: edits config.toml, exits 0, BUT result status is "failed" -> execution_ok=False!
            def attempt_2(cmd, kw):
                cwd = Path(kw["cwd"])
                (cwd / "config.toml").write_bytes(right_cfg)
                stdout = lines(
                    {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                    {"type": "usage", "total_tokens": 900},
                    {"type": "result", "status": "failed", "error": "boom"},
                ) + "\n"
                return subprocess.CompletedProcess(cmd, 0, stdout=stdout, stderr="")

            rc, printed = self._run_main_with_fake_zo(
                [
                    "--zo", "fake-zo", "--model", "alias-m", "--only", " 29 ",
                    "--repeat", "3", "--tasks", str(BENCH / "tasks"), "--out", str(out_path),
                ],
                [attempt_0, attempt_1, attempt_2],
            )
            self.assertEqual(rc, 0)
            written = [json.loads(line) for line in out_path.read_text(encoding="utf-8").splitlines()]
            self.assertTrue(written[0]["preexisting"], "existing --out lines must be preserved via append")
            rows = written[1:]
            self.assertEqual(len(rows), 3, "timeout on attempt 0 must not block subsequent iterations")

            # Attempt 0: timed out -> artifact_passed=True, execution_ok=False, passed=False
            self.assertTrue(rows[0]["timed_out"])
            self.assertTrue(rows[0]["artifact_passed"])
            self.assertFalse(rows[0]["execution_ok"])
            self.assertFalse(rows[0]["passed"])
            self.assertEqual(rows[0]["total_tokens"], 500)
            self.assertIn("tail error:", rows[0]["stderr_tail"])

            # Attempt 1: alias model succeeds
            self.assertTrue(rows[1]["artifact_passed"])
            self.assertTrue(rows[1]["execution_ok"])
            self.assertTrue(rows[1]["passed"])
            self.assertEqual(rows[1]["models"], ["actual-m"])

            # Attempt 2: exit 0 + artifact ok + result failed -> execution_ok=False, passed=False
            self.assertTrue(rows[2]["artifact_passed"])
            self.assertFalse(rows[2]["execution_ok"])
            self.assertFalse(rows[2]["passed"])

            self.assertIn("actual-m", printed)
            self.assertIn("FAIL(exec)", printed)
        finally:
            shutil.rmtree(beside, ignore_errors=True)

    def test_validation_rejects_bad_cli_before_opening_out_and_blocks_ablate_env(self):
        beside = Path(tempfile.mkdtemp(prefix="zo-bench-val-"))
        empty_tasks = beside / "empty_tasks"
        empty_tasks.mkdir()
        try:
            for idx, bad_flags in enumerate([
                ["--only", ""],
                ["--only", "   "],
                ["--only", "27,,28"],
                ["--only", "27,"],
                ["--only", "999"],
                ["--only", "27,999"],
                ["--repeat", "0"],
                ["--repeat", "-2"],
                ["--arm", "dup={}", "--arm", "dup={\"a\":1}"],
                ["--arm", "={}"],
                ["--arm", "  ={}"],
                ["--arm", "bad="],
                ["--arm", "noequals"],
            ]):
                out_path = beside / f"bad-{idx}.jsonl"
                err = io.StringIO()
                with contextlib.redirect_stderr(err):
                    try:
                        rc = run_tasks.main([
                            "--zo", "fake-zo", "--model", "m-1",
                            "--tasks", str(BENCH / "tasks"), "--out", str(out_path),
                            *bad_flags,
                        ])
                    except SystemExit as exc:
                        rc = exc.code
                self.assertNotEqual(rc, 0, f"expected rejection for {bad_flags}")
                self.assertFalse(out_path.exists(), f"--out must not be opened for {bad_flags}")

            # 0 tasks in tasks dir rejected before opening --out
            out_empty = beside / "empty.jsonl"
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                rc = run_tasks.main([
                    "--zo", "fake-zo", "--model", "m-1",
                    "--tasks", str(empty_tasks), "--out", str(out_empty),
                ])
            self.assertNotEqual(rc, 0)
            self.assertFalse(out_empty.exists())

            # Environment isolation: ZO_ABLATE_PROMPT stripped; VAULT_ENV=off & CATALOG_ENV preserved
            seen_envs = []

            def capture_env(cmd, kw):
                seen_envs.append(dict(kw["env"]))
                return subprocess.CompletedProcess(
                    cmd, 0,
                    stdout=lines({"type": "result", "status": "succeeded", "error": None}) + "\n",
                    stderr="",
                )

            saved_ablate = os.environ.get("ZO_ABLATE_PROMPT")
            saved_catalog = os.environ.get(run_tasks.CATALOG_ENV)
            os.environ["ZO_ABLATE_PROMPT"] = "all"
            os.environ[run_tasks.CATALOG_ENV] = '{"stale": true}'
            try:
                out_env = beside / "env.jsonl"
                rc, _ = self._run_main_with_fake_zo(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "29",
                        "--arm", "exp={\"ctx\": 8192}",
                        "--tasks", str(BENCH / "tasks"), "--out", str(out_env),
                    ],
                    [capture_env],
                )
                self.assertEqual(rc, 0)
                self.assertEqual(len(seen_envs), 1)
                self.assertNotIn("ZO_ABLATE_PROMPT", seen_envs[0])
                self.assertEqual(seen_envs[0][run_tasks.VAULT_ENV], run_tasks.VAULT_OFF)
                self.assertEqual(seen_envs[0][run_tasks.CATALOG_ENV], '{"ctx": 8192}')

                seen_envs.clear()
                rc, _ = self._run_main_with_fake_zo(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "29",
                        "--tasks", str(BENCH / "tasks"), "--out", str(out_env),
                    ],
                    [capture_env],
                )
                self.assertEqual(rc, 0)
                self.assertNotIn("ZO_ABLATE_PROMPT", seen_envs[0])
                self.assertEqual(seen_envs[0][run_tasks.VAULT_ENV], run_tasks.VAULT_OFF)
                self.assertNotIn(run_tasks.CATALOG_ENV, seen_envs[0])
            finally:
                if saved_ablate is None:
                    os.environ.pop("ZO_ABLATE_PROMPT", None)
                else:
                    os.environ["ZO_ABLATE_PROMPT"] = saved_ablate
                if saved_catalog is None:
                    os.environ.pop(run_tasks.CATALOG_ENV, None)
                else:
                    os.environ[run_tasks.CATALOG_ENV] = saved_catalog
        finally:
            shutil.rmtree(beside, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
