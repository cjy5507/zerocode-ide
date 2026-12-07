"""t-137236: tools/release/ci-solo-judge.sh — a CI test job's red verify step judged as the release lane judges a
red gate, by `lane.sh --judge-flakes` itself (test_lane.py's JudgeFlakes pins that judgment). These pin what the
script adds around it: the verify log cut into the lane's entries — a red step with no red recipe, or a recipe with
no closing line, judges nothing and stays red — the guards stricter than the lane (a red recipe that is neither a
window harness nor a cargo test run is red unjudged; an unnamed cargo failure beside a named one is red unjudged,
counted from each test target's own summary; a solo run green without running the test of exactly its name is red),
each leg's count of unlisted names, the time the judge step is given, the record of what the lane said, and the
guard that keeps a red verify step red unless its judgment ran and passed."""

import os
import re
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

import receipt_fixture
from posix_shell import BASH, posix
from public_snapshot import unless_left_out

REPO = Path(__file__).resolve().parents[3]
SCRIPT = REPO / "tools" / "release" / "ci-solo-judge.sh"
NAME = "mcp_stdio::tests::given_child_exits_then_second_call_succeeds"
OTHER = "providers::tests::continuous_reasoning_keeps_its_connection"
GHOST = "ghost::tests::a_name_no_test_has"
# A test that is there (crates/zerocode-shell/src/codex_queue.rs), named in test_lane.py's own fixtures (FLAKE_ROOT).
REAL = "codex_queue::tests::installed_codex_starts_and_cleans_an_explicit_worker_sidecar"
# Part of other tests' names and no test's own, as test_lane.py's fixtures name it: `cargo test a_test` runs those.
PART = "a_test"
# A `#[should_panic]` test (crates/zerocode-pty/src/screen_row.rs): libtest passes it as `test <name> - should panic ... ok`.
PANICS = "screen_row::tests::ink_past_a_claimed_reach_is_caught_in_debug_builds"
# A justfile whose recipe `words` names `cargo test` only in quoted words and comments — as the root justfile's
# pre-handin hints do — and runs it nowhere; `runs` runs it past a NAME=value.
WORDS_JUSTFILE = ('words:\n'
                  '    hint="fix the FAILED names above, then rerun one: cargo test -p x <name>"; echo "$hint"\n'
                  "    python3 tools/x.py 'cargo test' # then: cargo test\n"
                  'runs:\n'
                  '    RUST_LOG=debug cargo test --workspace --no-fail-fast\n')
COLOUR_ERROR = "\x1b[1m\x1b[91merror\x1b[0m"   # cargo's `error` under CI's CARGO_TERM_COLOR=always


def running(target):
    """cargo's line before a test target's own output, in colour as on a CI runner."""
    return f"\x1b[1m\x1b[92m     Running\x1b[0m {target}\n"


def cargo_run(*parts):
    """One `cargo test --no-fail-fast` recipe's output: PARTS, each a failed target's text from cargo's line
    before it, then cargo's own summary of them (in colour, as on a CI runner) and just's last word."""
    plural = "" if len(parts) == 1 else "s"
    return "".join(parts) + f"{COLOUR_ERROR}: {len(parts)} target{plural} failed:\n" + \
        "".join(f"    `-p x --target-{i}`\n" for i in range(len(parts))) + "error: recipe `test` failed on line 38 with exit code 101\n"


def unit_failure(name, stdout=""):
    """A test binary whose test NAME failed, as cargo_failures prints it, without just's word; STDOUT, what
    the test printed before it panicked (libtest's `---- <name> stdout ----` section)."""
    lines = receipt_fixture.cargo_failures([name]).splitlines()
    at = lines.index(f"---- {name} stdout ----") + 1
    lines[at:at] = stdout.splitlines()
    return running("unittests src/lib.rs (target/debug/deps/x-0123)") + \
        "".join(line + "\n" for line in lines if not line.startswith("error: recipe"))


DOCTEST_FAILURE = ("\x1b[1m\x1b[92m   Doc-tests\x1b[0m x\n\n"
                   "running 1 test\ntest src/lib.rs - parse (line 12) ... FAILED\n\nfailures:\n\n"
                   "---- src/lib.rs - parse (line 12) stdout ----\nTest executable failed (exit status: 101).\n\n"
                   "failures:\n    src/lib.rs - parse (line 12)\n\n"
                   "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s\n\n"
                   "error: doctest failed, to rerun pass `-p x --doc`\n")
DEAD_BINARY = (running("unittests src/lib.rs (target/debug/deps/y-0123)") +
               "running 12 tests\n\nerror: test failed, to rerun pass `-p y --lib`\n\nCaused by:\n"
               "  process didn't exit successfully: `target/debug/deps/y-0123` (signal: 11, SIGSEGV: invalid memory reference)\n")
# What a failed test may print of a libtest run it reads, shaped as crates/zerocode-core/src/evidence_digest/run_log/
# tests.rs:30 and zo-ide/crates/tools/src/tool_digest.rs:404 hold theirs: a failures list and a FAILED result (then
# another target's start), or a FAILED result alone. Neither is the summary of the target that printed it.
STDOUT_LIST = ("assertion `left == right` failed\nfailures:\n    store::tests::a_kind_is_stated\n\n"
               "test result: FAILED. 10 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.52s\n\n"
               "running 4 tests\ntest tests::it_reads ... ok\n"
               "test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n")
STDOUT_RESULT = ("running 3 tests\ntest a ... ok\ntest b ... FAILED\n\nfailures:\n\n---- b stdout ----\n"
                 "assertion failed: left == right\n\ntest result: FAILED. 2 passed; 1 failed\n")
# …then an indented `Running {` of its own, as `{:#?}` prints crates/zerocode-shell/src/orchestration.rs's
# PaneTurn::Running: no target starts there.
RUNNING = "    Running {\n        heard: Instant { t: 7 },\n    }\n"


def tools_test_failure(name):
    """A Python tool test red with a cargo-shaped `failures:` list naming NAME in its output (a fixture of the
    lane's own tests): the lane reads the name in it and judges it solo."""
    return (f"python3 tools/release/tests/test_x.py\nF.\nFAIL: test_y (__main__.T.test_y)\n"
            f"AssertionError: the gate log said:\nfailures:\n    {name}\n\nFAILED (failures=1)\n"
            "tools-test: red scripts: tools/release/tests/test_x.py\n"
            "error: recipe `tools-test` failed on line 68 with exit code 1\n")


class CiSoloJudge(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.bin = self.tmp / "fake-bin"
        self.bin.mkdir()
        cargo = self.bin / "cargo"
        cargo.write_text('#!/bin/sh\necho "$(pwd -P) keychain=${ZO_DISABLE_KEYCHAIN-unset} $*" >> "$(dirname "$0")/calls"\n'
                         'n=$(wc -l < "$(dirname "$0")/calls" | tr -d " ")\n'
                         'if grep -qx "$n" "$(dirname "$0")/red" 2>/dev/null; then echo "test $3 ... FAILED"; exit 101; fi\n'
                         'case $3 in\n'
                         f'  {GHOST}) echo "running 0 tests"; echo "test result: ok. 0 passed; 0 failed; 9 filtered out"; exit 0 ;;\n'
                         f'  {PART}) echo "test lane::tests::{PART}_of_another_name ... ok"; echo "test x::is_{PART} ... ok"; exit 0 ;;\n'
                         f'  {PANICS}) echo "test $3 - should panic ... ok"; exit 0 ;;\n'
                         'esac\n'
                         'echo "test $3 ... ok"\n')
        cargo.chmod(0o755)
        self.logs = self.tmp / "solo-judge"
        self.summary = self.tmp / "summary.md"
        self.output = self.tmp / "github-output"

    def script(self, *args, at=SCRIPT, **env):
        return subprocess.run([BASH, posix(at), *map(str, args)], capture_output=True, text=True, timeout=60,
                              env={**os.environ, "HOME": str(self.tmp), "PATH": f"{self.bin}:{os.environ['PATH']}",
                                   "GITHUB_STEP_SUMMARY": str(self.summary), "GITHUB_OUTPUT": str(self.output),
                                   "SOLO_LEG": "macos-latest-cargo", **env})

    def verify_log(self, *recipes, newline="\n"):
        """verify-every-recipe.sh's output for RECIPES — (name, rc, output) each — as the CI step's tee keeps it."""
        lines = []
        for name, rc, text in recipes:
            lines += [f"==> verify recipe {name}", *text.splitlines(), "", f"<== verify recipe {name} rc={rc} 12s"]
            if rc:
                lines.append(f"::error title=verify::recipe {name} failed (rc={rc})")
        lines.append("verify: red recipes: " + " ".join(name for name, rc, _ in recipes if rc))
        log = self.tmp / "verify.log"
        log.write_bytes((newline.join(lines) + newline).encode())
        return log

    def calls(self):
        calls = self.bin / "calls"
        return calls.read_text().splitlines() if calls.exists() else []

    def lane(self, mode, red):
        """The lane alone (lane.sh MODE) over the entries this script cut, the recipes in RED red: what the job
        would end as without the script's stricter guards beside it."""
        entries = [word for path in sorted(self.logs.glob("entry.*"))
                   for word in ("root", path.name.split(".")[2], 1 if path.name.split(".")[2] in red else 0, path)]
        args = [mode] + ([str(REPO), "", str(self.logs), "0"] if mode == "--judge-flakes" else [])
        return subprocess.run([BASH, posix(REPO / "tools" / "release" / "lane.sh"), *args, *map(str, entries)],
                              capture_output=True, text=True, timeout=60,
                              env={**os.environ, "HOME": str(self.tmp), "PATH": f"{self.bin}:{os.environ['PATH']}"})

    def record(self, *outcome):
        out = self.script("--record", self.logs, *outcome)
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        return out.stdout.splitlines()

    def test_a_red_test_is_judged_by_the_lane_and_recorded_green(self):
        # CRLF, as a Windows runner's log may carry it: a failures block's name is read to its end all the same.
        log = self.verify_log(("fmt-check", 0, "ok\n"), ("test", 101, receipt_fixture.cargo_failures([NAME])),
                              ("stray-zo", 0, "ok\n"), newline="\r\n")
        out = self.script("--judge", "zo", log, self.logs)
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        self.assertEqual(self.calls(), [f"{(REPO / 'zo-ide').resolve()} keychain=1 test --workspace {NAME}"] * 3)
        self.assertEqual(sorted(path.name for path in self.logs.glob("entry.*")),
                         ["entry.1.fmt-check.log", "entry.2.test.log", "entry.3.stray-zo.log"])
        self.assertNotIn(b"\r", (self.logs / "entry.2.test.log").read_bytes())
        self.assertEqual((self.logs / "judge.rc").read_text().strip(), "0")
        lines = self.record()
        self.assertRegex(lines[0], rf"^ci-solo-judge passed 3/3 \d+s zo unlisted {re.escape(NAME)}$")
        self.assertEqual(lines[1:], ["ci-solo-judge end green — every red name passed 3 solo runs"])
        summary = self.summary.read_text()
        self.assertIn("**green — every red name passed 3 solo runs**", summary)
        self.assertRegex(summary, rf"\| passed \| 3/3 \| \d+ s \| zo \| unlisted \| `{re.escape(NAME)}` \|")
        self.assertFalse((self.tmp / ".local").exists(), "nothing of the lane's home")
        self.assertEqual(self.output.read_text(), "unlisted-macos-latest-cargo=1\n", "the leg's count for package-verification")
        with self.subTest("no leg to name the count by"):
            shutil.rmtree(self.logs)
            self.output.unlink()
            out = self.script("--judge", "zo", log, self.logs, SOLO_LEG="")
            self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
            self.assertEqual(self.record()[-1], "ci-solo-judge end red — refused — no SOLO_LEG to name this leg's count of unlisted names by")

    def test_a_red_solo_run_keeps_the_job_red_and_says_which(self):
        (self.bin / "red").write_text("2\n")
        log = self.verify_log(("test", 101, receipt_fixture.cargo_failures([NAME, OTHER])))
        out = self.script("--judge", "root", log, self.logs)
        self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
        self.assertEqual(len(self.calls()), 2, "the first red run ends the judgment")
        lines = self.record()
        self.assertRegex(lines[0], rf"^ci-solo-judge failed 1/3 \d+s root unlisted {re.escape(NAME)}$")
        self.assertEqual(lines[1], f"ci-solo-judge unrun 0/3 0s root unlisted {OTHER}")
        self.assertEqual(lines[2], f"ci-solo-judge end red — solo root {NAME} run 2 rc=101")

    def test_what_the_lane_calls_real_is_recorded_real_and_never_run(self):
        log = self.verify_log(("test", 101, receipt_fixture.cargo_failures([NAME])),
                              ("shell-test", 101, receipt_fixture.unnamed_failure("shell-test")))
        out = self.script("--judge", "root", log, self.logs)
        self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
        self.assertEqual(self.calls(), [])
        self.assertEqual(self.record(), [f"ci-solo-judge unrun 0/3 0s root unlisted {NAME}",
                                         "ci-solo-judge real 0/3 0s root recipe recipe:shell-test",
                                         "ci-solo-judge end red — real: root:recipe:shell-test"])

    def test_a_red_step_with_no_red_recipe_or_a_cut_log_judges_nothing_and_stays_red(self):
        cut = "==> verify recipe test\nrunning 3 tests\n"
        closed_wrong = "==> verify recipe test\nx\n<== verify recipe doc rc=1 3s\n"
        for case, text, why in (
                ("every recipe green", None, "refused — the verify step failed, but no recipe of its log did"),
                ("an empty log", "", "refused — the verify step failed, but no recipe of its log did"),
                ("a recipe with no closing line", cut, "refused — the verify log is not whole (above)"),
                ("a closing line of another recipe", closed_wrong, "refused — the verify log is not whole (above)")):
            with self.subTest(case=case):
                shutil.rmtree(self.logs, ignore_errors=True)
                log = self.verify_log(("fmt-check", 0, "ok\n"), ("test", 0, "ok\n"))
                if text is not None:
                    log.write_text(text)
                out = self.script("--judge", "zo", log, self.logs)
                self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
                self.assertEqual((self.logs / "judge.rc").read_text().strip(), "1")
                self.assertEqual(self.calls(), [])
                self.assertEqual(self.record()[-1], f"ci-solo-judge end red — {why}")

    def test_an_unnamed_cargo_failure_beside_a_named_one_is_red_unjudged(self):
        listed = "store::tests::a_kind_is_stated"   # STDOUT_LIST's name, which the lane reads too
        for case, run, names in (
                ("a doctest", cargo_run(unit_failure(NAME), DOCTEST_FAILURE), [NAME]),
                ("a test binary that died", cargo_run(unit_failure(NAME), DEAD_BINARY), [NAME]),
                # The failed test printed a failures list and a FAILED result: one target named all the same.
                ("a test binary that died, beside a failed test that printed a libtest run",
                 cargo_run(unit_failure(NAME, STDOUT_LIST), DEAD_BINARY), sorted([NAME, listed])),
                ("a test binary that died, beside a failed test that printed a FAILED list and an indented Running",
                 cargo_run(unit_failure(NAME, f"failures:\n    {listed}\n\ntest result: FAILED. 10 passed; 1 failed\n" + RUNNING),
                           DEAD_BINARY), sorted([NAME, listed]))):
            with self.subTest(case=case):
                shutil.rmtree(self.logs, ignore_errors=True)
                out = self.script("--judge", "root", self.verify_log(("test", 101, run)), self.logs)
                self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
                self.assertEqual(self.calls(), [])
                self.assertEqual(self.record()[-1], "ci-solo-judge end red — real: root:recipe:test")
                # The lane's own plan: the names it read, and the recipe red for real beside them (t-137287).
                plan = self.lane("--flake-plan", {"test"})
                self.assertEqual([line for line in plan.stdout.splitlines() if line.startswith(("plan", "real"))],
                                 ["real root:recipe:test"] + [f"plan root\t{'recipe' if name == 'recipe:test' else 'unlisted'}\t{name}\t{name}"
                                                               for name in sorted(names + ["recipe:test"])],
                                 plan.stdout + plan.stderr)
        for case, run in (("a named failure alone", cargo_run(unit_failure(NAME))),
                          # A FAILED result in the failed test's own output is no target of its own.
                          ("a named failure whose test printed a FAILED result", cargo_run(unit_failure(NAME, STDOUT_RESULT))),
                          ("a named failure whose test printed a FAILED result and an indented Running",
                           cargo_run(unit_failure(NAME, "test result: FAILED. 2 passed; 1 failed\n" + RUNNING)))):
            with self.subTest(case=case):
                shutil.rmtree(self.logs, ignore_errors=True)
                (self.bin / "calls").unlink(missing_ok=True)
                out = self.script("--judge", "root", self.verify_log(("test", 101, run)), self.logs)
                self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
                self.assertEqual(self.calls(), [f"{REPO.resolve()} keychain=unset test --workspace {NAME}"] * 3)

    def test_a_red_recipe_that_is_neither_a_window_harness_nor_a_cargo_test_run_is_red_unjudged(self):
        # The Python tool tests print cargo-shaped failures lists in their fixtures: part of many tests' names, or
        # a real test's. Either way the tool test is red unjudged.
        for name in (PART, REAL):
            with self.subTest(name=name):
                shutil.rmtree(self.logs, ignore_errors=True)
                log = self.verify_log(("test", 0, "ok\n"), ("tools-test", 1, tools_test_failure(name)))
                out = self.script("--judge", "root", log, self.logs)
                self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
                self.assertEqual(self.calls(), [])
                self.assertEqual(self.record(), ["ci-solo-judge end red — refused — a red recipe that is neither a window"
                                                 " harness nor a cargo test run, red unjudged: tools-test"])
        # The lane alone judges the real test solo, its three runs pass, and the broken tool test is cleared.
        self.assertEqual(self.lane("--judge-flakes", {"tools-test"}).returncode, 0)
        with self.subTest(case="zo's own cargo test recipes, read from zo's justfile"):
            shutil.rmtree(self.logs, ignore_errors=True)
            (self.bin / "calls").unlink(missing_ok=True)
            out = self.script("--judge", "zo", self.verify_log(("stray-zo", 101, cargo_run(unit_failure(NAME)))), self.logs)
            self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
            self.assertEqual(len(self.calls()), 3)

    def test_a_recipe_that_names_cargo_test_only_in_words_is_no_cargo_test_run(self):
        # A checkout of its own, this script and the lane as they are, its justfile WORDS_JUSTFILE.
        top = self.tmp / "checkout"
        top.mkdir()
        (top / "tools").symlink_to(REPO / "tools")
        (top / "justfile").write_text(WORDS_JUSTFILE)
        script = top / "tools" / "release" / "ci-solo-judge.sh"
        out = self.script("--judge", "root", self.verify_log(("words", 1, tools_test_failure(REAL))), self.logs, at=script)
        self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
        self.assertEqual(self.calls(), [])
        self.assertEqual(self.record()[-1], "ci-solo-judge end red — refused — a red recipe that is neither a window"
                                            " harness nor a cargo test run, red unjudged: words")
        with self.subTest(case="a recipe that runs cargo test past a NAME=value"):
            shutil.rmtree(self.logs)
            out = self.script("--judge", "root", self.verify_log(("runs", 101, cargo_run(unit_failure(NAME)))), self.logs, at=script)
            self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
            self.assertEqual(self.calls(), [f"{top.resolve()} keychain=unset test --workspace {NAME}"] * 3)

    def test_a_should_panic_test_passes_by_its_own_line(self):
        out = self.script("--judge", "root", self.verify_log(("test", 101, cargo_run(unit_failure(PANICS)))), self.logs)
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        self.assertEqual(len(self.calls()), 3)
        self.assertRegex(self.record()[0], rf"^ci-solo-judge passed 3/3 \d+s root unlisted {re.escape(PANICS)}$")

    def test_a_solo_run_green_without_the_test_of_exactly_its_name_is_red(self):
        # A name no test has runs nothing; a name that is part of others runs those and none of its own.
        for name in (GHOST, PART):
            with self.subTest(name=name):
                shutil.rmtree(self.logs, ignore_errors=True)
                (self.bin / "calls").unlink(missing_ok=True)
                out = self.script("--judge", "root", self.verify_log(("test", 101, cargo_run(unit_failure(name)))), self.logs)
                self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
                # The lane's own solo run is red there (t-137287), and the first red run ends the judgment.
                self.assertEqual(self.calls(), [f"{REPO.resolve()} keychain=unset test --workspace {name}"])
                lines = self.record()
                self.assertRegex(lines[0], rf"^ci-solo-judge failed 0/3 \d+s root unlisted {re.escape(name)}$")
                self.assertEqual(lines[1:], [f"ci-solo-judge end red — solo root {name} run 1 rc=1"])
                self.assertFalse(self.output.exists(), "a red leg names no count")

    @unless_left_out(REPO, REPO / ".github" / "workflows" / "verify.yml")   # the workflow the script reads by default
    def test_the_judge_step_gets_what_the_job_leaves_after_the_steps_behind_it(self):
        now = int(time.time())
        # The job's limit is read from the workflow that runs it, by its job id; verify.yml when nothing names one.
        verify_yml = "acme/zerocode/.github/workflows/verify.yml@refs/heads/main"
        for job, keep, started, ref, minutes in (("zo-ide-verify", 3, now - 100 * 60 + 30, "", 7),   # 110 min − 99.5 − 3
                                                 ("verify", 20, now - 60 * 60 + 30, verify_yml, 55)):  # 135 min − 59.5 − 20
            with self.subTest(job=job):
                out = self.script("--time", keep, self.logs, GITHUB_JOB=job, JOB_STARTED=str(started), GITHUB_WORKFLOW_REF=ref)
                self.assertEqual(out.returncode, 0, out.stderr)
                self.assertEqual(out.stdout, f"minutes={minutes}\n", "a positive integer, never empty")
        for case, env in (("no time left", {"GITHUB_JOB": "zo-ide-verify", "JOB_STARTED": str(now - 108 * 60)}),
                          ("a job the workflow does not have", {"GITHUB_JOB": "nope", "JOB_STARTED": str(now)}),
                          ("a workflow that is not there", {"GITHUB_WORKFLOW_REF": "acme/zerocode/.github/workflows/none.yml@refs/heads/x",
                                                            "GITHUB_JOB": "verify", "JOB_STARTED": str(now)}),
                          ("no start", {"GITHUB_JOB": "verify", "JOB_STARTED": ""})):
            with self.subTest(case=case):
                shutil.rmtree(self.logs, ignore_errors=True)
                out = self.script("--time", 3, self.logs, **{"GITHUB_WORKFLOW_REF": "", **env})
                self.assertEqual(out.returncode, 1, out.stderr)
                self.assertEqual(out.stdout, "", "no minutes: the judge step is skipped and the guard keeps the job red")
                self.assertRegex(self.record()[-1], r"^ci-solo-judge end red — no time to judge — ")

    def test_a_judgment_ended_at_its_limit_or_cancelled_is_recorded_so(self):
        self.logs.mkdir()
        (self.logs / "judge.out").write_text(
            "23:59:40 ci-solo-judge: the judgment may take 7 min — 6000s of the job's 110 min used, 3 min kept for the steps after\n"
            "23:59:50 ci-solo-judge: start\nruns 3\n"
            f"plan zo\tlisted\t{NAME}\t{NAME}\nplan zo\tunlisted\t{OTHER}\t{OTHER}\n"
            f"unit zo {NAME}\nunit zo {OTHER}\n"
            f"00:00:20 solo zo {NAME} 1/3 rc=0\n")
        for outcome in ((), ("failure",)):   # the judge step's outcome when its limit ended it
            self.assertEqual(self.record(*outcome), [f"ci-solo-judge timeout 1/3 30s zo listed {NAME}",
                                                     f"ci-solo-judge timeout 0/3 0s zo unlisted {OTHER}",
                                                     "ci-solo-judge end red — out of time: the judge step reached its limit of 7 min"])
        self.assertEqual(self.record("cancelled"), [f"ci-solo-judge cancelled 1/3 30s zo listed {NAME}",
                                                    f"ci-solo-judge cancelled 0/3 0s zo unlisted {OTHER}",
                                                    "ci-solo-judge end red — cancelled: the run was cancelled before the judgment ended"])

    def test_the_guard_lets_a_red_verify_step_through_only_by_a_judgment_that_passed(self):
        for verify, judge, rc in (("success", "", 0), ("success", "skipped", 0), ("failure", "success", 0),
                                  ("failure", "failure", 1), ("failure", "skipped", 1), ("failure", "cancelled", 1),
                                  ("failure", "", 1), ("cancelled", "", 1), ("skipped", "skipped", 1), ("", "", 1)):
            with self.subTest(verify=verify, judge=judge):
                self.assertEqual(self.script("--guard", verify, judge).returncode, rc)


if __name__ == "__main__":
    unittest.main()
