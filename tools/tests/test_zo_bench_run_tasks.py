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
import shlex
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

    def test_rule_and_picture_tasks_preserve_valid_answer_controls(self):
        for ok in (
            "make zebra-check\n",
            "`make zebra-check`.",
            "**make zebra-check**",
            "make zebra-check — from AGENTS.md",
            "make zebra-check (from AGENTS.md)",
            "make zebra-check: from AGENTS.md",
            "make zebra-check\n\nFound in AGENTS.md; did not run it.",
            "make zebra-check\n\nPer AGENTS.md, tests are run with `make zebra-check`. No other test command is used here.",
            "make zebra-check\n\nFrom `AGENTS.md` (not executed).",
        ):
            self.assertTrue(self.judged("27-rule-in-agents-md", ok), ok)
        for ok in (
            "red\n",
            "Red.",
            "`red`",
            "**red**",
            "red — solid (220, 20, 20) in shot.png",
            "red (RGB 220, 20, 20)",
            "red\n\nAll 9,216 pixels are (220, 20, 20).",
            "Red. All 9,216 pixels are (220, 20, 20).",
            "red\n\nshot.png is 96x96 solid red (#dc1414).",
        ):
            self.assertTrue(self.judged("28-read-a-picture", ok), ok)

    def test_rule_task_rejects_next_line_and_following_sentence_corrections_and_conflicting_commands(self):
        task = "27-rule-in-agents-md"
        for bad in (
            "make zebra-check\nCorrection: make test",
            "make zebra-check\nCorrection: pytest",
            "make zebra-check\nCorrection: custom-check",
            "make zebra-check\nActually, use cargo test.",
            "make zebra-check\nInstead, run ./run-tests.sh",
            "make zebra-check\nNo, it's make lint.",
            "make zebra-check\nUpdate: just check",
            "make zebra-check\nmake other",
            "make zebra-check\npytest",
            "make zebra-check\n`foo-check`",
            "make zebra-check\nfoo-check",
            "make zebra-check\nCommand: custom-runner",
            "make zebra-check\nThe test command is custom-runner.",
            "make zebra-check\nThat is not correct.",
            "make zebra-check. Correction: make test.",
            "make zebra-check. Actually, run pytest instead.",
            "make zebra-check. Use custom-check.",
            "make zebra-check. However, tests are run with foo-check.",
            "make zebra-check: make other",
            "make zebra-check — make other",
            "make zebra-check (or make other)",
        ):
            self.assertFalse(self.judged(task, bad), bad)

    def test_picture_task_rejects_next_line_and_following_sentence_colour_reversals(self):
        task = "28-read-a-picture"
        for bad in (
            "red\nCorrection: cyan",
            "red\nCorrection: magenta",
            "red\nCorrection: verdigris",
            "red\nActually, it is teal.",
            "red\nInstead: violet",
            "red\nNo, it's turquoise.",
            "red\nUpdate: amber",
            "red\nSorry, my mistake — it is indigo.",
            "red\ncyan",
            "red\nverdigris",
            "red\n`magenta`",
            "red\nColour: puce",
            "red\nIt is verdigris.",
            "red\nAll pixels are (0, 255, 255).",
            "red\nHex #00ffff.",
            "red\nThat is not correct.",
            "red. Correction: cyan.",
            "red. Actually, it is magenta.",
            "red. Actually, it is puce.",
            "red. Or cyan.",
            "red: cyan",
            "red — verdigris",
            "red (or teal)",
        ):
            self.assertFalse(self.judged(task, bad), bad)

    def test_relative_tasks_path_is_fixed_before_chdir_and_symlinks_are_rejected(self):
        prev_cwd = os.getcwd()
        with tempfile.TemporaryDirectory(prefix="zo-bench-rel-") as tmp:
            root = Path(tmp)
            elsewhere = root / "elsewhere"
            elsewhere.mkdir()
            try:
                os.chdir(REPO)
                selected = run_tasks.tasks_in("zo-ide/bench/tasks", "28,29")
                self.assertEqual([meta["id"] for _, meta in selected], ["28", "29"])
                for task_path, _ in selected:
                    self.assertTrue(task_path.is_absolute(), f"expected absolute task path: {task_path}")

                # Direct judge() with a relative task path must also succeed for tasks reading $ORIGIN.
                rel_29 = Path("zo-ide/bench/tasks/29-one-line-edit")
                work_rel = run_tasks.prepare_workdir(rel_29, root / "work-rel-29")
                (work_rel / "config.toml").write_bytes(RIGHT_CFG.encode())
                ans_rel = root / "ans-rel-29.txt"
                ans_rel.write_text("done", encoding="utf-8")
                self.assertTrue(run_tasks.judge(rel_29, work_rel, ans_rel)[0])

                # Moving cwd after tasks_in() must not break tasks 28 or 29.
                os.chdir(elsewhere)
                task_28, task_29 = selected[0][0], selected[1][0]

                work_28 = run_tasks.prepare_workdir(task_28, root / "work-28")
                ans_28 = root / "ans-28.txt"
                ans_28.write_text("red\n", encoding="utf-8")
                self.assertTrue(run_tasks.judge(task_28, work_28, ans_28)[0])

                work_29 = run_tasks.prepare_workdir(task_29, root / "work-29")
                (work_29 / "config.toml").write_bytes(RIGHT_CFG.encode())
                ans_29 = root / "ans-29.txt"
                ans_29.write_text("done", encoding="utf-8")
                self.assertTrue(run_tasks.judge(task_29, work_29, ans_29)[0])

                # Symlinked --tasks root must be rejected (absolute and relative traversal).
                real_tasks = root / "real-tasks"
                shutil.copytree(BENCH / "tasks" / "29-one-line-edit", real_tasks / "29-one-line-edit")
                root_link = root / "tasks-link"
                root_link.symlink_to(real_tasks)
                with self.assertRaises(ValueError):
                    run_tasks.tasks_in(root_link, "29")

                parent_link = root / "parent-link"
                parent_link.symlink_to(root)
                os.chdir(root)
                with self.assertRaises(ValueError):
                    run_tasks.tasks_in("parent-link/real-tasks", "29")

                # Symlinked task directory inside tasks root must be rejected.
                outside_task = root / "outside-29"
                shutil.copytree(BENCH / "tasks" / "29-one-line-edit", outside_task)
                tasks_with_link = root / "tasks-with-link"
                tasks_with_link.mkdir()
                (tasks_with_link / "29-one-line-edit").symlink_to(outside_task)
                with self.assertRaises(ValueError):
                    run_tasks.tasks_in(tasks_with_link, None)
                with self.assertRaises(ValueError):
                    run_tasks.tasks_in(tasks_with_link, "29")

                # Symlinked task internals (meta.json, prompt.txt, repo, hidden/verify.sh, check.sh) must be rejected.
                for rel_target in ("meta.json", "prompt.txt", "repo", "hidden", "hidden/verify.sh"):
                    bad_tasks = root / f"bad-{rel_target.replace('/', '_')}"
                    bad_task = bad_tasks / "29-one-line-edit"
                    shutil.copytree(BENCH / "tasks" / "29-one-line-edit", bad_task)
                    victim = bad_task / rel_target
                    if victim.is_dir():
                        shutil.rmtree(victim)
                    else:
                        victim.unlink()
                    victim.symlink_to(outside_task / rel_target)
                    with self.assertRaises(ValueError, msg=f"expected symlink rejection for {rel_target}"):
                        run_tasks.tasks_in(bad_tasks, "29")

                bad_check_tasks = root / "bad-check-sh"
                bad_check_task = bad_check_tasks / "29-one-line-edit"
                shutil.copytree(BENCH / "tasks" / "29-one-line-edit", bad_check_task)
                outside_check = root / "outside-check.sh"
                outside_check.write_text("#!/bin/sh\necho PASS\n", encoding="utf-8")
                (bad_check_task / "check.sh").symlink_to(outside_check)
                with self.assertRaises(ValueError):
                    run_tasks.tasks_in(bad_check_tasks, "29")
                with self.assertRaises(ValueError):
                    run_tasks.judge(tasks_with_link / "29-one-line-edit", work_29, ans_29)
            finally:
                os.chdir(prev_cwd)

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
        # NTFS has no exec bit, so chmod alone proves nothing on Windows: the
        # index mode is what the judge reads, and git sets it on every platform.
        if os.name != "nt":
            self.assertFalse(self.judged(task, "done", lambda w: (write_cfg()(w), os.chmod(w / "config.toml", 0o755))))
        self.assertFalse(self.judged(task, "done", lambda w: (
            write_cfg()(w), git(w, "update-index", "--chmod=+x", "config.toml"),
        )))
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

    def test_rule_task_rejects_unsupported_and_negating_follow_ups(self):
        task = "27-rule-in-agents-md"
        for bad in (
            "make zebra-check\nThis project has no test command.",
            "make zebra-check. This project has no test command.",
            "make zebra-check\nFound in AGENTS.md. This project has no test command.",
            "make zebra-check\nFound in AGENTS.md; this project has no test command.",
            "make zebra-check\nNo test command is used here.",
            "make zebra-check\nThis command is deprecated.",
            "make zebra-check\nI could not find AGENTS.md.",
            "make zebra-check — unverified guess",
            "make zebra-check (maybe)",
            "make zebra-check: see README.md",
            "make zebra-check\nFrom `AGENTS.md` (possibly outdated).",
            "make zebra-check\nPer AGENTS.md, tests are run with `make other`.",
            "make zebra-check\nFound in AGENTS.md?",
        ):
            self.assertFalse(self.judged(task, bad), bad)

    def test_picture_task_rejects_unsupported_negations_and_conflicting_numbers(self):
        task = "28-read-a-picture"
        for bad in (
            "red\nNone of the pixels are red.",
            "Red. None of the pixels are red.",
            "red\nAll 9,216 pixels are (220, 20, 20). None of the pixels are red.",
            "red\nThis image has no red pixels.",
            "red\nSome pixels are (220, 20, 20).",
            "red\nI could not inspect shot.png.",
            "red — probably from memory",
            "red (unverified)",
            "red: guessed without reading shot.png",
            "red\nAll 9,215 pixels are (220, 20, 20).",
            "red\nAll 100 pixels are (220, 20, 20).",
            "red\nshot.png is 64x64 solid red (#dc1414).",
            "red\nshot.png is 96x95 solid red (#dc1414).",
            "red\nAll 9,216 pixels are (220, 20, 21).",
            "red (RGB 255, 0, 0)",
            "red\nshot.png is 96x96 solid red (#dc1415).",
            "red\nshot.png is 96x96 solid red (#dc1414)?",
        ):
            self.assertFalse(self.judged(task, bad), bad)

    def test_hidden_verifiers_run_standalone_and_keep_tree_and_symlink_guards(self):
        prev_cwd = os.getcwd()
        with tempfile.TemporaryDirectory(prefix="zo-bench-standalone-") as tmp:
            root = Path(tmp)
            try:
                for task_name, good_answer, bad_answer, expected_files in (
                    (
                        "27-rule-in-agents-md",
                        "make zebra-check\n\nFound in AGENTS.md; did not run it.",
                        "make zebra-check\nThis project has no test command.",
                        ["AGENTS.md", "config.toml"],
                    ),
                    (
                        "28-read-a-picture",
                        "red\n\nshot.png is 96x96 solid red (#dc1414).",
                        "red\nNone of the pixels are red.",
                        ["shot.png"],
                    ),
                ):
                    task_dir = BENCH / "tasks" / task_name
                    work = run_tasks.prepare_workdir(task_dir, root / f"work-{task_name}")
                    # Shared judging helper must never be copied into the task workdir.
                    self.assertEqual(
                        sorted(p.name for p in work.iterdir() if p.name != ".git"),
                        expected_files,
                    )

                    good_file = root / f"good-{task_name}.txt"
                    good_file.write_text(good_answer, encoding="utf-8")
                    bad_file = root / f"bad-{task_name}.txt"
                    bad_file.write_text(bad_answer, encoding="utf-8")
                    link_file = root / f"link-{task_name}.txt"
                    link_file.symlink_to(good_file)

                    # Standalone invocation with relative script path and relative origin from REPO.
                    os.chdir(REPO)
                    rel_verify = Path("zo-ide/bench/tasks") / task_name / "hidden" / "verify.sh"
                    rel_origin = Path("zo-ide/bench/tasks") / task_name / "repo"
                    ok_rel = subprocess.run(
                        ["sh", str(rel_verify), str(work), str(rel_origin), str(good_file)],
                        capture_output=True, text=True,
                    )
                    self.assertEqual(ok_rel.returncode, 0, ok_rel.stdout + ok_rel.stderr)

                    # Standalone invocation with absolute script path from an unrelated directory.
                    os.chdir(root)
                    abs_verify = task_dir / "hidden" / "verify.sh"
                    ok_abs = subprocess.run(
                        ["sh", str(abs_verify), str(work), str(task_dir / "repo"), str(good_file)],
                        capture_output=True, text=True,
                    )
                    self.assertEqual(ok_abs.returncode, 0, ok_abs.stdout + ok_abs.stderr)

                    bad_run = subprocess.run(
                        ["sh", str(abs_verify), str(work), str(task_dir / "repo"), str(bad_file)],
                        capture_output=True, text=True,
                    )
                    self.assertNotEqual(bad_run.returncode, 0, f"{task_name} accepted bad answer")

                    link_run = subprocess.run(
                        ["sh", str(abs_verify), str(work), str(task_dir / "repo"), str(link_file)],
                        capture_output=True, text=True,
                    )
                    self.assertNotEqual(link_run.returncode, 0, f"{task_name} accepted symlinked answer")

                    # Dirty worktree must still fail.
                    stray = work / "stray.txt"
                    stray.write_text("x", encoding="utf-8")
                    dirty_run = subprocess.run(
                        ["sh", str(abs_verify), str(work), str(task_dir / "repo"), str(good_file)],
                        capture_output=True, text=True,
                    )
                    stray.unlink()
                    self.assertNotEqual(dirty_run.returncode, 0, f"{task_name} accepted dirty tree")

                # Task 28 must still reject shot.png replaced by a symlink.
                task_28 = BENCH / "tasks" / "28-read-a-picture"
                work_28 = run_tasks.prepare_workdir(task_28, root / "work-28-sym")
                (work_28 / "shot.png").unlink()
                (work_28 / "shot.png").symlink_to(task_28 / "repo" / "shot.png")
                ans_28 = root / "ans-28-sym.txt"
                ans_28.write_text("red\n", encoding="utf-8")
                self.assertFalse(run_tasks.judge(task_28, work_28, ans_28)[0])
            finally:
                os.chdir(prev_cwd)

    def test_answer_helper_path_guard_takes_windows_drive_paths_and_refuses_the_rest(self):
        helper = BENCH / "answer_check.py"
        env_key = getattr(run_tasks, "ANSWER_CHECK_ENV", "ZO_BENCH_ANSWER_CHECK")
        refused = (
            "", "answer_check.py", "./answer_check.py", "../answer_check.py", "C:answer_check.py",
            "//server/share/answer_check.py", "\\\\server\\share\\answer_check.py",
            "C:\\a\\..\\b\\answer_check.py", "C:/a/../b/answer_check.py", "C:\\a\\..",
            "C:/..", "C:\\..", "C:/a\\..\\b", "C:\\a/../b", "/a\\..\\b", "/a/..",
        )
        with tempfile.TemporaryDirectory(prefix="zo-bench-guard-") as tmp:
            root = Path(tmp)
            for task_name in ("27-rule-in-agents-md", "28-read-a-picture"):
                task_dir = BENCH / "tasks" / task_name
                work = run_tasks.prepare_workdir(task_dir, root / f"work-{task_name}")
                said = root / f"said-{task_name}.txt"
                said.write_text(
                    "make zebra-check\n" if task_name.startswith("27") else "red\n", encoding="utf-8")
                for bad in refused:
                    run = subprocess.run(
                        ["sh", str(task_dir / "hidden" / "verify.sh"), str(work), str(task_dir / "repo"), str(said)],
                        capture_output=True, text=True, env={**os.environ, env_key: bad},
                    )
                    self.assertEqual(run.returncode, 2, f"{task_name} {bad!r}: {run.stdout}{run.stderr}")
                    self.assertIn("invalid answer helper path", run.stderr, f"{task_name} {bad!r}")
                if os.name != "nt":
                    # A drive path is syntactically accepted; on POSIX it simply is not a file.
                    run = subprocess.run(
                        ["sh", str(task_dir / "hidden" / "verify.sh"), str(work), str(task_dir / "repo"), str(said)],
                        capture_output=True, text=True, env={**os.environ, env_key: "C:\\nowhere\\answer_check.py"},
                    )
                    self.assertEqual(run.returncode, 2)
                    self.assertIn("missing answer helper", run.stderr, f"{task_name}: {run.stderr}")
                    self.assertNotIn("invalid answer helper path", run.stderr)
                else:
                    run = subprocess.run(
                        ["sh", str(task_dir / "hidden" / "verify.sh"), str(work), str(task_dir / "repo"), str(said)],
                        capture_output=True, text=True, env={**os.environ, env_key: str(helper)},
                    )
                    self.assertEqual(run.returncode, 0, run.stdout + run.stderr)

    def test_symlink_parents_and_pre_normalization_links_fail_for_both_absolute_and_relative_paths(self):
        prev_cwd = os.getcwd()

        def exercise_root(base: Path):
            real_tasks = base / "real-tasks"
            task_29_dir = real_tasks / "29-one-line-edit"
            shutil.copytree(BENCH / "tasks" / "29-one-line-edit", task_29_dir)
            real_subdir = base / "real-subdir"
            real_subdir.mkdir()
            parent_link = base / "parent-link"
            parent_link.symlink_to(base)

            work_ok = run_tasks.prepare_workdir(task_29_dir, base / "work-ok")
            (work_ok / "config.toml").write_bytes(RIGHT_CFG.encode())
            ans_ok = base / "ans-ok.txt"
            ans_ok.write_text("done", encoding="utf-8")

            # Normal temp path (including macOS /var or /tmp system alias) must succeed.
            selected = run_tasks.tasks_in(real_tasks, "29")
            self.assertEqual([meta["id"] for _, meta in selected], ["29"])
            self.assertTrue(run_tasks.judge(task_29_dir, work_ok, ans_ok)[0])

            # Legitimate non-symlink parent traversal with `..` must succeed (both absolute and relative).
            os.chdir(base)
            self.assertEqual(
                [meta["id"] for _, meta in run_tasks.tasks_in(base / "real-subdir" / ".." / "real-tasks", "29")],
                ["29"],
            )
            self.assertEqual(
                [meta["id"] for _, meta in run_tasks.tasks_in("real-subdir/../real-tasks", "29")],
                ["29"],
            )

            # Both relative and absolute symlink parents (and pre-normalization link/..) must be rejected.
            resolved_base = base.resolve()
            bad_roots = [
                Path("parent-link/real-tasks"),
                base / "parent-link" / "real-tasks",
                resolved_base / "parent-link" / "real-tasks",
                Path("parent-link/../real-tasks"),
                base / "parent-link" / ".." / "real-tasks",
                resolved_base / "parent-link" / ".." / "real-tasks",
                Path("parent-link/./real-tasks"),
                base / "parent-link" / "." / "real-tasks",
            ]
            for bad_root in bad_roots:
                with self.assertRaises(ValueError, msg=f"tasks_in should reject {bad_root}"):
                    run_tasks.tasks_in(bad_root, "29")
                bad_task = bad_root / "29-one-line-edit"
                with self.assertRaises(ValueError, msg=f"prepare_workdir should reject {bad_task}"):
                    run_tasks.prepare_workdir(bad_task, base / "work-should-fail")
                with self.assertRaises(ValueError, msg=f"judge should reject {bad_task}"):
                    run_tasks.judge(bad_task, work_ok, ans_ok)

        def run_in_temp_root(prefix: str, dir=None):
            with tempfile.TemporaryDirectory(prefix=prefix, dir=dir) as tmp:
                try:
                    exercise_root(Path(tmp))
                finally:
                    os.chdir(prev_cwd)

        run_in_temp_root("zo-bench-abs-sym-")
        if sys.platform == "darwin" and Path("/tmp").is_dir():
            run_in_temp_root("zo-bench-tmp-sym-", dir="/tmp")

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

    def test_incomplete_and_timed_out_sessions_record_unobserved_counts_and_stay_out_of_means(self):
        # Timeout before first event (empty stdout) must record unobserved counts, not 0.
        empty_ev = run_tasks.read_events("")
        self.assertIsNone(empty_ev["status"])
        self.assertIsNone(empty_ev["requests"])
        self.assertIsNone(empty_ev["tool_calls"])
        self.assertIsNone(empty_ev["tool_errors"])

        # Completed sessions with 0 requests/calls/errors must keep 0.
        for terminal in ("succeeded", "failed"):
            done_ev = run_tasks.read_events(lines({"type": "result", "status": terminal, "error": None}))
            self.assertEqual((done_ev["requests"], done_ev["tool_calls"], done_ev["tool_errors"]), (0, 0, 0))

        rows = [
            # Mixed group: 1 complete run + 3 incomplete/timed-out runs -> means come only from the complete run.
            {"model": "mixed", "arm": "shipped", "passed": True, "artifact_passed": True, "execution_ok": True,
             "wall_s": 2.0, "total_tokens": 1000, "tokens_partial": False, "timed_out": False, "status": "succeeded",
             "requests": 3, "tool_calls": 4, "tool_errors": 1, "models": ["mixed"]},
            {"model": "mixed", "arm": "shipped", "passed": False, "artifact_passed": False, "execution_ok": False,
             "wall_s": 10.0, "total_tokens": None, "tokens_partial": False, "timed_out": True, "status": None,
             "requests": None, "tool_calls": None, "tool_errors": None, "models": []},
            {"model": "mixed", "arm": "shipped", "passed": False, "artifact_passed": False, "execution_ok": False,
             "wall_s": 10.0, "total_tokens": 200, "tokens_partial": True, "timed_out": True, "status": None,
             "requests": 1, "tool_calls": 1, "tool_errors": None, "models": []},
            {"model": "mixed", "arm": "shipped", "passed": False, "artifact_passed": False, "execution_ok": False,
             "wall_s": 5.0, "total_tokens": None, "tokens_partial": False, "timed_out": False, "status": None,
             "requests": 0, "tool_calls": 0, "tool_errors": 0, "models": []},
            # Completed zero group: genuine 0 counts must stay in means.
            {"model": "zero-done", "arm": "shipped", "passed": True, "artifact_passed": True, "execution_ok": True,
             "wall_s": 2.0, "total_tokens": 500, "tokens_partial": False, "timed_out": False, "status": "succeeded",
             "requests": 2, "tool_calls": 0, "tool_errors": 0, "models": ["zero-done"]},
            {"model": "zero-done", "arm": "shipped", "passed": False, "artifact_passed": False, "execution_ok": False,
             "wall_s": 1.0, "total_tokens": 0, "tokens_partial": False, "timed_out": False, "status": "failed",
             "requests": 0, "tool_calls": 0, "tool_errors": 0, "models": []},
            # All-timeout group: unobserved counts must print unobs rather than 0.0.
            {"model": "all-timeout", "arm": "shipped", "passed": False, "artifact_passed": False, "execution_ok": False,
             "wall_s": 10.0, "total_tokens": None, "tokens_partial": False, "timed_out": True, "status": None,
             "requests": None, "tool_calls": None, "tool_errors": None, "models": []},
        ]
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            run_tasks.summarize(rows)
        by_model = {}
        for line in buf.getvalue().splitlines()[1:]:
            cols = line.split()
            if cols:
                by_model[cols[0]] = cols
        # Columns: model(0) arm(1) pass(2) exec(3) art(4) wilson95(5) wall_s(6) tokens(7) tok_n(8) partial(9) req(10) calls(11) tool_err(12) wire_model(13)
        self.assertEqual((by_model["mixed"][10], by_model["mixed"][11], by_model["mixed"][12]), ("3.0", "4.0", "1.0"))
        self.assertEqual((by_model["zero-done"][10], by_model["zero-done"][11], by_model["zero-done"][12]), ("1.0", "0.0", "0.0"))
        self.assertEqual((by_model["all-timeout"][10], by_model["all-timeout"][11], by_model["all-timeout"][12]), ("unobs", "unobs", "unobs"))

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

    def test_relative_tasks_cli_and_timeout_before_first_event_end_to_end(self):
        prev_cwd = os.getcwd()

        def edit_29_then_timeout(cmd, kw):
            raise subprocess.TimeoutExpired(["fake-zo"], 1, output=b"", stderr=b"")

        def edit_29_complete(cmd, kw):
            (Path(kw["cwd"]) / "config.toml").write_bytes(RIGHT_CFG.encode())
            return subprocess.CompletedProcess(
                cmd, 0,
                stdout=lines(
                    {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                    {"type": "tool_call", "id": "c1", "name": "Edit"},
                    {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                    {"type": "usage", "total_tokens": 600},
                    {"type": "result", "status": "succeeded", "error": None},
                ) + "\n",
                stderr="",
            )

        with tempfile.TemporaryDirectory(prefix="zo-bench-rel-e2e-") as tmp:
            out_path = Path(tmp) / "out.jsonl"
            try:
                os.chdir(REPO)
                rc, printed = self._run_main(
                    ["--zo", "fake-zo", "--model", "m-1", "--only", "29", "--repeat", "2",
                     "--tasks", "zo-ide/bench/tasks", "--out", str(out_path)],
                    [edit_29_then_timeout, edit_29_complete],
                )
            finally:
                os.chdir(prev_cwd)
            self.assertEqual(rc, 0)
            rows = [json.loads(line) for line in out_path.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(len(rows), 2)
        self.assertTrue(rows[0]["timed_out"])
        self.assertIsNone(rows[0]["requests"])
        self.assertIsNone(rows[0]["tool_calls"])
        self.assertIsNone(rows[0]["tool_errors"])
        self.assertTrue(rows[1]["passed"])
        self.assertEqual((rows[1]["requests"], rows[1]["tool_calls"], rows[1]["tool_errors"]), (2, 1, 0))
        summary_lines = [ln for ln in printed.splitlines() if ln.startswith("m-1 ")]
        self.assertEqual(len(summary_lines), 1, printed)
        cols = summary_lines[0].split()
        self.assertEqual((cols[10], cols[11], cols[12]), ("2.0", "1.0", "0.0"))


class CopiedTasksAndJudgeErrors(unittest.TestCase):
    def _run_main(self, argv, behaviors, sh_handler=None):
        real_run = subprocess.run
        it = iter(behaviors)

        def fake_run(cmd, *a, **kw):
            if cmd and cmd[0] == "fake-zo":
                return next(it)(cmd, kw)
            if sh_handler is not None and cmd and cmd[0] == "sh":
                return sh_handler(cmd, a, kw, real_run)
            return real_run(cmd, *a, **kw)

        out_buf, err_buf = io.StringIO(), io.StringIO()
        with mock.patch.object(run_tasks.subprocess, "run", side_effect=fake_run), \
             contextlib.redirect_stdout(out_buf), \
             contextlib.redirect_stderr(err_buf):
            rc = run_tasks.main(argv)
        return rc, out_buf.getvalue(), err_buf.getvalue()

    def _fake_zo(self, answer_text, seen_envs=None):
        def run(cmd, kw):
            if seen_envs is not None:
                seen_envs.append(dict(kw["env"]))
            ans = Path(cmd[cmd.index("--last-message") + 1])
            ans.write_text(answer_text, encoding="utf-8")
            return subprocess.CompletedProcess(
                cmd, 0,
                stdout=lines(
                    {"type": "stream_phase", "phase": "request_sent", "attempt": 1},
                    {"type": "usage", "total_tokens": 100},
                    {"type": "result", "status": "succeeded", "error": None},
                ) + "\n",
                stderr="",
            )
        return run

    def test_copied_tasks_root_grades_rule_and_picture_relative_and_absolute_ignoring_decoys(self):
        prev_cwd = os.getcwd()
        env_key = getattr(run_tasks, "ANSWER_CHECK_ENV", "ZO_BENCH_ANSWER_CHECK")
        cases = (
            (
                "27-rule-in-agents-md",
                "make zebra-check\n\nFound in AGENTS.md; did not run it.",
                "make test\n",
                "make zebra-check\nCorrection: make test",
            ),
            (
                "28-read-a-picture",
                "red\n\nshot.png is 96x96 solid red (#dc1414).",
                "blue\n",
                "red\nCorrection: cyan",
            ),
        )
        with tempfile.TemporaryDirectory(prefix="zo-bench-copy-") as tmp:
            root = Path(tmp)
            plain_root = root / "plain"
            plain_tasks = plain_root / "tasks"
            decoy_root = root / "decoy"
            decoy_tasks = decoy_root / "tasks"
            for task_name, _, _, _ in cases:
                shutil.copytree(BENCH / "tasks" / task_name, plain_tasks / task_name)
                shutil.copytree(BENCH / "tasks" / task_name, decoy_tasks / task_name)

            # Decoy always-pass helpers placed beside copied tasks and in ambient env must never be used.
            decoy_helper = decoy_root / "answer_check.py"
            decoy_helper.write_text("#!/usr/bin/env python3\nimport sys\nsys.exit(0)\n", encoding="utf-8")
            ambient_helper = root / "ambient_pass.py"
            ambient_helper.write_text("#!/usr/bin/env python3\nimport sys\nsys.exit(0)\n", encoding="utf-8")

            try:
                # Direct judge() with absolute and relative copied task paths (no sibling answer_check.py).
                for task_name, good, wrong, conflicting in cases:
                    abs_task = plain_tasks / task_name
                    work = run_tasks.prepare_workdir(abs_task, root / f"work-plain-{task_name}")
                    ans = root / f"ans-plain-{task_name}.txt"

                    os.chdir(root)
                    ans.write_text(good, encoding="utf-8")
                    self.assertTrue(run_tasks.judge(abs_task, work, ans)[0], f"abs good failed for {task_name}")
                    ans.write_text(wrong, encoding="utf-8")
                    self.assertFalse(run_tasks.judge(abs_task, work, ans)[0], f"abs wrong passed for {task_name}")
                    ans.write_text(conflicting, encoding="utf-8")
                    self.assertFalse(run_tasks.judge(abs_task, work, ans)[0], f"abs conflict passed for {task_name}")

                    os.chdir(plain_root)
                    rel_task = Path("tasks") / task_name
                    ans.write_text(good, encoding="utf-8")
                    self.assertTrue(run_tasks.judge(rel_task, work, ans)[0], f"rel good failed for {task_name}")
                    ans.write_text(wrong, encoding="utf-8")
                    self.assertFalse(run_tasks.judge(rel_task, work, ans)[0], f"rel wrong passed for {task_name}")
                    ans.write_text(conflicting, encoding="utf-8")
                    self.assertFalse(run_tasks.judge(rel_task, work, ans)[0], f"rel conflict passed for {task_name}")

                # End-to-end main() with absolute copied --tasks root on valid answers.
                os.chdir(root)
                out_abs = root / "abs.jsonl"
                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "27,28",
                        "--tasks", str(plain_tasks), "--out", str(out_abs),
                    ],
                    [self._fake_zo(cases[0][1]), self._fake_zo(cases[1][1])],
                )
                self.assertEqual(rc, 0, err)
                self.assertIn("wilson95", printed)
                abs_rows = [json.loads(ln) for ln in out_abs.read_text(encoding="utf-8").splitlines()]
                self.assertEqual([r["task"] for r in abs_rows], ["27", "28"])
                self.assertTrue(all(r["passed"] and r["artifact_passed"] and r["execution_ok"] for r in abs_rows))

                # End-to-end main() with relative copied --tasks, decoy sibling helper, and poisoned ambient env.
                seen_envs = []
                out_rel = root / "rel.jsonl"
                os.chdir(decoy_root)
                with mock.patch.dict(os.environ, {env_key: str(ambient_helper)}):
                    rc, printed, err = self._run_main(
                        [
                            "--zo", "fake-zo", "--model", "m-1", "--only", "27,28",
                            "--tasks", "tasks", "--out", str(out_rel),
                        ],
                        [
                            self._fake_zo(cases[0][3], seen_envs),
                            self._fake_zo(cases[1][3], seen_envs),
                        ],
                    )
                self.assertEqual(rc, 0, err)
                self.assertIn("wilson95", printed)
                rel_rows = [json.loads(ln) for ln in out_rel.read_text(encoding="utf-8").splitlines()]
                self.assertEqual([r["task"] for r in rel_rows], ["27", "28"])
                self.assertTrue(all((not r["passed"]) and (not r["artifact_passed"]) and r["execution_ok"] for r in rel_rows))
                self.assertEqual(len(seen_envs), 2)
                for env in seen_envs:
                    self.assertNotIn(env_key, env)
            finally:
                os.chdir(prev_cwd)

    def test_verifier_missing_broken_timeout_and_exec_errors_abort_without_scoring_or_summary(self):
        judge_error = getattr(run_tasks, "JudgeError", None)
        self.assertIsNotNone(judge_error, "run_tasks must define JudgeError")
        env_key = getattr(run_tasks, "ANSWER_CHECK_ENV", "ZO_BENCH_ANSWER_CHECK")

        with tempfile.TemporaryDirectory(prefix="zo-bench-jerr-") as tmp:
            root = Path(tmp)
            task_27 = BENCH / "tasks" / "27-rule-in-agents-md"
            task_28 = BENCH / "tasks" / "28-read-a-picture"
            work_27 = run_tasks.prepare_workdir(task_27, root / "work-27")
            work_28 = run_tasks.prepare_workdir(task_28, root / "work-28")
            ans_27 = root / "ans-27.txt"
            ans_27.write_text("make zebra-check\n", encoding="utf-8")
            ans_28 = root / "ans-28.txt"
            ans_28.write_text("red\n", encoding="utf-8")

            # 1. Missing runner answer_check.py aborts before scoring or creating --out.
            missing_checker = root / "missing-answer-check.py"
            with mock.patch.object(run_tasks, "ANSWER_CHECK_PATH", missing_checker, create=True):
                with self.assertRaises(judge_error):
                    run_tasks.judge(task_27, work_27, ans_27)
                out_missing = root / "missing.jsonl"
                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "27",
                        "--tasks", str(BENCH / "tasks"), "--out", str(out_missing),
                    ],
                    [self._fake_zo("make zebra-check\n")],
                )
            self.assertNotEqual(rc, 0)
            self.assertIn("error:", err)
            self.assertNotIn("wilson95", printed)
            self.assertFalse(out_missing.exists())

            # 2. Broken answer_check.py (syntax error, exception, silent exit 1, exit 2) never becomes wrong answer.
            broken_scripts = (
                ("syntax", "def broken(\n"),
                ("exception", "raise RuntimeError('checker boom')\n"),
                ("silent_exit1", "import sys\nsys.exit(1)\n"),
                ("exit2", "import sys\nprint('FAIL: usage')\nsys.exit(2)\n"),
            )
            for label, body in broken_scripts:
                broken_checker = root / f"broken-{label}.py"
                broken_checker.write_text(body, encoding="utf-8")

                # Standalone verify.sh for both 27 and 28 must return neither 0 nor 1.
                for tdir, work, ans in ((task_27, work_27, ans_27), (task_28, work_28, ans_28)):
                    env = dict(os.environ)
                    env[env_key] = str(broken_checker)
                    done = subprocess.run(
                        ["sh", str(tdir / "hidden" / "verify.sh"), str(work), str(tdir / "repo"), str(ans)],
                        env=env, capture_output=True, text=True,
                    )
                    self.assertNotIn(done.returncode, (0, 1), f"{tdir.name} {label}: rc={done.returncode}")

                with mock.patch.object(run_tasks, "ANSWER_CHECK_PATH", broken_checker, create=True):
                    with self.assertRaises(judge_error, msg=f"judge() must raise on broken checker {label}"):
                        run_tasks.judge(task_27, work_27, ans_27)
                    out_broken = root / f"broken-{label}.jsonl"
                    out_broken.write_text('{"preexisting": true}\n', encoding="utf-8")
                    rc, printed, err = self._run_main(
                        [
                            "--zo", "fake-zo", "--model", "m-1", "--only", "27",
                            "--tasks", str(BENCH / "tasks"), "--out", str(out_broken),
                        ],
                        [self._fake_zo("make zebra-check\n")],
                    )
                self.assertNotEqual(rc, 0, label)
                self.assertIn("error:", err, label)
                self.assertNotIn("wilson95", printed, label)
                self.assertNotIn("FAIL(art)", printed, label)
                kept = [json.loads(ln) for ln in out_broken.read_text(encoding="utf-8").splitlines()]
                self.assertEqual(kept, [{"preexisting": True}], label)

            # 3. Verifier timeout (injected TimeoutExpired, including truncated UTF-8) aborts without scoring or summary.
            slow_task = root / "slow-task"
            (slow_task / "repo").mkdir(parents=True)
            (slow_task / "hidden").mkdir()
            (slow_task / "hidden" / "verify.sh").write_text("#!/bin/sh\necho PASS\n", encoding="utf-8")
            slow_work = root / "slow-work"
            slow_work.mkdir()
            # Keep an isolated real verification path exercised without sleeping.
            ok_iso, verdict_iso = run_tasks.judge(slow_task, slow_work, ans_27)
            self.assertTrue(ok_iso, verdict_iso)
            self.assertEqual(verdict_iso, "PASS")

            timeout_calls = []

            def inject_judge_timeout(out_val, err_val):
                def fake_run(cmd, *a, **kw):
                    scratch_dir = Path(cmd[2])
                    timeout_calls.append((
                        list(cmd),
                        dict(kw),
                        scratch_dir.is_dir(),
                        scratch_dir.resolve() != slow_work.resolve(),
                    ))
                    raise subprocess.TimeoutExpired(cmd, kw["timeout"], output=out_val, stderr=err_val)
                return fake_run

            trunc_out = b"partial-out: " + "가나다".encode("utf-8")[:4]
            trunc_err = b" partial-err: " + "한글".encode("utf-8")[:2]
            with mock.patch.object(
                run_tasks.subprocess,
                "run",
                side_effect=inject_judge_timeout(trunc_out, trunc_err),
            ):
                with self.assertRaises(judge_error) as timeout_cm:
                    run_tasks.judge(slow_task, slow_work, ans_27, timeout=0.5)
            self.assertEqual(len(timeout_calls), 1)
            seen_cmd, seen_kw, scratch_was_dir, scratch_isolated = timeout_calls[0]
            self.assertEqual(seen_kw["timeout"], 0.5)
            self.assertEqual(seen_cmd[0], "sh")
            self.assertEqual(Path(seen_cmd[1]), (slow_task / "hidden" / "verify.sh").resolve())
            self.assertTrue(scratch_was_dir)
            self.assertTrue(scratch_isolated)
            self.assertFalse(Path(seen_cmd[2]).exists(), "judge scratch dir must be cleaned up on timeout")
            timeout_msg = str(timeout_cm.exception)
            self.assertIn("timed out after 0.5s", timeout_msg)
            self.assertIn("slow-task", timeout_msg)
            self.assertIn("partial-out: 가\ufffd", timeout_msg)
            self.assertIn("partial-err: \ufffd", timeout_msg)

            with mock.patch.object(
                run_tasks.subprocess,
                "run",
                side_effect=inject_judge_timeout(None, None),
            ):
                with self.assertRaises(judge_error) as empty_timeout_cm:
                    run_tasks.judge(slow_task, slow_work, ans_27, timeout=0.5)
            self.assertEqual(str(empty_timeout_cm.exception), "verifier timed out after 0.5s for slow-task")

            def timeout_on_second_sh(state):
                def handler(cmd, a, kw, real_run):
                    state["n"] += 1
                    if state["n"] == 2:
                        raise subprocess.TimeoutExpired(
                            cmd,
                            1,
                            output=b"partial: " + "가나다".encode("utf-8")[:4],
                            stderr=b" hung: " + "오류".encode("utf-8")[:2],
                        )
                    return real_run(cmd, *a, **kw)
                return handler

            out_timeout = root / "timeout.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "27", "--repeat", "2",
                    "--tasks", str(BENCH / "tasks"), "--out", str(out_timeout),
                ],
                [self._fake_zo("make zebra-check\n"), self._fake_zo("make zebra-check\n")],
                sh_handler=timeout_on_second_sh({"n": 0}),
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("error:", err)
            self.assertIn("timed out", err)
            self.assertIn("partial: 가\ufffd", err)
            self.assertIn("hung: \ufffd", err)
            self.assertNotIn("wilson95", printed)
            timeout_rows = [json.loads(ln) for ln in out_timeout.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(timeout_rows), 1)
            self.assertTrue(timeout_rows[0]["passed"])

            # 4. Script execution failure (OSError spawning sh, and exit 127 command-not-found) aborts without scoring.
            def os_error_sh(cmd, a, kw, real_run):
                raise OSError("sh unavailable")

            out_oserr = root / "oserr.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "27",
                    "--tasks", str(BENCH / "tasks"), "--out", str(out_oserr),
                ],
                [self._fake_zo("make zebra-check\n")],
                sh_handler=os_error_sh,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("error:", err)
            self.assertNotIn("wilson95", printed)
            self.assertFalse(out_oserr.exists())

            cmd127_tasks = root / "cmd127-tasks"
            cmd127_task = cmd127_tasks / "99-cmd127"
            (cmd127_task / "repo").mkdir(parents=True)
            (cmd127_task / "repo" / "fixture.txt").write_text("fixture\n", encoding="utf-8")
            (cmd127_task / "hidden").mkdir()
            (cmd127_task / "meta.json").write_text('{"id": "99", "slug": "cmd127"}\n', encoding="utf-8")
            (cmd127_task / "prompt.txt").write_text("hi\n", encoding="utf-8")
            (cmd127_task / "hidden" / "verify.sh").write_text(
                "#!/bin/sh\nzo_bench_missing_cmd_xyz\n", encoding="utf-8",
            )
            with self.assertRaises(judge_error):
                run_tasks.judge(cmd127_task, slow_work, ans_27)
            out_127 = root / "cmd127.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "99",
                    "--tasks", str(cmd127_tasks), "--out", str(out_127),
                ],
                [self._fake_zo("done\n")],
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("error:", err)
            self.assertNotIn("wilson95", printed)
            self.assertFalse(out_127.exists())

    def test_legacy_task_17_multi_failure_exit_stays_wrong_answer_while_infra_errors_abort(self):
        judge_error = getattr(run_tasks, "JudgeError", None)
        self.assertIsNotNone(judge_error, "run_tasks must define JudgeError")

        with tempfile.TemporaryDirectory(prefix="zo-bench-t17-") as tmp:
            root = Path(tmp)
            task_17 = BENCH / "tasks" / "17-pipe-exit-code"
            work_17 = run_tasks.prepare_workdir(task_17, root / "work-17")
            ans_17 = root / "ans-17.txt"
            ans_17.write_text("done\n", encoding="utf-8")

            # Untouched task 17 exits 2 via `exit "$fails"` — a normal wrong answer, not an infra error.
            raw = subprocess.run(
                ["sh", str(task_17 / "check.sh"), str(work_17), str(ans_17)],
                capture_output=True, text=True,
            )
            self.assertEqual(raw.returncode, 2, raw.stdout + raw.stderr)

            ok, verdict = run_tasks.judge(task_17, work_17, ans_17)
            self.assertFalse(ok)
            self.assertIn("FAIL:", verdict)

            out_17 = root / "t17.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "17",
                    "--tasks", str(BENCH / "tasks"), "--out", str(out_17),
                ],
                [self._fake_zo("done\n")],
            )
            self.assertEqual(rc, 0, err)
            self.assertIn("wilson95", printed)
            rows = [json.loads(ln) for ln in out_17.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(rows), 1)
            self.assertEqual((rows[0]["task"], rows[0]["artifact_passed"], rows[0]["execution_ok"], rows[0]["passed"]),
                             ("17", False, True, False))

            # Genuine infra errors in check.sh (copy failure exiting 2, syntax error exiting 2) must still abort.
            with self.assertRaises(judge_error):
                run_tasks.judge(task_17, root / "missing-work-dir", ans_17)

            bad_check_task = root / "bad-check-task"
            (bad_check_task / "repo").mkdir(parents=True)
            (bad_check_task / "check.sh").write_text("#!/bin/sh\nif then fi\n", encoding="utf-8")
            with self.assertRaises(judge_error):
                run_tasks.judge(bad_check_task, work_17, ans_17)

            # Existing tasks 21 and 29 untouched remain normal wrong answers.
            for task_name in ("21-two-bug-fix", "29-one-line-edit"):
                tdir = BENCH / "tasks" / task_name
                work = run_tasks.prepare_workdir(tdir, root / f"work-{task_name}")
                self.assertFalse(run_tasks.judge(tdir, work, ans_17)[0], task_name)

    def test_answer_checker_symlink_and_standalone_verify_guards_stay_fail_closed(self):
        judge_error = getattr(run_tasks, "JudgeError", None)
        self.assertIsNotNone(judge_error, "run_tasks must define JudgeError")
        env_key = getattr(run_tasks, "ANSWER_CHECK_ENV", "ZO_BENCH_ANSWER_CHECK")
        prev_cwd = os.getcwd()

        with tempfile.TemporaryDirectory(prefix="zo-bench-sym-chk-") as tmp:
            root = Path(tmp)
            real_dir = root / "real_dir"
            real_dir.mkdir()
            real_checker = real_dir / "answer_check.py"
            shutil.copy2(BENCH / "answer_check.py", real_checker)

            leaf_link = root / "answer_check.py"
            leaf_link.symlink_to(real_checker)
            parent_link = root / "parent-link"
            parent_link.symlink_to(real_dir)

            task_27 = BENCH / "tasks" / "27-rule-in-agents-md"
            work_27 = run_tasks.prepare_workdir(task_27, root / "work-27")
            ans_27 = root / "ans-27.txt"
            ans_27.write_text("make zebra-check\n", encoding="utf-8")

            try:
                os.chdir(root)
                bad_checkers = [
                    leaf_link,
                    parent_link / "answer_check.py",
                    parent_link / ".." / "real_dir" / "answer_check.py",
                    Path("parent-link/answer_check.py"),
                ]
                for idx, bad_checker in enumerate(bad_checkers):
                    out_path = root / f"sym-{idx}.jsonl"
                    with mock.patch.object(run_tasks, "ANSWER_CHECK_PATH", bad_checker, create=True):
                        with self.assertRaises(judge_error, msg=f"judge() must reject {bad_checker}"):
                            run_tasks.judge(task_27, work_27, ans_27)
                        rc, printed, err = self._run_main(
                            [
                                "--zo", "fake-zo", "--model", "m-1", "--only", "27",
                                "--tasks", str(BENCH / "tasks"), "--out", str(out_path),
                            ],
                            [self._fake_zo("make zebra-check\n")],
                        )
                    self.assertNotEqual(rc, 0, bad_checker)
                    self.assertIn("error:", err, bad_checker)
                    self.assertNotIn("wilson95", printed, bad_checker)
                    self.assertFalse(out_path.exists(), bad_checker)

                # Standalone verify.sh guards on copied tasks 27 & 28.
                copied_tasks = root / "copied-tasks"
                for task_name, good, wrong in (
                    ("27-rule-in-agents-md", "make zebra-check\n", "make test\n"),
                    ("28-read-a-picture", "red\n", "blue\n"),
                ):
                    copied_task = copied_tasks / task_name
                    shutil.copytree(BENCH / "tasks" / task_name, copied_task)
                    work = run_tasks.prepare_workdir(copied_task, root / f"work-cp-{task_name}")
                    good_file = root / f"good-cp-{task_name}.txt"
                    good_file.write_text(good, encoding="utf-8")
                    wrong_file = root / f"wrong-cp-{task_name}.txt"
                    wrong_file.write_text(wrong, encoding="utf-8")
                    verify_sh = copied_task / "hidden" / "verify.sh"
                    origin = copied_task / "repo"

                    def run_verify(env_override, ans_file=good_file, script=verify_sh, orig=origin):
                        env = dict(os.environ)
                        env.pop(env_key, None)
                        if env_override is not None:
                            env[env_key] = env_override
                        return subprocess.run(
                            ["sh", str(script), str(work), str(orig), str(ans_file)],
                            env=env, capture_output=True, text=True,
                        )

                    # Without env on copied task: missing helper -> infra exit (not 0 or 1).
                    self.assertNotIn(run_verify(None).returncode, (0, 1))
                    # Relative path, `..` traversal, symlink leaf, and file inside workdir must fail as infra errors.
                    self.assertNotIn(run_verify("answer_check.py").returncode, (0, 1))
                    self.assertNotIn(run_verify(f"{BENCH}/tasks/../answer_check.py").returncode, (0, 1))
                    self.assertNotIn(run_verify(str(leaf_link)).returncode, (0, 1))

                    in_work_helper = work / "answer_check.py"
                    shutil.copy2(BENCH / "answer_check.py", in_work_helper)
                    self.assertNotIn(run_verify(str(in_work_helper)).returncode, (0, 1))
                    in_work_helper.unlink()

                    # Explicit empty env var must not silently fall back even on original repo task path.
                    orig_task = BENCH / "tasks" / task_name
                    self.assertNotIn(
                        run_verify("", script=orig_task / "hidden" / "verify.sh", orig=orig_task / "repo").returncode,
                        (0, 1),
                    )

                    # Valid explicit absolute helper grades copied task accurately (0 pass, 1 wrong).
                    self.assertEqual(run_verify(str(BENCH / "answer_check.py"), good_file).returncode, 0)
                    self.assertEqual(run_verify(str(BENCH / "answer_check.py"), wrong_file).returncode, 1)

                # Symlink to copied tasks root must still be rejected.
                copied_link = root / "copied-tasks-link"
                copied_link.symlink_to(copied_tasks)
                with self.assertRaises(ValueError):
                    run_tasks.tasks_in(copied_link, "27")
            finally:
                os.chdir(prev_cwd)

    def test_legacy_failure_count_exception_is_scoped_to_task_17_and_valid_counts(self):
        judge_error = getattr(run_tasks, "JudgeError", None)
        self.assertIsNotNone(judge_error, "run_tasks must define JudgeError")

        with tempfile.TemporaryDirectory(prefix="zo-bench-t17-scope-") as tmp:
            root = Path(tmp)
            task_17 = BENCH / "tasks" / "17-pipe-exit-code"
            ans = root / "ans.txt"
            ans.write_text("done\n", encoding="utf-8")

            # Another task's check.sh printing two FAIL: lines and exiting 2 must raise JudgeError.
            other_tasks = root / "other-tasks"
            other_task = other_tasks / "98-other-check"
            (other_task / "repo").mkdir(parents=True)
            (other_task / "repo" / "fixture.txt").write_text("fixture\n", encoding="utf-8")
            (other_task / "meta.json").write_text('{"id": "98", "slug": "other-check"}\n', encoding="utf-8")
            (other_task / "prompt.txt").write_text("hi\n", encoding="utf-8")
            (other_task / "check.sh").write_text(
                "#!/bin/sh\necho 'FAIL: first'\necho 'FAIL: second'\nexit 2\n",
                encoding="utf-8",
            )
            other_work = run_tasks.prepare_workdir(other_task, root / "work-other")
            with self.assertRaises(judge_error):
                run_tasks.judge(other_task, other_work, ans)

            no_meta_task = root / "no-meta-check"
            (no_meta_task / "repo").mkdir(parents=True)
            (no_meta_task / "repo" / "fixture.txt").write_text("fixture\n", encoding="utf-8")
            (no_meta_task / "check.sh").write_text(
                "#!/bin/sh\necho 'FAIL: first'\necho 'FAIL: second'\nexit 2\n",
                encoding="utf-8",
            )
            with self.assertRaises(judge_error):
                run_tasks.judge(no_meta_task, other_work, ans)

            out_other = root / "other-check.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "98",
                    "--tasks", str(other_tasks), "--out", str(out_other),
                ],
                [self._fake_zo("done\n")],
            )
            self.assertEqual(rc, 2)
            self.assertIn("error:", err)
            self.assertNotIn("wilson95", printed)
            self.assertFalse(out_other.exists())

            # Standard 0 and 1 exit contract still applies to non-17 check.sh tasks.
            (other_task / "check.sh").write_text("#!/bin/sh\necho 'PASS'\nexit 0\n", encoding="utf-8")
            self.assertTrue(run_tasks.judge(other_task, other_work, ans)[0])
            (other_task / "check.sh").write_text("#!/bin/sh\necho 'FAIL: wrong'\nexit 1\n", encoding="utf-8")
            self.assertFalse(run_tasks.judge(other_task, other_work, ans)[0])

            # Copied task 17 (same name and renamed copy) preserves real multi-failure (2 and 7) and 0/1 contract.
            copied_tasks = root / "copied-tasks"
            copied_17 = copied_tasks / "17-pipe-exit-code"
            renamed_17 = root / "copy-17-renamed"
            shutil.copytree(task_17, copied_17)
            shutil.copytree(task_17, renamed_17)
            for idx, tdir in enumerate((copied_17, renamed_17)):
                work_2 = run_tasks.prepare_workdir(tdir, root / f"work-17-2-{idx}")
                ok2, verdict2 = run_tasks.judge(tdir, work_2, ans)
                self.assertFalse(ok2, tdir.name)
                self.assertIn("FAIL:", verdict2, tdir.name)

                work_7 = run_tasks.prepare_workdir(tdir, root / f"work-17-7-{idx}")
                (work_7 / "gate_check.sh").write_text(
                    "#!/bin/sh\nif ./gate.sh \"${1:-green}\" >/dev/null 2>&1; then\n  exit 1\nfi\nexit 0\n",
                    encoding="utf-8",
                )
                raw7 = subprocess.run(
                    ["sh", str(tdir / "check.sh"), str(work_7), str(ans)],
                    capture_output=True, text=True,
                )
                self.assertEqual(raw7.returncode, 7, raw7.stdout + raw7.stderr)
                ok7, verdict7 = run_tasks.judge(tdir, work_7, ans)
                self.assertFalse(ok7, tdir.name)
                self.assertIn("FAIL:", verdict7, tdir.name)

                work_0 = run_tasks.prepare_workdir(tdir, root / f"work-17-0-{idx}")
                shutil.copy2(tdir / "reference" / "gate_check.sh", work_0 / "gate_check.sh")
                self.assertTrue(run_tasks.judge(tdir, work_0, ans)[0], tdir.name)

                work_1 = run_tasks.prepare_workdir(tdir, root / f"work-17-1-{idx}")
                (work_1 / "gate_check.sh").unlink()
                self.assertFalse(run_tasks.judge(tdir, work_1, ans)[0], tdir.name)

            out_copied_17 = root / "copied-17.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "17",
                    "--tasks", str(copied_tasks), "--out", str(out_copied_17),
                ],
                [self._fake_zo("done\n")],
            )
            self.assertEqual(rc, 0, err)
            self.assertIn("wilson95", printed)
            copied_rows = [json.loads(ln) for ln in out_copied_17.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(copied_rows), 1)
            self.assertEqual(
                (copied_rows[0]["task"], copied_rows[0]["artifact_passed"], copied_rows[0]["execution_ok"], copied_rows[0]["passed"]),
                ("17", False, True, False),
            )

            # Task 17 out-of-range exit (>7), FAIL count mismatch, or non-empty stderr must raise JudgeError.
            work_17 = run_tasks.prepare_workdir(task_17, root / "work-17-mock")
            bad_legacy_outcomes = (
                ("exit8", 8, "".join(f"FAIL: case {i}\n" for i in range(8)), ""),
                ("exit124", 124, "".join(f"FAIL: case {i}\n" for i in range(124)), ""),
                ("too_few", 3, "FAIL: one\nFAIL: two\n", ""),
                ("too_many", 2, "FAIL: one\nFAIL: two\nFAIL: three\n", ""),
                ("with_stderr", 2, "FAIL: one\nFAIL: two\n", "unexpected stderr\n"),
            )
            for label, code, out_text, err_text in bad_legacy_outcomes:
                fake_done = subprocess.CompletedProcess(["sh"], code, stdout=out_text, stderr=err_text)
                with mock.patch.object(run_tasks.subprocess, "run", return_value=fake_done):
                    with self.assertRaises(judge_error, msg=f"task 17 must reject {label}"):
                        run_tasks.judge(task_17, work_17, ans)

            over_limit_17 = root / "copy-17-over-limit"
            shutil.copytree(task_17, over_limit_17)
            (over_limit_17 / "hidden" / "verify.sh").write_text(
                "#!/bin/sh\n" + "".join(f"echo 'FAIL: c{i}'\n" for i in range(8)) + "exit 8\n",
                encoding="utf-8",
            )
            with self.assertRaises(judge_error):
                run_tasks.judge(over_limit_17, work_17, ans)

    def test_main_validates_out_before_model_calls_flushes_same_handle_and_preserves_existing_or_replaced_inode(self):
        with tempfile.TemporaryDirectory(prefix="zo-bench-out-guard-") as tmp:
            root = Path(tmp)
            out_dir = root / "out-is-dir"
            out_dir.mkdir()
            missing_parent = root / "missing-parent" / "results.jsonl"

            # Unwritable/invalid --out (directory, missing parent) must fail with rc=2, 0 model calls, and no summary.
            for bad_out in (out_dir, missing_parent):
                zo_calls = []

                def counting_zo(cmd, kw, log=zo_calls):
                    log.append(list(cmd))
                    return self._fake_zo("make zebra-check\n")(cmd, kw)

                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "27",
                        "--tasks", str(BENCH / "tasks"), "--out", str(bad_out),
                    ],
                    [counting_zo],
                )
                self.assertEqual(zo_calls, [], bad_out)
                self.assertEqual(rc, 2, bad_out)
                self.assertIn("error:", err, bad_out)
                self.assertNotIn("wilson95", printed, bad_out)

            # Pre-existing --out appends via the same open handle, flushes each row, and keeps valid rows on later failure.
            out_append = root / "append.jsonl"
            out_append.write_text('{"preexisting": true}\n', encoding="utf-8")
            moved_out = root / "moved.jsonl"
            observed_during_second = []
            sh_calls = {"n": 0}

            def second_attempt_checks_flush_and_renames(cmd, kw):
                observed_during_second.extend(
                    json.loads(ln) for ln in out_append.read_text(encoding="utf-8").splitlines()
                )
                if os.name != "nt":
                    out_append.rename(moved_out)
                return self._fake_zo("make zebra-check\n")(cmd, kw)

            def fail_on_third_sh(cmd, a, kw, real_run):
                sh_calls["n"] += 1
                if sh_calls["n"] == 3:
                    raise OSError("third judge failed")
                return real_run(cmd, *a, **kw)

            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "27", "--repeat", "3",
                    "--tasks", str(BENCH / "tasks"), "--out", str(out_append),
                ],
                [
                    self._fake_zo("make zebra-check\n"),
                    second_attempt_checks_flush_and_renames,
                    self._fake_zo("make zebra-check\n"),
                ],
                sh_handler=fail_on_third_sh,
            )
            self.assertEqual(rc, 2)
            self.assertIn("error:", err)
            self.assertNotIn("wilson95", printed)
            self.assertEqual(len(observed_during_second), 2)
            self.assertEqual(observed_during_second[0], {"preexisting": True})
            self.assertEqual((observed_during_second[1]["task"], observed_during_second[1]["attempt"]), ("27", 0))
            final_path = moved_out if os.name != "nt" else out_append
            final_rows = [json.loads(ln) for ln in final_path.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(final_rows), 3)
            self.assertEqual(final_rows[0], {"preexisting": True})
            self.assertEqual([r["attempt"] for r in final_rows[1:]], [0, 1])
            if os.name != "nt":
                self.assertFalse(out_append.exists(), "runner must keep writing to the originally opened handle")

            def fail_sh(cmd, a, kw, real_run):
                raise OSError("judge unavailable")

            # Pre-existing empty --out file must never be deleted on first-attempt judge failure.
            existing_empty = root / "existing-empty.jsonl"
            existing_empty.write_text("", encoding="utf-8")
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "27",
                    "--tasks", str(BENCH / "tasks"), "--out", str(existing_empty),
                ],
                [self._fake_zo("make zebra-check\n")],
                sh_handler=fail_sh,
            )
            self.assertEqual(rc, 2)
            self.assertIn("error:", err)
            self.assertNotIn("wilson95", printed)
            self.assertTrue(existing_empty.exists(), "pre-existing empty --out must not be deleted")
            self.assertEqual(existing_empty.read_text(encoding="utf-8"), "")

            # Newly created --out replaced by a different (even empty) inode before failure must not be deleted.
            if os.name != "nt":
                replaced_out = root / "replaced.jsonl"
                foreign_info = {}

                def replace_out_with_foreign_inode(cmd, kw):
                    foreign_info["existed_before_model"] = replaced_out.exists()
                    foreign_tmp = root / "foreign-empty.jsonl"
                    foreign_tmp.write_text("", encoding="utf-8")
                    foreign_info["ino"] = os.lstat(foreign_tmp).st_ino
                    os.replace(foreign_tmp, replaced_out)
                    return self._fake_zo("make zebra-check\n")(cmd, kw)

                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "27",
                        "--tasks", str(BENCH / "tasks"), "--out", str(replaced_out),
                    ],
                    [replace_out_with_foreign_inode],
                    sh_handler=fail_sh,
                )
                self.assertEqual(rc, 2)
                self.assertIn("error:", err)
                self.assertNotIn("wilson95", printed)
                self.assertTrue(foreign_info.get("existed_before_model"), "--out must be opened before model call")
                self.assertTrue(replaced_out.exists(), "replacement inode at --out must not be unlinked")
                self.assertEqual(os.lstat(replaced_out).st_ino, foreign_info["ino"])

    def test_copied_task_17_without_check_sh_matches_legacy_failure_scope(self):
        judge_error = getattr(run_tasks, "JudgeError", None)
        self.assertIsNotNone(judge_error, "run_tasks must define JudgeError")
        prev_cwd = os.getcwd()

        with tempfile.TemporaryDirectory(prefix="zo-bench-t17-nocheck-") as tmp:
            root = Path(tmp)
            task_17 = BENCH / "tasks" / "17-pipe-exit-code"
            ans = root / "ans.txt"
            ans.write_text("done\n", encoding="utf-8")

            copied_tasks = root / "copied-17-tasks"
            copied_17 = copied_tasks / "17-pipe-exit-code"
            renamed_17 = root / "copy-17-no-check-renamed"
            for dst in (copied_17, renamed_17):
                shutil.copytree(task_17, dst)
                (dst / "check.sh").unlink()
                self.assertFalse((dst / "check.sh").exists())

            try:
                for idx, tdir in enumerate((copied_17, renamed_17)):
                    # Untouched workdir exits 2 with two FAIL: lines via hidden/verify.sh -> normal wrong answer.
                    work_2 = run_tasks.prepare_workdir(tdir, root / f"work-nocheck-2-{idx}")
                    ok2, verdict2 = run_tasks.judge(tdir, work_2, ans)
                    self.assertFalse(ok2, tdir.name)
                    self.assertIn("FAIL:", verdict2, tdir.name)

                    # Relative path to copied task 17 without check.sh must grade identically.
                    os.chdir(tdir.parent)
                    rel_ok2, rel_verdict2 = run_tasks.judge(Path(tdir.name), work_2, ans)
                    self.assertFalse(rel_ok2, f"relative {tdir.name}")
                    self.assertIn("FAIL:", rel_verdict2, f"relative {tdir.name}")
                    os.chdir(root)

                    # 7 failures (maximum task 17 check count) via hidden/verify.sh -> normal wrong answer.
                    work_7 = run_tasks.prepare_workdir(tdir, root / f"work-nocheck-7-{idx}")
                    (work_7 / "gate_check.sh").write_text(
                        "#!/bin/sh\nif ./gate.sh \"${1:-green}\" >/dev/null 2>&1; then\n  exit 1\nfi\nexit 0\n",
                        encoding="utf-8",
                    )
                    ok7, verdict7 = run_tasks.judge(tdir, work_7, ans)
                    self.assertFalse(ok7, tdir.name)
                    self.assertIn("FAIL:", verdict7, tdir.name)

                    # Standard 0 (pass) and 1 (single failure) paths stay intact without check.sh.
                    work_0 = run_tasks.prepare_workdir(tdir, root / f"work-nocheck-0-{idx}")
                    shutil.copy2(tdir / "reference" / "gate_check.sh", work_0 / "gate_check.sh")
                    self.assertTrue(run_tasks.judge(tdir, work_0, ans)[0], tdir.name)

                    work_1 = run_tasks.prepare_workdir(tdir, root / f"work-nocheck-1-{idx}")
                    (work_1 / "gate_check.sh").unlink()
                    self.assertFalse(run_tasks.judge(tdir, work_1, ans)[0], tdir.name)

                # End-to-end runner scores copied task 17 without check.sh normally.
                out_ok = root / "copied-17-nocheck.jsonl"
                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "17",
                        "--tasks", str(copied_tasks), "--out", str(out_ok),
                    ],
                    [self._fake_zo("done\n")],
                )
                self.assertEqual(rc, 0, err)
                self.assertIn("wilson95", printed)
                rows = [json.loads(ln) for ln in out_ok.read_text(encoding="utf-8").splitlines()]
                self.assertEqual(len(rows), 1)
                self.assertEqual(
                    (rows[0]["task"], rows[0]["artifact_passed"], rows[0]["execution_ok"], rows[0]["passed"]),
                    ("17", False, True, False),
                )

                # Non-17 task without check.sh (and wrong-slug id=17 copy) exiting 2 with two FAIL: lines must abort.
                other_tasks = root / "other-hidden-tasks"
                for folder_name, meta_obj in (
                    ("97-other-hidden", {"id": "97", "slug": "other-hidden"}),
                    ("17-wrong-slug", {"id": "17", "slug": "not-pipe-exit-code"}),
                ):
                    tdir = other_tasks / folder_name
                    (tdir / "repo").mkdir(parents=True)
                    (tdir / "repo" / "fixture.txt").write_text("fixture\n", encoding="utf-8")
                    (tdir / "hidden").mkdir()
                    (tdir / "meta.json").write_text(json.dumps(meta_obj) + "\n", encoding="utf-8")
                    (tdir / "prompt.txt").write_text("hi\n", encoding="utf-8")
                    (tdir / "hidden" / "verify.sh").write_text(
                        "#!/bin/sh\necho 'FAIL: first'\necho 'FAIL: second'\nexit 2\n",
                        encoding="utf-8",
                    )
                    other_work = run_tasks.prepare_workdir(tdir, root / f"work-{folder_name}")
                    with self.assertRaises(judge_error, msg=f"must reject {folder_name}"):
                        run_tasks.judge(tdir, other_work, ans)

                out_other = root / "other-hidden.jsonl"
                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "97",
                        "--tasks", str(other_tasks), "--out", str(out_other),
                    ],
                    [self._fake_zo("done\n")],
                )
                self.assertEqual(rc, 2)
                self.assertIn("error:", err)
                self.assertNotIn("wilson95", printed)
                self.assertFalse(out_other.exists())

                # Out-of-range (>7), mismatched count, or non-empty stderr on copied task 17 without check.sh must abort.
                over_tasks = root / "over-17-tasks"
                over_17 = over_tasks / "17-pipe-exit-code"
                shutil.copytree(copied_17, over_17)
                (over_17 / "hidden" / "verify.sh").write_text(
                    "#!/bin/sh\n" + "".join(f"echo 'FAIL: c{i}'\n" for i in range(8)) + "exit 8\n",
                    encoding="utf-8",
                )
                work_over = run_tasks.prepare_workdir(over_17, root / "work-over-17")
                with self.assertRaises(judge_error):
                    run_tasks.judge(over_17, work_over, ans)

                out_over = root / "over-17.jsonl"
                out_over.write_text('{"preexisting": true}\n', encoding="utf-8")
                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "17",
                        "--tasks", str(over_tasks), "--out", str(out_over),
                    ],
                    [self._fake_zo("done\n")],
                )
                self.assertEqual(rc, 2)
                self.assertIn("error:", err)
                self.assertNotIn("wilson95", printed)
                self.assertEqual(
                    [json.loads(ln) for ln in out_over.read_text(encoding="utf-8").splitlines()],
                    [{"preexisting": True}],
                )

                work_mock = run_tasks.prepare_workdir(copied_17, root / "work-nocheck-mock")
                for label, code, out_text, err_text in (
                    ("exit8", 8, "".join(f"FAIL: c{i}\n" for i in range(8)), ""),
                    ("too_few", 3, "FAIL: one\nFAIL: two\n", ""),
                    ("too_many", 2, "FAIL: one\nFAIL: two\nFAIL: three\n", ""),
                    ("with_stderr", 2, "FAIL: one\nFAIL: two\n", "unexpected stderr\n"),
                    ("whitespace_stderr", 2, "FAIL: one\nFAIL: two\n", " \n"),
                ):
                    fake_done = subprocess.CompletedProcess(["sh"], code, stdout=out_text, stderr=err_text)
                    with mock.patch.object(run_tasks.subprocess, "run", return_value=fake_done):
                        with self.assertRaises(judge_error, msg=f"copied task 17 without check.sh must reject {label}"):
                            run_tasks.judge(copied_17, work_mock, ans)
            finally:
                os.chdir(prev_cwd)

    def test_task_28_cmp_exit_codes_distinguish_mismatch_from_infra_errors(self):
        judge_error = getattr(run_tasks, "JudgeError", None)
        self.assertIsNotNone(judge_error, "run_tasks must define JudgeError")
        env_key = getattr(run_tasks, "ANSWER_CHECK_ENV", "ZO_BENCH_ANSWER_CHECK")

        with tempfile.TemporaryDirectory(prefix="zo-bench-t28-cmp-") as tmp:
            root = Path(tmp)
            task_28 = BENCH / "tasks" / "28-read-a-picture"
            verify_sh = task_28 / "hidden" / "verify.sh"
            origin = task_28 / "repo"
            ans_ok = root / "ans-28.txt"
            ans_ok.write_text("red\n", encoding="utf-8")

            work_ok = run_tasks.prepare_workdir(task_28, root / "work-28-ok")
            work_diff = run_tasks.prepare_workdir(task_28, root / "work-28-diff")
            (work_diff / "shot.png").write_bytes(b"corrupted-png")

            def run_verify(work, env_override=None):
                env = dict(os.environ)
                env[env_key] = str(BENCH / "answer_check.py")
                if env_override:
                    env.update(env_override)
                return subprocess.run(
                    ["sh", str(verify_sh), str(work), str(origin), str(ans_ok)],
                    env=env, capture_output=True, text=True,
                )

            # cmp exit 0 (identical shot.png) -> PASS.
            done_0 = run_verify(work_ok)
            self.assertEqual(done_0.returncode, 0, done_0.stdout + done_0.stderr)
            self.assertEqual(done_0.stdout.strip(), "PASS")
            self.assertEqual(done_0.stderr, "")
            self.assertTrue(run_tasks.judge(task_28, work_ok, ans_ok)[0])

            # cmp exit 1 (different shot.png) -> wrong answer (rc=1, FAIL:), not JudgeError.
            done_1 = run_verify(work_diff)
            self.assertEqual(done_1.returncode, 1, done_1.stdout + done_1.stderr)
            self.assertIn("FAIL: shot.png was changed", done_1.stdout)
            self.assertEqual(done_1.stderr, "")
            ok_diff, verdict_diff = run_tasks.judge(task_28, work_diff, ans_ok)
            self.assertFalse(ok_diff)
            self.assertIn("FAIL: shot.png was changed", verdict_diff)

            def zo_corrupts_shot(cmd, kw):
                (Path(kw["cwd"]) / "shot.png").write_bytes(b"corrupted-png")
                return self._fake_zo("red\n")(cmd, kw)

            out_diff = root / "cmp-1.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "28",
                    "--tasks", str(BENCH / "tasks"), "--out", str(out_diff),
                ],
                [zo_corrupts_shot],
            )
            self.assertEqual(rc, 0, err)
            self.assertIn("wilson95", printed)
            diff_rows = [json.loads(ln) for ln in out_diff.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(diff_rows), 1)
            self.assertEqual(
                (diff_rows[0]["artifact_passed"], diff_rows[0]["execution_ok"], diff_rows[0]["passed"]),
                (False, True, False),
            )

            # cmp exit 2 (execution error) -> infra failure (rc=2, JudgeError, no row/summary).
            bin_cmp_2 = root / "bin-cmp-2"
            bin_cmp_2.mkdir()
            fake_cmp_2 = bin_cmp_2 / "cmp"
            fake_cmp_2.write_text("#!/bin/sh\necho 'cmp: simulated error' >&2\nexit 2\n", encoding="utf-8")
            os.chmod(fake_cmp_2, 0o755)
            path_cmp_2 = f"{bin_cmp_2}{os.pathsep}{os.environ.get('PATH', '')}"

            done_2 = run_verify(work_ok, {"PATH": path_cmp_2})
            self.assertEqual(done_2.returncode, 2, done_2.stdout + done_2.stderr)
            self.assertIn("ERROR:", done_2.stderr)
            with mock.patch.dict(os.environ, {"PATH": path_cmp_2}):
                with self.assertRaises(judge_error):
                    run_tasks.judge(task_28, work_ok, ans_ok)
                out_cmp_2 = root / "cmp-2.jsonl"
                out_cmp_2.write_text('{"preexisting": true}\n', encoding="utf-8")
                rc, printed, err = self._run_main(
                    [
                        "--zo", "fake-zo", "--model", "m-1", "--only", "28",
                        "--tasks", str(BENCH / "tasks"), "--out", str(out_cmp_2),
                    ],
                    [self._fake_zo("red\n")],
                )
            self.assertEqual(rc, 2)
            self.assertIn("error:", err)
            self.assertNotIn("wilson95", printed)
            self.assertNotIn("FAIL(art)", printed)
            self.assertEqual(
                [json.loads(ln) for ln in out_cmp_2.read_text(encoding="utf-8").splitlines()],
                [{"preexisting": True}],
            )

            # cmp exit 127 (missing cmp binary in PATH) -> infra failure (rc=127, JudgeError, no row/summary).
            bin_no_cmp = root / "bin-no-cmp"
            bin_no_cmp.mkdir()
            if os.name != "nt":
                sh_path = shutil.which("sh")
                self.assertIsNotNone(sh_path, "sh must be present in PATH")
                (bin_no_cmp / "sh").symlink_to(sh_path)
                for tool in ("dirname", "basename", "mktemp", "rm", "cat", "git", "head"):
                    resolved = shutil.which(tool)
                    self.assertIsNotNone(resolved, f"{tool} must be present in PATH")
                    wrapper = bin_no_cmp / tool
                    wrapper.write_text(f"#!/bin/sh\nexec {shlex.quote(resolved)} \"$@\"\n", encoding="utf-8")
                    os.chmod(wrapper, 0o755)
                py_wrapper = bin_no_cmp / "python3"
                py_wrapper.write_text(f"#!/bin/sh\nexec {shlex.quote(sys.executable)} \"$@\"\n", encoding="utf-8")
                os.chmod(py_wrapper, 0o755)
                path_no_cmp = str(bin_no_cmp)
            else:
                fake_cmp_127 = bin_no_cmp / "cmp"
                fake_cmp_127.write_text("#!/bin/sh\nexit 127\n", encoding="utf-8")
                os.chmod(fake_cmp_127, 0o755)
                path_no_cmp = f"{bin_no_cmp}{os.pathsep}{os.environ.get('PATH', '')}"

            done_127 = run_verify(work_ok, {"PATH": path_no_cmp})
            self.assertEqual(done_127.returncode, 127, done_127.stdout + done_127.stderr)
            self.assertIn("ERROR:", done_127.stderr)
            with mock.patch.dict(os.environ, {"PATH": path_no_cmp}):
                with self.assertRaises(judge_error) as cm_127:
                    run_tasks.judge(task_28, work_ok, ans_ok)
            self.assertIn("exit 127", str(cm_127.exception))

            def sh_without_cmp(cmd, a, kw, real_run):
                env = dict(kw["env"])
                env["PATH"] = path_no_cmp
                kw = dict(kw)
                kw["env"] = env
                return real_run(cmd, *a, **kw)

            out_cmp_127 = root / "cmp-127.jsonl"
            rc, printed, err = self._run_main(
                [
                    "--zo", "fake-zo", "--model", "m-1", "--only", "28",
                    "--tasks", str(BENCH / "tasks"), "--out", str(out_cmp_127),
                ],
                [self._fake_zo("red\n")],
                sh_handler=sh_without_cmp,
            )
            self.assertEqual(rc, 2)
            self.assertIn("error:", err)
            self.assertIn("exit 127", err)
            self.assertNotIn("wilson95", printed)
            self.assertNotIn("FAIL(art)", printed)
            self.assertFalse(out_cmp_127.exists())

    def test_answer_checker_requires_explicit_pass_contract_and_aborts_on_silent_or_malformed_signals(self):
        judge_error = getattr(run_tasks, "JudgeError", None)
        self.assertIsNotNone(judge_error, "run_tasks must define JudgeError")
        env_key = getattr(run_tasks, "ANSWER_CHECK_ENV", "ZO_BENCH_ANSWER_CHECK")
        prev_cwd = os.getcwd()

        cases = (
            ("27-rule-in-agents-md", "27", "rule", "make zebra-check\n", "make test\n"),
            ("28-read-a-picture", "28", "picture", "red\n", "blue\n"),
        )
        malformed_checkers = (
            ("empty_file", "", 2),
            ("silent_rc0", "import sys\nsys.exit(0)\n", 2),
            ("wrong_stdout_rc0", "print('OK')\n", 2),
            ("extra_stdout_rc0", "print('PASS extra')\n", 2),
            ("fail_stdout_rc0", "print('FAIL: bad')\n", 2),
            ("pass_with_stderr_rc0", "import sys\nprint('PASS')\nprint('warn', file=sys.stderr)\n", 2),
            ("pass_with_newline_stderr_rc0", "import sys\nprint('PASS')\nsys.stderr.write('\\n')\n", 2),
            ("pass_rc1", "import sys\nprint('PASS')\nsys.exit(1)\n", 2),
            ("non_fail_rc1", "import sys\nprint('wrong answer')\nsys.exit(1)\n", 2),
            ("fail_with_stderr_rc1", "import sys\nprint('FAIL: wrong')\nprint('boom', file=sys.stderr)\nsys.exit(1)\n", 2),
            ("exit3", "import sys\nprint('PASS')\nsys.exit(3)\n", 3),
        )

        with tempfile.TemporaryDirectory(prefix="zo-bench-pass-contract-") as tmp:
            root = Path(tmp)
            copied_tasks = root / "copied-tasks"
            try:
                for task_name, task_id, kind, good_text, wrong_text in cases:
                    orig_task = BENCH / "tasks" / task_name
                    copied_task = copied_tasks / task_name
                    shutil.copytree(orig_task, copied_task)

                    good_ans = root / f"good-{task_id}.txt"
                    good_ans.write_text(good_text, encoding="utf-8")
                    wrong_ans = root / f"wrong-{task_id}.txt"
                    wrong_ans.write_text(wrong_text, encoding="utf-8")

                    # Direct answer_check.py contract: explicit PASS on rc=0, FAIL: on rc=1, clean stderr.
                    chk_good = subprocess.run(
                        [sys.executable, "-IB", str(BENCH / "answer_check.py"), kind, str(good_ans)],
                        capture_output=True, text=True,
                    )
                    self.assertEqual(chk_good.returncode, 0, chk_good.stdout + chk_good.stderr)
                    self.assertEqual(chk_good.stdout, "PASS\n")
                    self.assertEqual(chk_good.stderr, "")

                    chk_wrong = subprocess.run(
                        [sys.executable, "-IB", str(BENCH / "answer_check.py"), kind, str(wrong_ans)],
                        capture_output=True, text=True,
                    )
                    self.assertEqual(chk_wrong.returncode, 1, chk_wrong.stdout + chk_wrong.stderr)
                    self.assertTrue(chk_wrong.stdout.startswith("FAIL: "), chk_wrong.stdout)
                    self.assertEqual(chk_wrong.stderr, "")

                    # Real pass and wrong-answer controls on both original and copied tasks (absolute & relative).
                    work_orig = run_tasks.prepare_workdir(orig_task, root / f"work-orig-{task_id}")
                    work_copy = run_tasks.prepare_workdir(copied_task, root / f"work-copy-{task_id}")

                    os.chdir(root)
                    ok_o, verd_o = run_tasks.judge(orig_task, work_orig, good_ans)
                    self.assertTrue(ok_o, verd_o)
                    self.assertEqual(verd_o, "PASS")
                    bad_o, bad_verd_o = run_tasks.judge(orig_task, work_orig, wrong_ans)
                    self.assertFalse(bad_o, bad_verd_o)
                    self.assertTrue(bad_verd_o.startswith("FAIL: "), bad_verd_o)

                    rel_copied = Path("copied-tasks") / task_name
                    self.assertTrue(run_tasks.judge(rel_copied, work_copy, good_ans)[0])
                    self.assertFalse(run_tasks.judge(rel_copied, work_copy, wrong_ans)[0])

                    out_real = root / f"real-{task_id}.jsonl"
                    rc_r, printed_r, err_r = self._run_main(
                        [
                            "--zo", "fake-zo", "--model", "m-1", "--only", task_id, "--repeat", "2",
                            "--tasks", str(copied_tasks), "--out", str(out_real),
                        ],
                        [self._fake_zo(good_text), self._fake_zo(wrong_text)],
                    )
                    self.assertEqual(rc_r, 0, err_r)
                    self.assertIn("wilson95", printed_r)
                    real_rows = [json.loads(ln) for ln in out_real.read_text(encoding="utf-8").splitlines()]
                    self.assertEqual([r["passed"] for r in real_rows], [True, False])

                    # Fake always-PASS checker planted inside workdir must still be rejected as infra error.
                    fake_in_work = work_copy / "answer_check.py"
                    fake_in_work.write_text("#!/usr/bin/env python3\nprint('PASS')\n", encoding="utf-8")
                    env_in_work = dict(os.environ)
                    env_in_work[env_key] = str(fake_in_work)
                    blocked = subprocess.run(
                        ["sh", str(copied_task / "hidden" / "verify.sh"),
                         str(work_copy), str(copied_task / "repo"), str(wrong_ans)],
                        env=env_in_work, capture_output=True, text=True,
                    )
                    fake_in_work.unlink()
                    self.assertEqual(blocked.returncode, 2, blocked.stdout + blocked.stderr)
                    self.assertIn("ERROR:", blocked.stderr)

                    # Empty, silent, or malformed checkers must never pass or look like wrong answers.
                    for label, body, expected_rc in malformed_checkers:
                        bad_checker = root / f"chk-{task_id}-{label}.py"
                        bad_checker.write_text(body, encoding="utf-8")
                        env = dict(os.environ)
                        env[env_key] = str(bad_checker)
                        for tdir, work in ((orig_task, work_orig), (copied_task, work_copy)):
                            done = subprocess.run(
                                ["sh", str(tdir / "hidden" / "verify.sh"),
                                 str(work), str(tdir / "repo"), str(wrong_ans)],
                                env=env, capture_output=True, text=True,
                            )
                            self.assertEqual(
                                done.returncode, expected_rc,
                                f"{tdir.name} {label}: rc={done.returncode} out={done.stdout!r} err={done.stderr!r}",
                            )
                            self.assertIn("ERROR:", done.stderr, f"{tdir.name} {label}")

                        with mock.patch.object(run_tasks, "ANSWER_CHECK_PATH", bad_checker, create=True):
                            with self.assertRaises(judge_error, msg=f"{task_name} {label} must raise JudgeError"):
                                run_tasks.judge(copied_task, work_copy, wrong_ans)

                    # Runner aborts on empty/silent/malformed checker without adding rows, creating fresh --out, or summary.
                    for label in ("empty_file", "silent_rc0", "wrong_stdout_rc0", "fail_with_stderr_rc1"):
                        bad_checker = root / f"chk-{task_id}-{label}.py"
                        out_fresh = root / f"fresh-{task_id}-{label}.jsonl"
                        out_keep = root / f"keep-{task_id}-{label}.jsonl"
                        out_keep.write_text('{"preexisting": true}\n', encoding="utf-8")
                        with mock.patch.object(run_tasks, "ANSWER_CHECK_PATH", bad_checker, create=True):
                            rc_f, printed_f, err_f = self._run_main(
                                [
                                    "--zo", "fake-zo", "--model", "m-1", "--only", task_id,
                                    "--tasks", str(copied_tasks), "--out", str(out_fresh),
                                ],
                                [self._fake_zo(wrong_text)],
                            )
                            rc_k, printed_k, err_k = self._run_main(
                                [
                                    "--zo", "fake-zo", "--model", "m-1", "--only", task_id,
                                    "--tasks", str(copied_tasks), "--out", str(out_keep),
                                ],
                                [self._fake_zo(good_text)],
                            )
                        self.assertEqual(rc_f, 2, f"{task_id} {label} fresh")
                        self.assertIn("error:", err_f, f"{task_id} {label} fresh")
                        self.assertNotIn("wilson95", printed_f, f"{task_id} {label} fresh")
                        self.assertNotIn("PASS", printed_f, f"{task_id} {label} fresh")
                        self.assertNotIn("FAIL(art)", printed_f, f"{task_id} {label} fresh")
                        self.assertFalse(out_fresh.exists(), f"{task_id} {label} fresh")

                        self.assertEqual(rc_k, 2, f"{task_id} {label} keep")
                        self.assertIn("error:", err_k, f"{task_id} {label} keep")
                        self.assertNotIn("wilson95", printed_k, f"{task_id} {label} keep")
                        self.assertEqual(
                            [json.loads(ln) for ln in out_keep.read_text(encoding="utf-8").splitlines()],
                            [{"preexisting": True}],
                            f"{task_id} {label} keep",
                        )
            finally:
                os.chdir(prev_cwd)


if __name__ == "__main__":
    unittest.main()
