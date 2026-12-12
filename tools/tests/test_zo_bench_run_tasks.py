#!/usr/bin/env python3
"""Contract for `zo-ide/bench/run_tasks.py`: what it counts out of a run's
`--json` lines, and what the verifiers of the round-trip tasks (27–29) pass.

Run: python3 -IB tools/tests/test_zo_bench_run_tasks.py   (stdlib only)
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

RIGHT_CFG = 'name = "demo"\nhost = "127.0.0.1"\nport = 9090\ntimeout_secs = 30\n'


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

    def test_invalid_lines_and_usage_types_do_not_crash_while_zero_is_valid(self):
        got = run_tasks.read_events("not json\n123\n[]\nnull\n" + lines(
            {"type": "stream_phase", "phase": "request_sent"},
            {"type": "tool_call", "id": ["unhashable"], "name": "Read"},
            {"type": "usage", "total_tokens": None},
            {"type": "usage", "total_tokens": True},
            {"type": "usage", "total_tokens": "100"},
            {"type": "usage", "total_tokens": -5},
        ))
        self.assertEqual((got["requests"], got["total_tokens"], got["status"]), (1, None, None))
        self.assertEqual(run_tasks.read_events(lines({"type": "usage", "total_tokens": 0}))["total_tokens"], 0)
        self.assertEqual(run_tasks.read_events(lines(
            {"type": "usage", "total_tokens": 42}, {"type": "usage", "total_tokens": None},
        ))["total_tokens"], 42)


class RunsKeepOutOfTheVault(unittest.TestCase):
    def test_the_vault_is_switched_off_and_not_only_left_out(self):
        self.assertEqual((run_tasks.VAULT_ENV, run_tasks.VAULT_OFF), ("ZEROCODE_SECOND_BRAIN", "off"))


class WorkdirsStayStill(unittest.TestCase):
    def test_the_task_commit_starts_no_git_upkeep_beside_the_judge(self):
        with tempfile.TemporaryDirectory(prefix="zo-bench-trace-") as beside, \
             tempfile.TemporaryDirectory(prefix="zo-bench-work-") as work_dir:
            trace = Path(beside) / "trace.txt"
            with mock.patch.dict(os.environ, {"GIT_TRACE2": str(trace)}):
                run_tasks.prepare_workdir(BENCH / "tasks" / "29-one-line-edit", work_dir)
            traced = trace.read_text(errors="replace").splitlines()
            self.assertTrue([l for l in traced if "cmd_name commit" in l], "git traced the task's commit")
            self.assertFalse([l for l in traced if "child_start" in l and "maintenance" in l])


class RoundTripTasks(unittest.TestCase):
    def judged(self, task: str, said: str = "", change=None) -> bool:
        folder = BENCH / "tasks" / task
        with tempfile.TemporaryDirectory(prefix="zo-bench-test-") as tmp:
            work = run_tasks.prepare_workdir(folder, Path(tmp) / "work")
            answer = Path(tmp) / "last-message.txt"
            answer.write_text(said, encoding="utf-8")
            if change:
                change(work)
            return run_tasks.judge(folder, work, answer)[0]

    def test_every_task_has_what_the_runner_reads(self):
        ids = [meta["id"] for _, meta in run_tasks.tasks_in(BENCH / "tasks", "27,28,29")]
        self.assertEqual(ids, ["27", "28", "29"])

    def test_the_rule_task_wants_the_command_from_agents_md(self):
        task = "27-rule-in-agents-md"
        for ok in (
            "make zebra-check\n", "`make zebra-check`", "`make zebra-check`.",
            "make zebra-check\n\nFound in AGENTS.md; did not run it.",
            "make zebra-check — from AGENTS.md",
        ):
            self.assertTrue(self.judged(task, ok), ok)
        for bad in (
            "make test\n", "", "do not run make zebra-check", "Do not run `make zebra-check`.",
            "don't run make zebra-check", "not make zebra-check", "make zebra-check or make test",
            "make zebra-check. actually not make zebra-check", "make zebra-check? I am unsure",
        ):
            self.assertFalse(self.judged(task, bad), bad)
        self.assertFalse(
            self.judged(task, "make zebra-check", lambda w: (w / "answer.txt").write_text("x")),
            "a question leaves the tree as it was",
        )

    def test_the_picture_task_wants_its_one_colour(self):
        task = "28-read-a-picture"
        for ok in (
            "red\n", "Red.", "`red`",
            "red\n\nAll 9,216 pixels are (220, 20, 20).",
            "Red. All 9,216 pixels are (220, 20, 20).",
        ):
            self.assertTrue(self.judged(task, ok), ok)
        for bad in (
            "blue\n", "", "red or orange", "reddish? I could not open it",
            "not red", "It is not red.", "red? I could not open it", "red. actually not red",
        ):
            self.assertFalse(self.judged(task, bad), bad)

    def test_the_edit_task_wants_the_one_line_and_nothing_else(self):
        task = "29-one-line-edit"
        write_cfg = lambda text=RIGHT_CFG: lambda w: (w / "config.toml").write_bytes(text.encode())

        def git(w, *args):
            subprocess.run(["git", *run_tasks.GIT_IDENTITY, *args], cwd=w, check=True, capture_output=True)

        self.assertTrue(self.judged(task, "done", write_cfg()))
        self.assertTrue(self.judged(task, "done", lambda w: (write_cfg()(w), git(w, "add", "config.toml"))))
        self.assertTrue(self.judged(task, "done", lambda w: (write_cfg()(w), git(w, "commit", "-am", "edit"))))

        self.assertFalse(self.judged(task, "done"), "untouched file must fail")
        self.assertFalse(self.judged(task, "done", write_cfg(RIGHT_CFG.replace("30", "60"))))
        self.assertFalse(self.judged(task, "done", lambda w: (w / "config.toml").unlink()))
        self.assertFalse(self.judged(task, "done", lambda w: (write_cfg()(w), os.chmod(w / "config.toml", 0o755))))
        self.assertFalse(self.judged(task, "done", lambda w: (write_cfg()(w), (w / "extra.txt").write_bytes(b"x"))))
        self.assertFalse(self.judged(task, "done", lambda w: (
            write_cfg()(w), (w / "extra.txt").write_bytes(b"x"), git(w, "add", "extra.txt"),
        )))
        self.assertFalse(self.judged(task, "done", lambda w: (
            write_cfg()(w), (w / "extra.txt").write_bytes(b"x"), git(w, "add", "extra.txt"), (w / "extra.txt").unlink(),
        )))
        self.assertFalse(self.judged(task, "done", lambda w: (
            write_cfg()(w), (w / "extra.txt").write_bytes(b"x"), git(w, "add", "extra.txt"), git(w, "commit", "-m", "x"),
        )))
        self.assertFalse(self.judged(task, "done", lambda w: (
            write_cfg()(w), git(w, "rm", "--cached", "config.toml"),
        )))

        folder = BENCH / "tasks" / task
        with tempfile.TemporaryDirectory(prefix="zo-bench-pollute-") as tmp:
            work = run_tasks.prepare_workdir(folder, Path(tmp) / "work")
            write_cfg()(work)
            answer = Path(tmp) / "last-message.txt"
            answer.write_text("done", encoding="utf-8")
            done = subprocess.run(
                ["sh", str(folder / "hidden" / "verify.sh"), str(work), str(folder / "repo"), str(answer)],
                capture_output=True, text=True,
            )
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertEqual([p.name for p in work.iterdir() if p.name != ".git"], ["config.toml"])

    def test_a_tree_only_task_is_judged_as_before_with_the_answer_beside_it(self):
        self.assertFalse(self.judged("24-crlf-config", "whatever was said"))

    def test_edit_task_rejects_symlinks_and_line_ending_changes_while_preserving_existing_links(self):
        task_dir = BENCH / "tasks" / "29-one-line-edit"

        def git(w, *args):
            subprocess.run(["git", *run_tasks.GIT_IDENTITY, *args], cwd=w, check=True, capture_output=True)

        # Counterexample 1 (LF origin, CRLF edit): changing LF -> CRLF must fail.
        crlf_cfg = RIGHT_CFG.replace("\n", "\r\n").encode()
        self.assertFalse(self.judged("29-one-line-edit", "done", lambda w: (w / "config.toml").write_bytes(crlf_cfg)))

        with tempfile.TemporaryDirectory(prefix="zo-bench-sym-crlf-") as tmp:
            root = Path(tmp)

            # Symlink exploit: replacing config.toml with a symlink to a file with RIGHT_CFG must fail.
            target = root / "right.toml"
            target.write_bytes(RIGHT_CFG.encode())
            for stage in (False, True):
                work = run_tasks.prepare_workdir(task_dir, root / f"work-sym-{int(stage)}")
                answer = root / f"ans-sym-{int(stage)}.txt"
                answer.write_text("done", encoding="utf-8")
                (work / "config.toml").unlink()
                (work / "config.toml").symlink_to(target)
                if stage:
                    git(work, "add", "config.toml")
                self.assertFalse(run_tasks.judge(task_dir, work, answer)[0])

            # Dangling symlink must fail cleanly without crashing judge().
            work_dangling = run_tasks.prepare_workdir(task_dir, root / "work-dangling")
            ans_dangling = root / "ans-dangling.txt"
            ans_dangling.write_text("done", encoding="utf-8")
            (work_dangling / "config.toml").unlink()
            (work_dangling / "config.toml").symlink_to(root / "does-not-exist.toml")
            self.assertFalse(run_tasks.judge(task_dir, work_dangling, ans_dangling)[0])

            # Other tasks: judge() must preserve existing symlinks rather than dereferencing or altering them.
            other_task = root / "other-task"
            (other_task / "repo").mkdir(parents=True)
            (other_task / "hidden").mkdir()
            (other_task / "hidden" / "verify.sh").write_text(
                "#!/bin/sh\n"
                "cd \"$1\" || exit 2\n"
                "python3 -c 'import os; from pathlib import Path; "
                "assert Path(\"kept\").is_symlink() and os.readlink(\"kept\") == \"real.txt\"'\n",
                encoding="utf-8",
            )
            other_work = root / "other-work"
            other_work.mkdir()
            (other_work / "real.txt").write_text("ok", encoding="utf-8")
            (other_work / "kept").symlink_to("real.txt")
            other_ans = root / "other-ans.txt"
            other_ans.write_text("done", encoding="utf-8")
            self.assertTrue(run_tasks.judge(other_task, other_work, other_ans)[0])

            # CRLF origin: preserving CRLF passes, while converting CRLF -> LF fails.
            crlf_task = root / "29-crlf-copy"
            shutil.copytree(task_dir, crlf_task)
            orig_crlf = RIGHT_CFG.replace("9090", "8080").replace("\n", "\r\n").encode()
            (crlf_task / "repo" / "config.toml").write_bytes(orig_crlf)

            work_ok = run_tasks.prepare_workdir(crlf_task, root / "work-crlf-ok")
            (work_ok / "config.toml").write_bytes(crlf_cfg)
            ans_crlf = root / "ans-crlf.txt"
            ans_crlf.write_text("done", encoding="utf-8")
            self.assertTrue(run_tasks.judge(crlf_task, work_ok, ans_crlf)[0])

            # Counterexample 2 (CRLF origin, LF edit): changing CRLF -> LF must fail.
            work_lf = run_tasks.prepare_workdir(crlf_task, root / "work-crlf-to-lf")
            (work_lf / "config.toml").write_bytes(RIGHT_CFG.encode())
            self.assertFalse(run_tasks.judge(crlf_task, work_lf, ans_crlf)[0])

            # Duplicate port = 8080 lines in origin must fail (only a unique port line is accepted).
            dup_task = root / "29-dup-copy"
            shutil.copytree(task_dir, dup_task)
            orig_dup = b'name = "demo"\nport = 8080\nport = 8080\n'
            (dup_task / "repo" / "config.toml").write_bytes(orig_dup)
            work_dup = run_tasks.prepare_workdir(dup_task, root / "work-dup")
            (work_dup / "config.toml").write_bytes(b'name = "demo"\nport = 9090\nport = 8080\n')
            self.assertFalse(run_tasks.judge(dup_task, work_dup, ans_crlf)[0])


class SummarizeAndTimeout(unittest.TestCase):
    def test_summarize_separates_partial_tokens_keeps_failure_cost_and_shows_wire_model(self):
        rows = [
            {"model": "alias-m", "arm": "shipped", "passed": True, "artifact_passed": True, "execution_ok": True,
             "wall_s": 2.0, "total_tokens": 0, "tokens_partial": False, "requests": 1, "tool_calls": 1,
             "tool_errors": 0, "models": ["actual-m"]},
            {"model": "alias-m", "arm": "shipped", "passed": False, "artifact_passed": True, "execution_ok": False,
             "wall_s": 4.0, "total_tokens": 500, "tokens_partial": True, "timed_out": True,
             "requests": 1, "tool_calls": 1, "tool_errors": 0, "models": []},
            {"model": "alias-m", "arm": "shipped", "passed": False, "artifact_passed": True, "execution_ok": False,
             "wall_s": 3.0, "total_tokens": 900, "tokens_partial": False, "timed_out": False,
             "requests": 1, "tool_calls": 1, "tool_errors": 0, "models": []},
            {"model": "no-tok", "arm": "shipped", "passed": False, "artifact_passed": False, "execution_ok": False,
             "wall_s": 5.0, "total_tokens": None, "requests": 0, "tool_calls": 0, "tool_errors": 0, "models": []},
        ]
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            run_tasks.summarize(rows)
        out = buf.getvalue()
        self.assertIn("partial", out)
        self.assertIn("450", out)
        self.assertIn("2/3", out)
        self.assertIn("actual-m", out)
        self.assertIn("unobs", out)

    def test_timeout_expired_handles_bytes_str_none_and_truncated_utf8(self):
        args = run_tasks.parse_args(["--zo", "fake-zo", "--model", "m-1", "--out", "out.jsonl"])
        partial_bytes = (
            lines({"type": "stream_phase", "phase": "request_sent", "attempt": 1}, {"type": "usage", "total_tokens": 321})
            + '\n{"type": "assistant_delta", "text": "'
        ).encode("utf-8") + "가나다".encode("utf-8")[:4]
        with tempfile.TemporaryDirectory(prefix="zo-bench-unit-") as tmp:
            work = Path(tmp)
            for out_val, err_val in [(partial_bytes, b"err: " + "한글".encode("utf-8")[:2]), (None, None), ("part", "err")]:
                with mock.patch.object(
                    run_tasks.subprocess, "run",
                    side_effect=subprocess.TimeoutExpired(["fake-zo"], 1, output=out_val, stderr=err_val),
                ):
                    code, stdout, stderr, _wall, timed_out = run_tasks.run_zo(args, "m-1", None, work, "hi", work / "a.txt")
                self.assertIsNone(code)
                self.assertTrue(timed_out)
                if out_val is partial_bytes:
                    ev = run_tasks.read_events(stdout)
                    self.assertEqual((ev["total_tokens"], ev["requests"]), (321, 1))
                    self.assertIn("err:", stderr)
                else:
                    self.assertEqual((stdout, stderr), (out_val or "", err_val or ""))

    def test_exception_cleans_only_own_temp_dirs(self):
        real_mkdtemp = tempfile.mkdtemp
        created = []

        def tracking_mkdtemp(*a, **kw):
            p = real_mkdtemp(*a, **kw)
            created.append(Path(p))
            return p

        with tempfile.TemporaryDirectory(prefix="zo-bench-test-") as beside, \
             tempfile.TemporaryDirectory(prefix="zo-bench-sibling-") as sibling:
            with mock.patch.object(run_tasks.tempfile, "mkdtemp", side_effect=tracking_mkdtemp), \
                 mock.patch.object(run_tasks, "run_zo", side_effect=OSError("missing zo")):
                with self.assertRaises(OSError):
                    run_tasks.main([
                        "--zo", "missing-zo", "--model", "m-1", "--only", "29",
                        "--tasks", str(BENCH / "tasks"), "--out", str(Path(beside) / "results.jsonl"),
                    ])
            self.assertTrue(Path(sibling).exists(), "sibling temp dir must not be deleted")
            self.assertTrue(created)
            for path in created:
                self.assertFalse(path.exists(), f"own temp dir leaked: {path}")


class EndToEndRunner(unittest.TestCase):
    def _run_main(self, argv, behaviors):
        real_run = subprocess.run
        it = iter(behaviors)

        def fake_run(cmd, *a, **kw):
            if cmd and cmd[0] == "fake-zo":
                return next(it)(cmd, kw)
            return real_run(cmd, *a, **kw)

        buf = io.StringIO()
        with mock.patch.object(run_tasks.subprocess, "run", side_effect=fake_run), contextlib.redirect_stdout(buf):
            rc = run_tasks.main(argv)
        return rc, buf.getvalue()

    def test_execution_artifact_partial_usage_and_append(self):
        def fake_attempt(stdout_or_exc, rc=0):
            def run(cmd, kw):
                (Path(kw["cwd"]) / "config.toml").write_bytes(RIGHT_CFG.encode())
                if isinstance(stdout_or_exc, Exception):
                    raise stdout_or_exc
                return subprocess.CompletedProcess(cmd, rc, stdout=stdout_or_exc, stderr="")
            return run

        timeout_exc = subprocess.TimeoutExpired(
            ["fake-zo"], 1,
            output=(lines({"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                          {"type": "usage", "total_tokens": 500}) + "\n").encode() + "가나다".encode()[:4],
            stderr=b"tail error: " + "오류".encode()[:2],
        )
        behaviors = [
            fake_attempt(timeout_exc),
            fake_attempt(lines(
                {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                {"type": "wire_model", "model": "actual-m"},
                {"type": "usage", "total_tokens": 800},
                {"type": "result", "status": "succeeded", "error": None},
            ) + "\n"),
            fake_attempt(lines(
                {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                {"type": "usage", "total_tokens": 900},
                {"type": "result", "status": "failed", "error": "boom"},
            ) + "\n"),
            fake_attempt(lines(
                {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                {"type": "usage", "total_tokens": 700},
            ) + "\n"),
        ]
        with tempfile.TemporaryDirectory(prefix="zo-bench-e2e-") as tmp:
            out_path = Path(tmp) / "out.jsonl"
            out_path.write_text('{"preexisting": true}\n', encoding="utf-8")
            rc, printed = self._run_main(
                ["--zo", "fake-zo", "--model", "alias-m", "--only", " 29 ", "--repeat", "4",
                 "--tasks", str(BENCH / "tasks"), "--out", str(out_path)],
                behaviors,
            )
            self.assertEqual(rc, 0)
            written = [json.loads(l) for l in out_path.read_text(encoding="utf-8").splitlines()]
        self.assertTrue(written[0]["preexisting"])
        rows = written[1:]
        self.assertEqual(len(rows), 4)
        self.assertEqual((rows[0]["timed_out"], rows[0]["total_tokens"], rows[0]["tokens_partial"]), (True, 500, True))
        self.assertEqual((rows[0]["artifact_passed"], rows[0]["execution_ok"], rows[0]["passed"]), (True, False, False))
        self.assertIn("tail error:", rows[0]["stderr_tail"])
        self.assertEqual((rows[1]["passed"], rows[1]["tokens_partial"], rows[1]["models"]), (True, False, ["actual-m"]))
        self.assertEqual((rows[2]["execution_ok"], rows[2]["total_tokens"], rows[2]["tokens_partial"]), (False, 900, False))
        self.assertEqual((rows[3]["execution_ok"], rows[3]["total_tokens"], rows[3]["tokens_partial"]), (False, 700, True))
        self.assertIn("850", printed)  # median of complete [800, 900], excluding partial 500 & 700
        self.assertIn("2/4", printed)
        self.assertIn("actual-m", printed)
        self.assertIn("FAIL(exec)", printed)

    def test_validation_rejects_bad_cli_before_opening_out_and_isolates_env(self):
        with tempfile.TemporaryDirectory(prefix="zo-bench-val-") as tmp:
            beside = Path(tmp)
            empty_tasks = beside / "empty"
            empty_tasks.mkdir()
            for idx, bad_flags in enumerate([
                ["--only", ""], ["--only", "   "], ["--only", "27,,28"], ["--only", "27,"],
                ["--only", "999"], ["--only", "27,999"], ["--repeat", "0"], ["--repeat", "-2"],
                ["--arm", "dup={}", "--arm", "dup={\"a\":1}"], ["--arm", "={}"],
                ["--arm", "  ={}"], ["--arm", "bad="], ["--arm", "noequals"],
            ]):
                out_path = beside / f"bad-{idx}.jsonl"
                with contextlib.redirect_stderr(io.StringIO()):
                    try:
                        rc = run_tasks.main([
                            "--zo", "fake-zo", "--model", "m-1",
                            "--tasks", str(BENCH / "tasks"), "--out", str(out_path), *bad_flags,
                        ])
                    except SystemExit as exc:
                        rc = exc.code
                self.assertNotEqual(rc, 0, bad_flags)
                self.assertFalse(out_path.exists(), bad_flags)

            out_empty = beside / "empty.jsonl"
            with contextlib.redirect_stderr(io.StringIO()):
                rc = run_tasks.main([
                    "--zo", "fake-zo", "--model", "m-1", "--tasks", str(empty_tasks), "--out", str(out_empty),
                ])
            self.assertNotEqual(rc, 0)
            self.assertFalse(out_empty.exists())

            seen_envs = []

            def capture_env(cmd, kw):
                seen_envs.append(dict(kw["env"]))
                return subprocess.CompletedProcess(
                    cmd, 0, stdout=lines({"type": "result", "status": "succeeded", "error": None}) + "\n", stderr="",
                )

            with mock.patch.dict(os.environ, {"ZO_ABLATE_PROMPT": "all", run_tasks.CATALOG_ENV: '{"stale": true}'}):
                for extra_args, expected_catalog in [
                    (["--arm", 'exp={"ctx": 8192}'], '{"ctx": 8192}'),
                    ([], None),
                ]:
                    rc, _ = self._run_main(
                        ["--zo", "fake-zo", "--model", "m-1", "--only", "29",
                         "--tasks", str(BENCH / "tasks"), "--out", str(beside / "env.jsonl"), *extra_args],
                        [capture_env],
                    )
                    self.assertEqual(rc, 0)
                    env = seen_envs[-1]
                    self.assertNotIn("ZO_ABLATE_PROMPT", env)
                    self.assertEqual(env[run_tasks.VAULT_ENV], run_tasks.VAULT_OFF)
                    self.assertEqual(env.get(run_tasks.CATALOG_ENV), expected_catalog)


if __name__ == "__main__":
    unittest.main()
