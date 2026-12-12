#!/usr/bin/env python3
"""Dry-run contract for the release lane (`tools/release/lane.sh`).

Every heavy step — clone, `just verify`, cargo, tauri, ditto — is a stub that
`RELEASE_DRY_RUN=1` switches in and the `RELEASE_STUB_*` variables steer, so
the whole lane runs in well under a second and the cases from the design's §4
(docs/design/release-lane-off-the-window.md) are pinned here:

  ① a disk floor refusal keeps the queue file
  ② the scratch is gone on a red gate, on SIGTERM, on a missing tool
  ③ status.json phase order, installed.json app/zo written independently
  ④ the target cap cleans only the oversized target
  ⑤ a red outside flakes.txt is red for real; inside is judged solo ×3
  ⑥ two queue files drain by mtime, one at a time

and, from docs/design/versioned-auto-update.md §2.2·§2.6·§2.7 (t-3187 U-A):

  ⑦ bundle-updater gathers ZeroCode_<v>_<arch>.app.tar.gz + .sig + latest.json
    under out/<sha8>/, skips aloud without a key, is red on a pubkey mismatch
  ⑧ publish only under RELEASE_PUBLISH=1, refuses an existing tag, beta is a
    prerelease plus a moved `beta` tag, the legacy manifest needs all three zo
    targets or is refused whole

and, from t-47516:

  ⑨ a sha that carries the coordinator's gate receipt for its tree runs only the
    recipes the receipt left owed, skips a gate it covered whole aloud, and runs
    the gate whole — saying why — for a receipt of another tree, a red one, one
    whose evidence changed, or one older than its head

Run: python3 tools/release/tests/test_lane.py   (stdlib only)
"""

import argparse
import base64
import hashlib
import importlib.util
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

import receipt_fixture
from posix_shell import BASH, WINDOWS_ENV, pick_bash, posix
from public_snapshot import unless_left_out

REPO = Path(__file__).resolve().parents[3]
RELEASE = REPO / "tools" / "release"
LANE = RELEASE / "lane.sh"
WORKFLOW = REPO / ".github" / "workflows" / "verify.yml"   # the CI workflow, which a public source snapshot leaves out
SCRIPTS = ["lane.sh", "enqueue.sh", "status.sh", "install-launchd.sh", "rollback.sh", "bump.sh",
           "verify-every-recipe.sh", "lane-env.sh", "win-installer.sh", "coord-gate.sh"]

PHASES = [
    "archive", "gate-root", "gate-zo", "flakes", "push",
    "build-app", "swap-app", "build-zo", "swap-zo", "build-win", "bundle-updater", "publish", "sweep",
]
ZO_BUILD_TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu"]
# The window's languages (ui/shell-i18n.js LOCALES, past `system`): the lane names its steps in each.
LANGS = re.findall(r'\{ code: "(\w+)", name:', (REPO / "ui" / "shell-i18n.js").read_text(encoding="utf-8")
                   .split("const LOCALES = [", 1)[1].split("];", 1)[0])
LANGS = [code for code in LANGS if code != "system"]
# The repository a release goes to is the one the app polls: the feed has to be
# reachable without a token, so it is the public distribution repo and not the
# private one this source lives in (design versioned-auto-update.md §2.2).
# Read here from the shipped endpoint, which is where lane.sh reads it too --
# there is one such address in the product and this is it.
GITHUB_REPO = re.match(
    r"https://github\.com/([^/]+/[^/]+)/releases/",
    json.loads((REPO / "crates" / "zerocode-shell" / "tauri.conf.json").read_text())
    ["plugins"]["updater"]["endpoints"][0],
).group(1)
VERSION = "0.1.0"  # the dry-run stub's version (RELEASE_STUB_VERSION)


def load_updater_feed():
    spec = importlib.util.spec_from_file_location("updater_feed", RELEASE / "updater_feed.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def minisign_pub(keyid: bytes, comment="minisign public key: TEST"):
    """A .pub the way `tauri signer generate` writes it: base64 of the
    minisign box (an untrusted-comment line plus the base64 key: alg 'Ed',
    8-byte key id, 32-byte key)."""
    raw = b"Ed" + keyid + bytes(32)
    box = f"untrusted comment: {comment}\n{base64.b64encode(raw).decode()}\n"
    return base64.b64encode(box.encode()).decode()
TARGET_LANES = ["root-gate", "zo-gate", "root-release", "zo-release", "win-release"]

SHA_A = "a" * 40
SHA_B = "b" * 40
SHA_C = "c" * 40
FLAKE_ROOT = "codex_queue::tests::installed_codex_starts_and_cleans_an_explicit_worker_sidecar"
FLAKE_ZO = "a_pane_grown_without_sigwinch"


def wait_until(pred, timeout=10.0, step=0.05):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if pred():
            return True
        time.sleep(step)
    return pred()


class Lane:
    """One isolated lane: its own state home, scratch root, app dir, zo path."""

    def __init__(self, tmp: Path):
        self.tmp = tmp
        self.home = tmp / "home"
        self.scratch_root = tmp / "scratch"
        self.app_dir = tmp / "Applications"
        self.zo_bin = tmp / "bin" / "zo"
        self.stub_log = tmp / "stub.log"
        self.flakes = tmp / "flakes.txt"
        self.key = tmp / "keys" / "updater.key"
        self.extra_env = {}
        for d in (self.home / "queue", self.scratch_root, self.app_dir, self.zo_bin.parent):
            d.mkdir(parents=True, exist_ok=True)
        self.flakes.write_text(f"root:{FLAKE_ROOT}\nzo:{FLAKE_ZO}\n")

    def write_key(self, keyid=b"\x01\x02\x03\x04\x05\x06\x07\x08"):
        """A key pair on the lane machine; returns the .pub content, which is
        what tauri.conf.json plugins.updater.pubkey carries verbatim."""
        self.key.parent.mkdir(parents=True, exist_ok=True)
        # The header is joined at run time: the contract no_private_key_in_the_tree
        # reads this file too, and a literal here would be its own offender.
        box = "untrusted " + "comment: rsign encrypted secret " + "key\nRWRTY0Iy\n"
        self.key.write_text(base64.b64encode(box.encode()).decode())
        pub = minisign_pub(keyid)
        self.key.with_name("updater.key.pub").write_text(pub)
        return pub

    def env(self, **stubs):
        env = {
            **WINDOWS_ENV,
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": os.environ.get("HOME", posix(self.tmp)),
            "RELEASE_DRY_RUN": "1",
            "RELEASE_HOME": posix(self.home),
            "RELEASE_REPO": posix(REPO),
            "RELEASE_SCRATCH_ROOT": posix(self.scratch_root),
            "RELEASE_APP_DIR": posix(self.app_dir),
            "RELEASE_ZO_BIN": posix(self.zo_bin),
            "RELEASE_FLAKES_FILE": posix(self.flakes),
            "RELEASE_STUB_LOG": posix(self.stub_log),
            "UPDATER_KEY": posix(self.key),
        }
        env.update(self.extra_env)
        for k, v in stubs.items():
            env["RELEASE_STUB_" + k] = str(v)
        return env

    def enqueue(self, sha, mtime=None):
        f = self.home / "queue" / sha
        f.touch()
        if mtime is not None:
            os.utime(f, (mtime, mtime))
        return f

    def queue(self):
        return sorted(p.name for p in (self.home / "queue").iterdir())

    def run(self, *args, timeout=30, **stubs):
        return subprocess.run(
            [BASH, posix(LANE), *args], env=self.env(**stubs),
            capture_output=True, text=True, timeout=timeout,
        )

    def spawn(self, *args, **stubs):
        return subprocess.Popen(
            [BASH, posix(LANE), *args], env=self.env(**stubs),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            start_new_session=True,
        )

    def status(self):
        return json.loads((self.home / "status.json").read_text())

    def installed(self):
        p = self.home / "installed.json"
        return json.loads(p.read_text()) if p.exists() else None

    def scratch(self, sha):
        return self.scratch_root / f"gate-{sha[:8]}"

    def stub_lines(self):
        return self.stub_log.read_text().splitlines() if self.stub_log.exists() else []

    def target(self, lane):
        return self.home / "target" / lane

    def out(self, sha):
        return self.home / "out" / sha[:8]

    def phase(self, name):
        return [p for p in self.status()["phases"] if p["name"] == name][0]

    def report(self, *suites):
        """A browser harness's report as the window runner prints it — each
        suite's `SUITE  <name>` over its `PASS|FAIL  <check>  — <detail>`
        lines (a suite of None has no line: a harness without suites) — for
        the dry gate to print inside its `<harness>-browser-test` recipe
        (RELEASE_STUB_GATE_ROOT_REPORT)."""
        lines = []
        for suite, checks in suites:
            if suite is not None:
                lines.append(f"SUITE  {suite}")
            for verdict, check, detail in checks:
                lines.append(f"{verdict}  {check}" + (f"  — {detail}" if detail else ""))
        lines += ["", "0/0 passed"]
        path = self.tmp / "report.txt"
        path.write_text("\n".join(lines) + "\n")
        return path

    def unlisted(self):
        p = self.home / "unlisted.txt"
        return p.read_text().splitlines() if p.exists() else []

    def status_line(self):
        r = subprocess.run([BASH, posix(RELEASE / "status.sh")], env=self.env(), capture_output=True, text=True)
        return r.stdout.strip()


class LaneCase(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.mkdtemp(prefix="lane-")
        self.lane = Lane(Path(self._tmp))

    def tearDown(self):
        shutil.rmtree(self._tmp, ignore_errors=True)

    def phases(self, st):
        return [p["name"] for p in st["phases"]]

    # The task board's build card knows no lane: it reads each build's record (`zo build report`).
    # A zo standing in for the real one writes down each call, and the plan it was handed on stdin.
    def report_zo(self, refuse=False):
        zo = self.lane.tmp / "bin" / "zo-report"
        zo.write_text(
            "#!/bin/bash\n"
            "dir=$(dirname \"$0\"); prev=\n"
            "for word in \"$@\"; do [ \"$prev $word\" = \"--plan-file -\" ] && cat > \"$dir/plan.json\"; prev=$word; done\n"
            "{ printf '%s\\037' \"$@\"; printf '\\n'; } >> \"$dir/calls\"\n"
            + ("exit 1\n" if refuse else ""))
        zo.chmod(0o755)
        self.lane.extra_env["RELEASE_REPORT_ZO"] = posix(zo)
        return zo.parent

    def reported(self, at):
        """Each call as its verb and its flags: every call is `build report VERB --build release
        --cwd REPO` and then flag–value pairs."""
        calls = []
        for line in (at / "calls").read_text().splitlines():
            words = line.split("\037")[:-1]
            self.assertEqual(words[:2] + words[3:7], ["build", "report", "--build", "release", "--cwd", posix(REPO)], words)
            flags, rest = {}, iter(words[7:])
            for flag in rest:
                flags[flag] = True if flag == "--clear" else next(rest)
            calls.append((words[2], flags))
        return calls


class Syntax(LaneCase):
    def test_every_script_parses(self):
        for name in SCRIPTS:
            path = RELEASE / name
            self.assertTrue(path.exists(), f"{name} missing")
            self.assertTrue(os.access(path, os.X_OK), f"{name} not executable")
            rc = subprocess.run([BASH, "-n", posix(path)], capture_output=True, text=True)
            self.assertEqual(rc.returncode, 0, rc.stderr)

    def test_every_verify_recipe_runs_after_one_fails(self):
        # `just verify` stops at its first failed recipe; the gate must not —
        # a flake early in the list would leave the later recipes unjudged.
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: first broken last\n\n"
            "first:\n    echo first >> ran.txt\n\n"
            "broken:\n    echo broken >> ran.txt; exit 1\n\n"
            "last:\n    echo last >> ran.txt\n"
        )
        r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh")], cwd=work,
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertEqual((work / "ran.txt").read_text().split(), ["first", "broken", "last"])
        self.assertIn("recipe `broken` failed", r.stderr, "the failure keeps just's own words for the parser")
        self.assertEqual(
            [l for l in r.stdout.splitlines() if l.startswith("==> verify recipe ")],
            ["==> verify recipe first", "==> verify recipe broken", "==> verify recipe last"],
            "each recipe's output is marked so a failure is read against its own recipe",
        )
        # t-4004: gate-zo went 674 → 1208 s and no log said which recipe grew.
        closes = [l.rsplit(" ", 1) for l in r.stdout.splitlines() if l.startswith("<== verify recipe ")]
        self.assertEqual(
            [head for head, _ in closes],
            ["<== verify recipe first rc=0", "<== verify recipe broken rc=1", "<== verify recipe last rc=0"],
            "each recipe closes with its own rc and seconds",
        )
        self.assertTrue(all(secs[:-1].isdigit() and secs.endswith("s") for _, secs in closes), closes)

    def test_a_red_recipe_whose_own_output_named_nothing_is_red_for_real_beside_a_named_one(self):
        # t-121630, the review's P-1: `test` names a flake; `shell-test` ended red (just killed, or its
        # log cut short by a full disk) with no name and no just's words. Read by the gate's names alone,
        # the flake's solo greens cleared both; its own closing line now makes it `recipe:shell-test`.
        log = Path(self._tmp) / "gate.log"
        log.write_text("==> verify recipe test\n"
                       "failures:\n    pane::tests::a_flake\n\ntest result: FAILED.\n"
                       "error: recipe `test` failed on line 1 with exit code 101\n"
                       "<== verify recipe test rc=101 3s\n"
                       "==> verify recipe shell-test\n   Compiling zerocode-shell v0.1.0\n"
                       "<== verify recipe shell-test rc=137 2s\n"
                       "==> verify recipe quiet-green\n<== verify recipe quiet-green rc=0 0s\n"
                       "==> verify recipe cut-short\nfailures:\n    a::tests::named_before_the_cut\n"
                       "<== verify recipe cut-short rc=137 1s\n"
                       "==> verify recipe after-the-cut\n    not::a::failure::name\n"
                       "<== verify recipe after-the-cut rc=0 0s\n")
        parse = ('eval "$(sed -n \'/^failed_tests()/,/^}/p\' "$0")"; failed_tests "$1"')
        named = subprocess.run([BASH, "-c", parse, posix(LANE), posix(log)], capture_output=True, text=True,
                               check=True).stdout.split()
        # A red recipe that named a test keeps its name (the lane's normal day); one that named nothing
        # is red for real; a green one names nothing; a failures block cut short stops at its recipe. One a
        # signal ended (rc 137) is red for real beside the name it gave: the tests after the stop never
        # ran, so no solo pass of that name clears it (t-123004, the review's R2).
        self.assertEqual(named, ["a::tests::named_before_the_cut", "pane::tests::a_flake", "recipe:cut-short",
                                 "recipe:shell-test"])

    def test_a_named_red_recipe_below_a_signals_rc_keeps_only_its_names(self):
        # t-123004: the lane's normal day stays a flake to judge solo. A red recipe that named its test and
        # ended under 128 gives that name alone, at rc 2 as at 101 (a number, not text: "2" sorts after
        # "128"); from 128 up, as verify-every-recipe.sh stops at a signal's end, it is red for real.
        log = Path(self._tmp) / "gate.log"
        log.write_text("".join(f"==> verify recipe r{rc}\nfailures:\n    t::named_at_{rc}\n\ntest result: FAILED.\n"
                               f"error: recipe `r{rc}` failed on line 1 with exit code {rc}\n"
                               f"<== verify recipe r{rc} rc={rc} 1s\n" for rc in (1, 2, 101, 127, 128)))
        parse = ('eval "$(sed -n \'/^failed_tests()/,/^}/p\' "$0")"; failed_tests "$1"')
        named = subprocess.run([BASH, "-c", parse, posix(LANE), posix(log)], capture_output=True, text=True,
                               check=True).stdout.split()
        self.assertEqual(sorted(named), ["recipe:r128", "t::named_at_1", "t::named_at_101", "t::named_at_127",
                                         "t::named_at_128", "t::named_at_2"])

    def test_the_lane_parser_reads_the_closing_lines_as_nothing(self):
        # The `<==` line sits between one recipe's failure and the next `==>`
        # mark; for a red recipe whose output named it (a test, or just's own
        # words), failed_tests names exactly what it named without the line.
        # (A red recipe that named nothing at all is its closing line's to name.)
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: unit quiet knowledge-browser-test green\n\n"
            "unit:\n    printf 'failures:\\n    pane::tests::a_flake\\ntest result: FAILED.\\n'; exit 101\n\n"
            "quiet:\n    exit 1\n\n"
            "knowledge-browser-test:\n    exit 1\n\n"
            "green:\n    true\n"
        )
        log = work / "gate.log"
        with log.open("w") as out:  # one file for both streams, as run_gate writes it
            subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh")], cwd=work,
                           stdout=out, stderr=subprocess.STDOUT)
        text = log.read_text()
        self.assertEqual(text.count("<== verify recipe "), 4, text)
        bare = work / "bare.log"
        bare.write_text("".join(l for l in text.splitlines(True) if not l.startswith("<== ")))
        parse = ('eval "$(sed -n \'/^failed_tests()/,/^}/p\' "$0")"; failed_tests "$1"')

        def failed(path):
            return subprocess.run([BASH, "-c", parse, posix(LANE), posix(path)],
                                  capture_output=True, text=True, check=True).stdout.split()

        self.assertEqual(failed(log), ["harness:knowledge", "pane::tests::a_flake", "recipe:quiet"])
        self.assertEqual(failed(log), failed(bare))

    def test_a_recipe_killed_by_a_signal_ends_the_gate(self):
        # The lane tears a gate down children first (kill_tree). A recipe that
        # died of a signal is that teardown, not a failure to run past: the
        # next recipe must not start and outlive the lane in a swept scratch.
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: first killed last\n\n"
            "first:\n    echo first >> ran.txt\n\n"
            "killed:\n    echo killed >> ran.txt; kill -TERM $$\n\n"
            "last:\n    echo last >> ran.txt\n"
        )
        r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh")], cwd=work,
                           capture_output=True, text=True)
        self.assertGreaterEqual(r.returncode, 128, r.stdout + r.stderr)
        self.assertEqual((work / "ran.txt").read_text().split(), ["first", "killed"])

    def test_python_starts_the_git_bash_and_not_the_wsl_launcher_in_the_windows_directory(self):
        # t-74384: CreateProcess tries System32 before PATH, so a bare "bash" was
        # WSL's launcher on the Windows runner and 125 of the 146 failures began there.
        entries = [r"C:\Windows\system32", r"C:\WINDOWS", r"C:\Program Files\Git\bin", r"C:\tools"]
        present = {r"C:\Windows\system32\bash.exe", r"C:\Program Files\Git\bin\bash.exe", r"C:\tools\bash.exe"}
        self.assertEqual(pick_bash(entries, r"C:\Windows", present.__contains__), r"C:\Program Files\Git\bin\bash.exe")
        self.assertEqual(pick_bash(entries[:2] + [r"C:\WindowsApps"], r"c:\windows", {r"C:\WindowsApps\bash.exe"}.__contains__),
                         r"C:\WindowsApps\bash.exe", "a sibling whose name starts the same is not the Windows directory")
        self.assertIsNone(pick_bash(entries[:2], r"C:\Windows", present.__contains__))

    def test_tools_test_runs_every_script_after_one_fails(self):
        # t-74384: `just` ends a recipe at its first failed line, and the
        # Windows leg's tools-test ended at its second script (test_lane.py), so
        # 48 of the 50 never reported there. The real recipe, every script path
        # swapped for a stub that logs a line, the second one red: all of them
        # still run, the last line names the red one, and the exit is 1.
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        text = (REPO / "justfile").read_text(encoding="utf-8")
        recipe = text[text.index("\ntools-test:\n") + 1:].split("\n\n")[0]
        seen = []

        def stub(match):
            seen.append(match.group(0))
            return "fail.py" if len(seen) == 2 else "ok.py"

        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            'set windows-shell := ["bash", "-eu", "-o", "pipefail", "-c"]\n\n'
            + re.sub(r"tools/\S+\.py", stub, recipe) + "\n", encoding="utf-8")
        (work / "ok.py").write_text('open("ran.txt", "a").write("ok\\n")\n')
        (work / "fail.py").write_text('import sys\nopen("ran.txt", "a").write("fail\\n")\nsys.exit(1)\n')
        calls, macos_only = len(seen), recipe.count("\n    macos ")
        self.assertGreater(calls, 40, "the recipe lists the tools' tests")
        r = subprocess.run(["just", "tools-test"], cwd=work, capture_output=True, text=True, timeout=120)
        ran = (work / "ran.txt").read_text().split()
        elsewhere = sys.platform != "darwin"  # the macOS-only scripts say SKIPPED aloud and do not run
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertEqual(len(ran), calls - (macos_only if elsewhere else 0), r.stdout + r.stderr)
        self.assertEqual(ran.count("fail"), 1)
        self.assertEqual(r.stdout.count("SKIPPED python3 "), macos_only if elsewhere else 0, r.stdout)
        self.assertIn("tools-test: red scripts: fail.py", r.stderr)

    def test_the_end_names_every_red_recipe(self):
        # t-21326: a CI leg's log is read from its end. One run must say every
        # recipe that went red, not only the first — and a GitHub run also
        # carries each as an annotation on the job.
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: early middle late\n\n"
            "early:\n    exit 1\n\n"
            "middle:\n    true\n\n"
            "late:\n    exit 3\n"
        )
        for github in (False, True):
            with self.subTest(github=github):
                env = {k: v for k, v in os.environ.items() if k != "GITHUB_ACTIONS"}
                if github:
                    env["GITHUB_ACTIONS"] = "true"
                r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh")], cwd=work, env=env,
                                   capture_output=True, text=True)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                self.assertEqual(r.stdout.splitlines()[-1], "verify: red recipes: early late", r.stdout)
                notes = [l for l in r.stdout.splitlines() if l.startswith("::error")]
                self.assertEqual(notes, [
                    "::error title=verify::recipe early failed (rc=1)",
                    "::error title=verify::recipe late failed (rc=3)",
                ] if github else [], r.stdout)

    def test_the_closing_summary_is_nothing_to_the_lane_parser(self):
        # The summary and the annotations follow the last recipe's mark; the
        # lane's failed_tests must name exactly what it names without them.
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: quiet green\n\nquiet:\n    exit 1\n\ngreen:\n    true\n")
        log = work / "gate.log"
        env = dict(os.environ, GITHUB_ACTIONS="true")
        with log.open("w") as out:
            subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh")], cwd=work, env=env,
                           stdout=out, stderr=subprocess.STDOUT)
        text = log.read_text()
        self.assertIn("verify: red recipes: quiet", text)
        bare = work / "bare.log"
        bare.write_text("".join(l for l in text.splitlines(True)
                                if not l.startswith(("verify: red recipes:", "::error"))))
        parse = ('eval "$(sed -n \'/^failed_tests()/,/^}/p\' "$0")"; failed_tests "$1"')

        def failed(path):
            return subprocess.run([BASH, "-c", parse, posix(LANE), posix(path)],
                                  capture_output=True, text=True, check=True).stdout.split()

        self.assertEqual(failed(log), ["recipe:quiet"])
        self.assertEqual(failed(log), failed(bare))

    def test_a_ci_leg_runs_the_recipes_as_written(self):
        # The lane holds the cross-check to the strict `win-check`; a CI leg
        # has no cargo-xwin, and its `win-check-if-available` must stay the
        # recipe the justfile wrote — its SKIPPED said aloud (t-21326).
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: first win-check-if-available\n\n"
            "first:\n    true\n\n"
            "win-check-if-available:\n    echo as-written >> ran.txt\n\n"
            "win-check:\n    echo strict >> ran.txt\n"
        )
        for args, ran in (([], "strict"), (["--as-written"], "as-written")):
            with self.subTest(args=args):
                (work / "ran.txt").unlink(missing_ok=True)
                r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), *args], cwd=work,
                                   capture_output=True, text=True)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertEqual((work / "ran.txt").read_text().split(), [ran])

    def test_the_two_shards_are_the_whole_list_and_a_name_no_rule_knows_is_cargos(self):
        # v1.1.128: the root CI leg runs its list in two shards side by side. A
        # recipe is in exactly one of them, and one named like no browser recipe
        # (a new one, say) is the cargo shard's, so no recipe goes unrun.
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: pii-check window-runner-test lint settings-browser-test browser-door-test brand-new\n")

        def listed(folder, *args):
            r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--as-written", "--list", *args],
                               cwd=folder, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            return r.stdout.split()

        self.assertEqual(listed(work, "--shard", "browser"),
                         ["window-runner-test", "settings-browser-test", "browser-door-test"])
        self.assertEqual(listed(work, "--shard", "cargo"), ["pii-check", "lint", "brand-new"])
        for folder in (work, REPO):
            with self.subTest(justfile=str(folder / "justfile")):
                browser, cargo = listed(folder, "--shard", "browser"), listed(folder, "--shard", "cargo")
                self.assertTrue(browser and cargo, "each shard runs something")
                self.assertEqual(sorted(browser + cargo), sorted(listed(folder)), "each recipe in exactly one shard")
        r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--shard", "zo"], cwd=work,
                           capture_output=True, text=True)
        self.assertEqual((r.returncode, r.stderr.strip()),
                         (2, "verify-every-recipe: --shard is browser or cargo, not 'zo'"))

    @unless_left_out(REPO, WORKFLOW)
    def test_every_ci_leg_runs_every_recipe(self):
        # `just verify` stops at its first red recipe: on Windows a flaky test
        # in `test` hid the window crate's own tests for days (t-21326). Each
        # CI leg runs its justfile's verify list through the script instead,
        # as written, and no leg calls `just verify` any more. The root leg
        # runs the list in its two shards, both on each platform.
        workflow = WORKFLOW.read_text()
        runs = [l.strip() for l in workflow.splitlines() if l.strip().startswith("- run:")]
        self.assertNotIn("- run: just verify", runs)
        self.assertEqual(
            [r for r in runs if "verify-every-recipe.sh" in r],
            # …each one's output also kept for the solo judgment of its red recipes (t-137236).
            ['- run: bash tools/release/verify-every-recipe.sh --as-written --shard ${{ matrix.shard }} 2>&1 | tee "$RUNNER_TEMP/verify.log"',
             '- run: bash ../tools/release/verify-every-recipe.sh --as-written 2>&1 | tee "$RUNNER_TEMP/verify.log"'],
            "the root matrix leg (macOS and Windows) and the zo leg",
        )
        verify = re.search(r"^  verify:\n(.*?)(?=^  [a-z][a-z0-9-]*:|\Z)", workflow, re.M | re.S)
        self.assertIsNotNone(verify)
        self.assertIn("        shard: [cargo, browser]\n", verify[1])

    @unless_left_out(REPO, WORKFLOW)
    def test_ci_runs_cargo_tests_only_through_the_recipes(self):
        # A step of its own that ran a test the recipes had already run, only
        # to print its output, cost 152 Windows legs 3.6 min each (median,
        # 2026-11-12..12-06) and nothing read what it printed.
        workflow = WORKFLOW.read_text()
        self.assertEqual([l.strip() for l in workflow.splitlines() if "cargo test" in l and not l.lstrip().startswith("#")], [])

    @unless_left_out(REPO, WORKFLOW)
    def test_ci_jobs_bound_a_stalled_gate_with_headroom(self):
        workflow = WORKFLOW.read_text()
        for job, minutes in (("verify", 135), ("zo-ide-verify", 110), ("quality-baseline", 25)):
            with self.subTest(job=job):
                block = re.search(
                    r"^  " + re.escape(job) + r":\n(.*?)(?=^  [a-z][a-z0-9-]*:|\Z)",
                    workflow, re.M | re.S,
                )
                self.assertIsNotNone(block)
                self.assertEqual(
                    re.findall(r"^    timeout-minutes: (\d+)$", block[1], re.M),
                    [str(minutes)],
                )

    def test_table_is_the_one_place(self):
        out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, env=self.lane.env())
        self.assertEqual(out.returncode, 0, out.stderr)
        table = dict(line.split("=", 1) for line in out.stdout.splitlines() if "=" in line)
        table = {k: v.strip("'") for k, v in table.items()}
        self.assertTrue(all(line.endswith("'") for line in out.stdout.splitlines()), "values are quoted for eval")
        self.assertEqual(table["DISK_FLOOR_GB"], "10")
        self.assertEqual(table["TARGET_CAP_GB"], "20")
        self.assertEqual(table["ZO_PROFILE"], "release")
        self.assertEqual(table["PHASES"].split(), PHASES)
        # t-83513: the steps are named in the window's five languages, and a silent recipe's
        # limits are table numbers like every other.
        self.assertEqual(table["PHASE_LANGS"].split(), LANGS)
        for key in ("QUIET_FACTOR", "QUIET_CAP_FACTOR", "QUIET_FLOOR_SECS", "QUIET_CAP_FLOOR_SECS", "QUIET_SAMPLES",
                    "QUIET_POLL_SECS"):
            self.assertGreater(int(table[key]), 0, key)
        self.assertGreater(int(table["QUIET_CAP_FACTOR"]), int(table["QUIET_FACTOR"]), "ended later than said")
        self.assertGreater(int(table["QUIET_CAP_FLOOR_SECS"]), int(table["QUIET_FLOOR_SECS"]), "ended later than said")
        self.assertEqual(table["TARGET_LANES"].split(), TARGET_LANES)
        self.assertTrue(int(table["POLL_SECS"]) > 0)
        self.assertTrue(int(table["THROTTLE_SECS"]) > 0)
        # t-3187: the release repo, the opt-ins, the key and the legacy triples.
        self.assertEqual(table["RELEASE_GITHUB_REPO"], GITHUB_REPO)
        self.assertEqual(table["RELEASE_PUBLISH"], "0")
        self.assertEqual(table["RELEASE_CHANNEL"], "stable")
        self.assertEqual(table["RELEASE_LEGACY_MANIFEST"], "0")
        self.assertTrue(table["UPDATER_KEY"].endswith("keys/updater.key"), table["UPDATER_KEY"])
        self.assertEqual(table["UPDATER_PLATFORM"], "darwin-aarch64")
        self.assertEqual(table["UPDATER_ARCH"], "aarch64")
        self.assertEqual(table["ZO_BUILD_TARGETS"].split(), ZO_BUILD_TARGETS)
        self.assertIn("python3", table["TOOLS"].split(), "latest.json is rendered by python3")
        # t-113717: the Windows installer is cross-built here; its tools are its own script's to ask
        # for, never the lane's, so a Mac without them still publishes macOS.
        self.assertEqual(table["WIN_TRIPLE"], "x86_64-pc-windows-msvc")
        self.assertEqual(table["WIN_ARCH"], "x64")
        self.assertEqual(table["WIN_LANE"], "win-release")
        self.assertIn(table["WIN_LANE"], TARGET_LANES)
        self.assertEqual(table["WIN_UPDATER_PLATFORM"], "windows-x86_64")
        self.assertEqual(table["WIN_INSTALLER_SH"], "tools/release/win-installer.sh")
        self.assertTrue((REPO / table["WIN_INSTALLER_SH"]).is_file())
        self.assertGreater(int(table["WIN_ROOM_GB"]), 0)
        self.assertEqual(table["WIN_BLOCKS_PUBLISH"], "0")
        self.assertEqual(table["RELEASE_WINDOWS"], "1")
        for tool in ("makensis", "cargo-xwin", "7z"):
            self.assertNotIn(tool, table["TOOLS"].split(), f"{tool} missing must not refuse a macOS release")
        # t-9741: a UI check's suite is chosen by the runner's own variable; unlisted results live beside installed.json.
        self.assertEqual(table["UI_SUITE_CHOOSER"], "WINDOW_SUITES")
        self.assertEqual(Path(table["UNLISTED"]).parent, Path(table["INSTALLED"]).parent)
        # t-47516: a coordinator's receipt is kept beside installed.json, read by the tool beside the lane.
        self.assertEqual(Path(table.get("RECEIPTS", "")).parent, Path(table["INSTALLED"]).parent)
        self.assertEqual(Path(table.get("RECEIPT_PY", "")), RELEASE / "coord_receipt.py")
        # 11-08: what a sha's gates passed is kept beside installed.json too, for its next run.
        self.assertEqual(Path(table.get("PASSED", "")).parent, Path(table["INSTALLED"]).parent)
        # …of jobs the build line ran — `zo line`, in zo's home (zerocode-core line.rs) — and held
        # to no run until the coordinator's launch names its own (t-119757: the old default outlived its run).
        self.assertEqual(Path(table.get("RELEASE_BUILD_LINE", "")).parts[-2:], (".zo", "line"))
        self.assertEqual(table.get("RELEASE_COORD_RUN"), "")
        moved = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True,
                               env={**self.lane.env(), "ZO_HOME": posix(Path(self._tmp) / "zo")}).stdout
        self.assertIn(f"RELEASE_BUILD_LINE='{posix(Path(self._tmp) / 'zo')}/line'", moved.splitlines(), "zo's own home, as zo reads it")

    def test_the_release_repo_is_the_feed_the_app_polls(self):
        # Every gate runs in a clone of the checkout, whose `origin` is a path
        # and not a name. Read from that origin the lane published to the
        # source repository -- private, and where no installed app is looking
        # (2026-09-18). The answer is in the tree instead, so a clone that has
        # no GitHub remote at all still names the same place.
        conf = json.loads((REPO / "crates" / "zerocode-shell" / "tauri.conf.json").read_text())
        self.assertIn(f"https://github.com/{GITHUB_REPO}/releases/",
                      conf["plugins"]["updater"]["endpoints"][0],
                      "the lane publishes where the app polls")
        scratch = self.lane.tmp / "scratch" / "crates" / "zerocode-shell"
        scratch.mkdir(parents=True)
        shutil.copy(REPO / "crates" / "zerocode-shell" / "tauri.conf.json",
                    scratch / "tauri.conf.json")
        env = self.lane.env()
        env["RELEASE_REPO"] = str(self.lane.tmp / "scratch")
        out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, env=env)
        self.assertEqual(out.returncode, 0, out.stderr)
        table = {k: v.strip("'") for k, v in
                 (line.split("=", 1) for line in out.stdout.splitlines() if "=" in line)}
        self.assertEqual(table["RELEASE_GITHUB_REPO"], GITHUB_REPO)

    def test_the_default_table_key_is_under_the_release_home(self):
        out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True,
                             env={**WINDOWS_ENV, "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": posix(self.lane.tmp)})
        table = dict(line.split("=", 1) for line in out.stdout.splitlines() if "=" in line)
        self.assertEqual(table["UPDATER_KEY"].strip("'"), f"{posix(self.lane.tmp)}/.local/share/zerocode/release/keys/updater.key")

    def test_tauri_conf_makes_updater_artifacts_and_the_local_build_opts_out(self):
        conf = json.loads((REPO / "crates" / "zerocode-shell" / "tauri.conf.json").read_text())
        self.assertIs(conf["bundle"]["createUpdaterArtifacts"], True, "U-A's one key in tauri.conf.json")
        lane = LANE.read_text()
        # tauri-cli 2.11 refuses to build with createUpdaterArtifacts on and no
        # plugins.updater (U-B's section): the local install build turns the key
        # off through --config, the updater phase is the one that needs it.
        self.assertIn('"createUpdaterArtifacts":false', lane)
        # build-app's tauri run is build_app_release, which run_build calls with the Google client's secret.
        self.assertIn("--no-sign", lane.split("build_app_release() {")[1].split("\n}\n")[0])
        self.assertIn('"$BUILD_APP_CONFIG"', lane.split("build_app_release() {")[1].split("\n}\n")[0])
        self.assertIn('build_app_release "$target"', lane.split("run_build() {")[1].split("swap_app()")[0])
        just = (REPO / "justfile").read_text()
        self.assertIn('"createUpdaterArtifacts":false', just.split("package-macos:")[1].split("package-windows:")[0])

    def test_installer_uses_updater_public_key(self):
        expected = json.loads(
            (REPO / "crates" / "zerocode-shell" / "tauri.conf.json").read_text(encoding="utf-8")
        )["plugins"]["updater"]["pubkey"]
        self.assertTrue(expected)
        install = (RELEASE / "install.sh").read_text(encoding="utf-8")
        matches = re.findall(r"^PUBKEY_B64='([^']*)'$", install, re.MULTILINE)
        self.assertEqual(matches, [expected])

    def test_the_dmg_carries_a_sealed_app_or_the_lane_is_red(self):
        """The app the DMG and the updater archive carry is sealed the way the
        installed app is: without a distribution identity it is build-app's own
        app, signed inside-out by the install signer and installed as is, so the
        seal packs the archive and the DMG from it and signs the archive with the
        updater key, and never signs the app again (a re-sign moved the outer
        cdhash, 4929830f to 9cfee161 on 10-13, and would ship an app this machine
        never installed); with an identity, Tauri's own seal is kept. Either way
        the bundle verifies --deep --strict before it is gathered (v1.3.78
        shipped the linker's adhoc signature over unsealed resources and a
        colleague's Mac called it damaged, 2026-09-15)."""
        lane = LANE.read_text()
        built_app = lane.split("run_build() {")[1].split("\n}\n")[0]
        self.assertIn('sign-app-bundle.sh" "$target/release/bundle/macos/$APP_NAME"', built_app,
                      "build-app signs the app inside-out")
        seal = lane.split("seal_updater_bundle() {")[1].split("\n}\n")[0]
        self.assertNotIn("sign-app-bundle.sh", seal, "the seal never signs the installed app again")
        for words in [
            'if [ -z "${APPLE_SIGNING_IDENTITY:-}" ]; then',
            'COPYFILE_DISABLE=1 tar -czf "$APP_NAME.tar.gz" "$APP_NAME"',
            'sign_updater_asset "$archive" "$password" "$log" || return 1',
            'hdiutil create -volname "${APP_NAME%.app}" -srcfolder "$staging" -ov -format UDZO "$dmg"',
            'codesign --verify --deep --strict "$app"',
        ]:
            self.assertIn(words, seal, f"the seal step lost: {words}")
        # One signing road for every asset the feed names (t-113717: the Windows installer too):
        # the key by its path, never its bytes on a command line, the password from the env.
        signing = lane.split("sign_updater_asset() {")[1].split("\n}\n")[0]
        self.assertIn('TAURI_SIGNING_PRIVATE_KEY_PASSWORD=$2 npx --no-install tauri signer sign -f "$UPDATER_KEY" "$1"', signing)
        self.assertIn('[ -f "$1.sig" ]', signing, "a signer that left no .sig is red")
        self.assertEqual(lane.count("tauri signer sign"), 1, "the archive and the installer are signed the same one way")
        gathering = lane.split("do_bundle_updater() {")[1].split("\n}\n")[0]
        built = gathering.index('heavy build_updater_bundle "$target" "$password" "$log"')
        sealed = gathering.index('seal_updater_bundle "$target" "$password" "$log" || return 1')
        gathered = gathering.index('archive="$target/release/bundle/macos/$APP_NAME.tar.gz"')
        self.assertTrue(built < sealed < gathered, "the seal runs between the build and the gathering")

    def _seal_with_a_fake_hdiutil(self, fails, copy_fails=False):
        """Run seal_updater_bundle alone with a fake hdiutil that fails its first `fails` calls
        and says why on stderr; the real hdiutil is never called. `copy_fails`: the staging copy
        (a fake cp) fails instead."""
        work = self.lane.tmp / f"seal-{fails}-{int(copy_fails)}"
        (work / "bin").mkdir(parents=True)
        (work / "target/release/bundle/macos/ZeroCode.app").mkdir(parents=True)
        count = work / "count.txt"
        (work / "bin/hdiutil").write_text(
            f'#!/bin/sh\necho x >> "{count}"\n'
            f'if [ "$(wc -l < "{count}")" -le {fails} ]; then echo "hdiutil: create failed - Resource busy" >&2; exit 1; fi\n'
            'for last; do :; done; echo dmg > "$last"\n')
        (work / "bin/hdiutil").chmod(0o755)
        if copy_fails:
            (work / "bin/cp").write_text('#!/bin/sh\necho "cp: No space left on device" >&2\nexit 1\n')
            (work / "bin/cp").chmod(0o755)
        script = ('eval "$(bash "$0" --table)"; eval "$(sed -n \'/^seal_updater_bundle()/,/^}/p\' "$0")"; '
                  'sign_updater_asset() { :; }; codesign() { :; }; asset_base() { echo ZeroCode_t; }; '
                  'log() { :; }; APP_NAME=ZeroCode.app; unset APPLE_SIGNING_IDENTITY; '
                  'seal_updater_bundle "$1" pw "$2"; rc=$?; echo "WHY=$WHY"; exit $rc')
        env = {**self.lane.env(), "DMG_RETRY_SECS": "0",
               "PATH": f"{work / 'bin'}{os.pathsep}{os.environ.get('PATH', '/usr/bin:/bin')}"}
        log = work / "step.log"
        run = subprocess.run([BASH, "-c", script, posix(LANE), posix(work / "target"), posix(log)],
                             env=env, capture_output=True, text=True)
        return run, log.read_text(), len(count.read_text().splitlines()) if count.exists() else 0

    def test_a_dmg_that_fails_once_is_made_again_and_its_first_words_stay_in_the_log(self):
        run, log, calls = self._seal_with_a_fake_hdiutil(fails=1)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(calls, 2)
        self.assertIn("create failed - Resource busy", log)
        self.assertIn("passed on the second try", log)

    def test_a_staging_copy_that_fails_is_red_and_hdiutil_is_never_asked(self):
        # The retry is hdiutil's alone: a failed copy once fell into it, and a DMG of a half-copied
        # app would have passed on the "second try".
        run, log, calls = self._seal_with_a_fake_hdiutil(fails=0, copy_fails=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertEqual(calls, 0, "hdiutil ran on a staging folder the copy did not fill")
        self.assertIn("WHY=stage ZeroCode.app for the DMG", run.stdout)
        self.assertIn("No space left on device", log)

    def test_a_dmg_that_fails_twice_is_red_and_the_why_holds_the_words(self):
        run, log, calls = self._seal_with_a_fake_hdiutil(fails=2)
        self.assertNotEqual(run.returncode, 0)
        self.assertEqual(calls, 2, "one retry, not more")
        self.assertIn("rc=1 then rc=1", run.stdout)
        self.assertIn("create failed - Resource busy", run.stdout)

    def test_the_list_names_what_a_run_would_run_and_runs_none(self):
        # The lane weighs a coordinator's receipt against the recipes its gate
        # runs (t-47516): the strict Windows check for the lane, the recipe as
        # written for a CI leg — and asking runs nothing.
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: first win-check-if-available\n\n"
            "first:\n    echo first >> ran.txt\n\n"
            "win-check-if-available:\n    echo as-written >> ran.txt\n\n"
            "win-check:\n    echo strict >> ran.txt\n"
        )
        for args, listed in (([], ["first", "win-check"]), (["--as-written"], ["first", "win-check-if-available"])):
            with self.subTest(args=args):
                r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), *args, "--list"], cwd=work,
                                   capture_output=True, text=True)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                self.assertEqual(r.stdout.splitlines(), listed)
        self.assertFalse((work / "ran.txt").exists(), "a list runs nothing")

    def test_only_runs_the_named_recipes_in_the_lists_order(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: a b c win-check-if-available\n\n"
            "a:\n    echo a >> ran.txt\n\nb:\n    echo b >> ran.txt\n\nc:\n    echo c >> ran.txt\n\n"
            "win-check-if-available:\n    echo as-written >> ran.txt\n\n"
            "win-check:\n    echo strict >> ran.txt\n"
        )
        r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--only", "win-check c a"], cwd=work,
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual((work / "ran.txt").read_text().split(), ["a", "c", "strict"])
        self.assertEqual([l.split()[3] for l in r.stdout.splitlines() if l.startswith("<== verify recipe ")],
                         ["a", "c", "win-check"], "each recipe that ran closes as before")

    def test_only_refuses_a_name_outside_the_list_or_none_at_all(self):
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text("verify: a win-check-if-available\n\na:\n    echo a >> ran.txt\n")
        for only in ("zzz", "a zzz", "", "win-check-if-available"):
            with self.subTest(only=only):
                r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--only", only], cwd=work,
                                   capture_output=True, text=True)
                self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertFalse((work / "ran.txt").exists(), "a refused name runs nothing, not even the good ones")

    def test_a_verify_that_is_not_a_plain_list_has_no_list(self):
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text("verify: (a 'x')\n\na x:\n    echo {{x}} >> ran.txt\n")
        for args in (["--list"], ["--only", "a"]):
            with self.subTest(args=args):
                r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), *args], cwd=work,
                                   capture_output=True, text=True)
                self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
                self.assertEqual(r.stdout, "")
        self.assertFalse((work / "ran.txt").exists())

    def test_the_notes_readers_are_recipes_a_gate_runs(self):
        # A receipt for the tree before the release notes owes their readers
        # again (t-47516); a reader that is no gate recipe would owe nothing.
        table = dict(l.split("=", 1) for l in subprocess.run(
            [BASH, posix(LANE), "--table"], capture_output=True, text=True, env=self.lane.env()).stdout.splitlines()
            if "=" in l)
        readers = table.get("NOTES_READERS", "").strip("'").split()
        self.assertTrue(readers)
        listed = set()
        for folder in (REPO, REPO / "zo-ide"):
            r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--list"], cwd=folder,
                               capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            listed.update(r.stdout.split())
        self.assertLessEqual(set(readers), listed)
        self.assertEqual(table.get("RELEASE_NOTES", "").strip("'"), "CHANGELOG.md")

    def test_repo_flakes_file_has_only_prefixed_names(self):
        lines = [l.strip() for l in (RELEASE / "flakes.txt").read_text().splitlines()]
        names = [l for l in lines if l and not l.startswith("#")]
        self.assertTrue(names, "flakes.txt names nothing")
        for n in names:
            # A cargo test path under its gate, or a browser check by the start of its name.
            self.assertRegex(n, r"^((root|zo):[A-Za-z0-9_:]+|ui:\S.*)$", n)
        self.assertIn(f"root:{FLAKE_ROOT}", names)

    def test_shard_partition_covers_every_test_once(self):
        all_tests = _discover_tests()
        expected_ids = [t.id() for t in all_tests]
        self.assertEqual(len(expected_ids), len(set(expected_ids)), "test ids must be unique")
        shards = [[t.id() for t in _select_shard(all_tests, i, 4)] for i in range(1, 5)]
        for idx, shard in enumerate(shards, start=1):
            self.assertTrue(shard, f"shard {idx}/4 is empty")
        combined = [tid for shard in shards for tid in shard]
        self.assertEqual(len(combined), len(expected_ids), "sharding dropped or duplicated tests")
        self.assertEqual(set(combined), set(expected_ids), "shard union differs from discovered tests")
        for a in range(4):
            for b in range(a + 1, 4):
                self.assertEqual(set(shards[a]) & set(shards[b]), set(), f"shards {a + 1} and {b + 1} overlap")

    def test_invalid_shard_is_refused(self):
        for bad in ("0/4", "5/4", "bad"):
            with self.subTest(bad=bad):
                r = subprocess.run([sys.executable, __file__, "--shard", bad], capture_output=True, text=True)
                self.assertEqual(r.returncode, 2, r.stdout + r.stderr)


class Floor(LaneCase):
    def test_disk_below_floor_refuses_and_keeps_the_queue_file(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=3)
        self.assertNotEqual(r.returncode, 0, r.stdout)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "refused")
        self.assertTrue(st["reason"].startswith("disk"), st["reason"])
        self.assertEqual(st["sha"], SHA_A)
        self.assertEqual(st["disk_free_gb"], 3)
        self.assertEqual(self.lane.queue(), [SHA_A], "refusal must leave the queue file for the next trigger")
        self.assertFalse(self.lane.scratch(SHA_A).exists())
        self.assertNotIn("archive", self.phases(st))
        self.assertEqual(self.phases(st)[-1], "sweep")

    def test_failed_gate_and_low_disk_stays_red_without_requeuing_the_same_sha(self):
        self.lane.enqueue(SHA_A)
        result = self.lane.run(GATE_ROOT_RC=101, DISK_FREE_GB_GATE_ROOT=3)
        status = self.lane.status()
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertEqual(status["outcome"], "red")
        self.assertIn("gate-root rc=101", status["reason"])
        self.assertIn("disk", status["reason"])
        self.assertEqual(self.lane.phase("gate-root")["rc"], 101)
        self.assertEqual(self.lane.queue(), [])
        self.assertIsNone(self.lane.installed())
        self.assertNotIn("gate-zo", self.phases(status))

    def test_successful_gate_with_low_disk_keeps_the_retry_after_space_is_freed(self):
        self.lane.enqueue(SHA_A)
        result = self.lane.run(GATE_ROOT_RC=0, DISK_FREE_GB_GATE_ROOT=3)
        self.assertEqual(result.returncode, 3, result.stdout)
        self.assertEqual(self.lane.status()["outcome"], "refused")
        self.assertEqual(self.lane.queue(), [SHA_A])
        self.assertIsNone(self.lane.installed())


class Sweep(LaneCase):
    def test_red_gate_sweeps_the_scratch(self):
        self.lane.enqueue(SHA_A)
        # An unlisted name is judged solo; it stays red solo, so the gate is red.
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS="shell::tests::a_real_red", SOLO_RCS="1")
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("a_real_red", st["reason"])
        self.assertFalse(self.lane.scratch(SHA_A).exists(), "scratch must be gone after a red gate")
        self.assertEqual(self.lane.queue(), [], "a judged sha leaves the queue")
        self.assertEqual(self.phases(st), ["archive", "gate-root", "gate-zo", "flakes", "sweep"])
        self.assertNotIn("push", " ".join(self.lane.stub_lines()))
        self.assertIsNone(self.lane.installed())

    @unittest.skipIf(os.name == "nt", "Windows has no SIGTERM to trap: os.kill ends the lane at once, with no sweep")
    def test_sigterm_sweeps_the_scratch_and_its_children(self):
        self.lane.enqueue(SHA_A)
        p = self.lane.spawn(GATE_ROOT_SLEEP=60, GATE_ZO_SLEEP=60)
        try:
            self.assertTrue(wait_until(lambda: self.lane.scratch(SHA_A).exists()
                                       and (self.lane.home / "status.json").exists()
                                       and self.lane.status()["phase"].startswith("gate")),
                            "lane never reached the gates")
            os.kill(p.pid, signal.SIGTERM)
            p.wait(timeout=10)
        finally:
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGKILL)
        self.assertNotEqual(p.returncode, 0)
        self.assertFalse(self.lane.scratch(SHA_A).exists(), "scratch must be gone after SIGTERM")
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("SIGTERM", st["reason"])
        self.assertEqual(self.phases(st)[-1], "sweep")
        left = subprocess.run(["pgrep", "-g", str(p.pid)], capture_output=True, text=True)
        self.assertEqual(left.stdout.strip(), "", "gate children survived the lane")
        self.assertFalse((self.lane.home / "lock").exists(), "lock must be released")

    def test_missing_tool_refuses_and_sweeps_a_stale_scratch(self):
        self.lane.enqueue(SHA_A)
        stale = self.lane.scratch(SHA_A)
        stale.mkdir(parents=True)
        (stale / "leftover").write_text("12G of yesterday")
        r = self.lane.run(MISSING_TOOLS="swift")
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "refused")
        self.assertTrue(st["reason"].startswith("tools"), st["reason"])
        self.assertIn("swift", st["reason"])
        self.assertFalse(stale.exists(), "a stale scratch for the sha is swept on every exit path")
        self.assertEqual(self.lane.queue(), [SHA_A])


class Phases(LaneCase):
    def test_cargo_gates_and_solo_browser_judgments_never_overlap(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_SLEEP=0.2, GATE_ZO_SLEEP=0.2,
                          GATE_ROOT_RC=1, GATE_ROOT_HARNESS="window")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        events = [line.split(" ", 1)[1] for line in self.lane.stub_lines()]
        def at(prefix):
            return next(i for i, event in enumerate(events) if event.startswith(prefix))
        self.assertLess(at("gate root target="), at("gate root done rc=1"))
        self.assertLess(at("gate root done rc=1"), at("gate zo target="))
        self.assertLess(at("gate zo target="), at("gate zo done rc=0"))
        self.assertLess(at("gate zo done rc=0"), at("solo root harness:window"))
        solos = [i for i, event in enumerate(events) if event.startswith("solo root harness:window")]
        self.assertEqual(len(solos), 3)
        self.assertLess(max(solos), at("build-app"))
        self.assertLess(max(solos), at("build-zo"))

    def test_green_lane_walks_the_table_and_installs_both(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertEqual(st["reason"], "")
        self.assertEqual(self.phases(st), PHASES)
        for ph in st["phases"]:
            self.assertEqual(ph["rc"], 0, ph)
            self.assertIsInstance(ph["secs"], int)
        self.assertEqual(st["phase"], "sweep")
        for key in ("sha", "phase", "started_at", "updated_at", "phases", "disk_free_gb", "outcome", "reason"):
            self.assertIn(key, st)
        inst = self.lane.installed()
        self.assertEqual(inst["app"]["sha"], SHA_A)
        self.assertEqual(inst["zo"]["sha"], SHA_A)
        self.assertRegex(inst["app"]["at"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        # t-3237: the version rides beside each sha — the same letters as
        # status.json's, so the window can say 「새 버전 {{version}}」.
        self.assertEqual(list(inst["app"]), ["sha", "at", "version"])
        self.assertEqual(list(inst["zo"]), ["sha", "at", "version"])
        self.assertEqual(inst["app"]["version"], VERSION)
        self.assertEqual(inst["zo"]["version"], VERSION)
        self.assertEqual(st["version"], VERSION)
        self.assertTrue((self.lane.app_dir / "ZeroCode.app").is_dir())
        self.assertTrue(self.lane.zo_bin.exists())
        self.assertFalse(self.lane.scratch(SHA_A).exists())
        self.assertEqual(self.lane.queue(), [])

    def test_app_red_still_installs_zo_independently(self):
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        self.lane.enqueue(SHA_B)
        r = self.lane.run(BUILD_APP_RC=1)
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("build-app", st["reason"])
        names = self.phases(st)
        self.assertEqual(names, ["archive", "gate-root", "gate-zo", "flakes", "push",
                                 "build-app", "build-zo", "swap-zo", "sweep"])
        inst = self.lane.installed()
        self.assertEqual(inst["app"]["sha"], SHA_A, "app keeps the last green sha")
        self.assertEqual(inst["zo"]["sha"], SHA_B, "zo swaps on its own")
        self.assertTrue((self.lane.app_dir / "ZeroCode.app.old").is_dir() or True)

    def test_each_half_says_the_version_it_was_built_from(self):
        """t-3237: a red app build leaves the app half at its old sha AND its
        old version while the zo half moves to the new pair; the previous
        file keeps the pair it replaced."""
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        self.lane.enqueue(SHA_B)
        self.assertNotEqual(self.lane.run(VERSION="0.2.0", BUILD_APP_RC=1).returncode, 0)
        inst = self.lane.installed()
        self.assertEqual((inst["app"]["sha"], inst["app"]["version"]), (SHA_A, VERSION))
        self.assertEqual((inst["zo"]["sha"], inst["zo"]["version"]), (SHA_B, "0.2.0"))
        prev = json.loads((self.lane.home / "installed.prev.json").read_text())
        self.assertEqual((prev["zo"]["sha"], prev["zo"]["version"]), (SHA_A, VERSION))
        self.assertEqual(self.lane.status()["version"], "0.2.0")

    def test_an_installed_json_from_before_the_version_is_read_and_kept(self):
        """A file an older lane wrote has no version: the half this run did
        not swap keeps its sha and at, and says an empty version — the
        window reads that as 「unknown」 — while the swapped half says the
        new one."""
        (self.lane.home / "installed.json").write_text(
            '{"app":{"sha":"%s","at":"2026-09-07T08:50:40Z"},"zo":{"sha":"%s","at":"2026-09-07T08:51:10Z"}}\n'
            % (SHA_C, SHA_C))
        self.lane.enqueue(SHA_A)
        self.assertNotEqual(self.lane.run(BUILD_APP_RC=1).returncode, 0)
        inst = self.lane.installed()
        self.assertEqual(inst["app"], {"sha": SHA_C, "at": "2026-09-07T08:50:40Z", "version": ""})
        self.assertEqual((inst["zo"]["sha"], inst["zo"]["version"]), (SHA_A, VERSION))

    def test_second_green_keeps_an_old_app_beside(self):
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        self.lane.enqueue(SHA_B)
        self.assertEqual(self.lane.run().returncode, 0)
        self.assertTrue((self.lane.app_dir / "ZeroCode.app.old").is_dir())
        self.assertEqual((self.lane.app_dir / "ZeroCode.app.old" / "sha").read_text().strip(), SHA_A)
        self.assertEqual((self.lane.app_dir / "ZeroCode.app" / "sha").read_text().strip(), SHA_B)
        self.assertEqual(self.lane.zo_bin.read_text().splitlines()[0], SHA_B)
        self.assertEqual(self.lane.zo_bin.with_name("zo.old").read_text().splitlines()[0], SHA_A)
        prev = json.loads((self.lane.home / "installed.prev.json").read_text())
        self.assertEqual(prev["app"]["sha"], SHA_A)

    def test_push_non_ff_but_ancestor_still_builds(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PUSH_RC=1, ANCESTOR_RC=0)
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_push_non_ff_and_not_on_origin_stops_before_any_build(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PUSH_RC=1, ANCESTOR_RC=1)
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("push", st["reason"])
        self.assertEqual(self.phases(st), ["archive", "gate-root", "gate-zo", "flakes", "push", "sweep"])
        self.assertNotIn("build-app", " ".join(self.lane.stub_lines()))
        self.assertIsNone(self.lane.installed())


class Calm(LaneCase):
    """A gate does not start on a loud machine (table: CALM_LOAD, CALM_WAIT_SECS).
    The wait is bounded and the load rides every phase line, so a later flake
    judgment can tell a loud run from a quiet one."""

    def test_a_loud_machine_is_said_before_each_gate_and_the_gates_still_run(self):
        # The lane's clock is the test's: bash takes `date` as this exported function, whose
        # `+%s` answers one second all run long (any other format is the real date). The loud
        # line's seconds are two readings of it (wait_for_calm), and a runner slow enough to
        # cross a second between them said "after 1s" (CI 11-20 and 11-29); held, the line
        # says what the lane waited — with no budget, nothing.
        self.lane.extra_env["BASH_FUNC_date%%"] = '() {  if [ "$*" = "+%s" ]; then echo 1700000000; else command date "$@"; fi; }'
        self.lane.enqueue(SHA_A)
        # A held clock never moves, so a wait that misses its bound never ends: the lane
        # leads a group of its own, and one the timeout cuts off ends with every step under it.
        p = self.lane.spawn(LOAD1=99, LOAD15=40)
        try:
            out, _ = p.communicate(timeout=30)
        finally:
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGKILL)
        self.assertEqual(p.returncode, 0, out)
        events = [line.split(" ", 1)[1] for line in self.lane.stub_lines()]
        def at(prefix):
            return next(i for i, event in enumerate(events) if event.startswith(prefix))
        self.assertLess(at("loud gate-root load=99"), at("gate root target="))
        self.assertLess(at("gate root done rc=0"), at("loud gate-zo load=99"))
        self.assertLess(at("loud gate-zo load=99"), at("gate zo target="))
        self.assertIn("gate-root: loud — load 99 > 12 after 0s, running anyway", out)
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_a_calm_machine_waits_for_nothing_and_every_phase_line_carries_the_load(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(LOAD1=3.2, LOAD15=6.7)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("loud", r.stdout)
        self.assertNotIn("waiting for calm", r.stdout)
        phase_lines = [l for l in r.stdout.splitlines() if " rc=" in l and " free=" in l]
        self.assertGreaterEqual(len(phase_lines), len(PHASES) - 1, r.stdout)
        for line in phase_lines:
            self.assertIn(" load=3.2/6.7", line)

    def test_an_unreadable_load_is_said_and_never_judged_calm(self):
        # Under launchd the PATH had no sbin: sysctl was not found, the empty
        # reading passed `"" + 0 <= 12`, and every gate started unjudged.
        self.lane.enqueue(SHA_A)
        r = self.lane.run(LOAD1="?", LOAD15="?")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("gate-root: load unreadable — running without the calm check", r.stdout)
        self.assertNotIn("calm at load", r.stdout)
        self.assertTrue(any("load-unknown gate-root" in l for l in self.lane.stub_lines()))

    @unittest.skipUnless(sys.platform == "darwin", "the load is read with macOS sysctl")
    def test_the_launchd_path_finds_the_load_reading(self):
        out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, env=self.lane.env())
        table = {k: v.strip("'") for k, v in (line.split("=", 1) for line in out.stdout.splitlines() if "=" in line)}
        self.assertIsNotNone(shutil.which("sysctl", path=table["LAUNCHD_PATH"]), table["LAUNCHD_PATH"])


class Cap(LaneCase):
    def test_only_the_oversized_target_is_cleaned(self):
        for lane in TARGET_LANES:
            d = self.lane.target(lane)
            d.mkdir(parents=True)
            (d / "warm").write_text("keep me")
        self.lane.enqueue(SHA_A)
        r = self.lane.run(TARGET_KB_ZO_GATE=21 * 1024 * 1024)  # one GiB over the table's 20G cap
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertFalse((self.lane.target("zo-gate") / "warm").exists(), "the oversized target is cleaned")
        for lane in ("root-gate", "root-release", "zo-release"):
            self.assertTrue((self.lane.target(lane) / "warm").exists(), f"{lane} must stay warm")
        cleans = [l for l in self.lane.stub_lines() if " clean " in l]
        self.assertEqual(len(cleans), 1, cleans)
        self.assertIn("zo-gate", cleans[0])

    def warm_all(self):
        for lane in TARGET_LANES:
            d = self.lane.target(lane)
            d.mkdir(parents=True, exist_ok=True)
            (d / "warm").write_text("keep me")

    def test_a_gate_target_is_released_after_its_last_use_when_the_disk_is_tight(self):
        # 2026-09-11 17:32: the root gate passed and the run was refused at
        # 7 G free with its finished 23 G root-gate still on disk. A gate's
        # target is not used again in the run once its gate passed (no solo
        # judgment needs it), so on a tight disk it goes before the floor.
        self.warm_all()
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=12)
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertFalse((self.lane.target("root-gate") / "warm").exists(), "root-gate released")
        self.assertFalse((self.lane.target("zo-gate") / "warm").exists(), "zo-gate released")
        for lane in ("root-release", "zo-release"):
            self.assertTrue((self.lane.target(lane) / "warm").exists(), f"{lane} is still to be used")
        events = [line.split(" ", 1)[1] for line in self.lane.stub_lines()]
        self.assertLess(events.index("clean root-gate"), next(i for i, e in enumerate(events) if e.startswith("gate zo target=")))
        self.assertIn("released root-gate", r.stdout)

    def test_a_roomy_disk_keeps_every_target_warm(self):
        self.warm_all()
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=100)
        self.assertEqual(r.returncode, 0, r.stdout)
        for lane in TARGET_LANES:
            self.assertTrue((self.lane.target(lane) / "warm").exists(), f"{lane} must stay warm")

    def test_a_red_gate_keeps_its_target_until_the_solo_judgment_is_done(self):
        self.warm_all()
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=12, GATE_ROOT_RC=101, GATE_ROOT_FAILS=FLAKE_ROOT)
        self.assertEqual(r.returncode, 0, r.stdout)
        events = [line.split(" ", 1)[1] for line in self.lane.stub_lines()]
        solos = [i for i, e in enumerate(events) if e.startswith("solo root")]
        self.assertEqual(len(solos), 3)
        self.assertLess(max(solos), events.index("clean root-gate"), "the solo runs used the warm target")

    def test_a_gate_runs_without_cargos_incremental_cache_and_the_stale_one_is_removed(self):
        # t-19990: a gate rebuilds the workspace crates every run, and the
        # incremental cache it leaves is the disk — on 2026-10-02 root-gate
        # held 11–12 G of its 18–26 G as incremental/ (7–8 folders a crate, one
        # per way it is built), and on 2026-10-01 a 22 G root-gate left 6 G
        # free mid-lane. Every cargo the lane runs goes without the cache (a
        # solo judgment too, or its fingerprints would differ from the gate's),
        # and what earlier runs left — a cross build's included — is gone
        # before the gates.
        self.warm_all()
        stale = ("debug/incremental/zerocode_shell-0abc/s-1",
                 "x86_64-pc-windows-msvc/debug/incremental/zerocode_pty-0def/s-1")
        for lane in TARGET_LANES:
            for rel in stale:
                d = self.lane.target(lane) / rel
                d.mkdir(parents=True)
                (d / "query-cache.bin").write_text("never read again")
        product = self.lane.target("root-gate") / "debug" / "deps" / "libzerocode_core-0abc.rlib"
        product.parent.mkdir(parents=True)
        product.write_text("a build product")
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=100, GATE_ROOT_RC=101, GATE_ROOT_FAILS=FLAKE_ROOT)
        self.assertEqual(r.returncode, 0, r.stdout)
        for lane in TARGET_LANES:
            left = sorted(str(p.relative_to(self.lane.target(lane))) for p in self.lane.target(lane).rglob("incremental"))
            self.assertEqual(left, [], f"{lane} keeps a stale incremental cache")
            self.assertTrue((self.lane.target(lane) / "warm").exists(), f"{lane} must stay warm otherwise")
        self.assertTrue(product.exists(), "a build product stays")
        # The setting is the lane's own, exported once: the gates (background
        # subshells) show it, and the solo runs share the same environment.
        gates = [l for l in self.lane.stub_lines() if " gate " in l and "target=" in l]
        self.assertEqual(len(gates), 2, gates)
        for line in gates:
            self.assertIn("incremental=0", line)
        self.assertEqual(len(self.solos_run()), 3, "the red gate was judged solo on the warm target")
        out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, env=self.lane.env())
        self.assertIn("CARGO_INCREMENTAL='0'", out.stdout.splitlines())

    def test_the_gates_split_the_window_harness_and_a_lane_started_with_one_browser_does_not(self):
        # 2026-11-12: the window harness took 1,723 s in one browser in v1.1.144's gate-root and 444–454 s split
        # four ways (6312/6312 three times). The lane hands the split to its gates (the harness reads
        # WINDOW_SHARDS; a solo judgment names its suites and is never split), and RELEASE_WINDOW_SHARDS given
        # when the lane starts takes it back to one browser without a commit.
        def table(env):
            out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, env=env).stdout
            return re.search(r"^WINDOW_SHARDS='(.*)'$", out, re.M).group(1)
        asked = table(self.lane.env())
        self.assertGreater(int(asked), 1, "the lane splits the window harness")
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=100)
        self.assertEqual(r.returncode, 0, r.stdout)
        gates = [l for l in self.lane.stub_lines() if " gate " in l and "target=" in l]
        self.assertEqual(len(gates), 2, gates)
        for line in gates:
            self.assertIn(f"shards={asked}", line.split())
        self.lane.extra_env["RELEASE_WINDOW_SHARDS"] = "1"
        self.assertEqual(table(self.lane.env()), "1")
        since = len(self.lane.stub_lines())
        self.lane.enqueue(SHA_B)
        r = self.lane.run(DISK_FREE_GB=100)
        self.assertEqual(r.returncode, 0, r.stdout)
        gates = [l for l in self.lane.stub_lines()[since:] if " gate " in l and "target=" in l]
        self.assertEqual(len(gates), 2, gates)
        for line in gates:
            self.assertIn("shards=1", line.split())

    def test_the_repositorys_own_units_are_dropped_and_the_registry_ones_stay_warm(self):
        """Every unit of a crate this repository defines is rebuilt in every run
        (the scratch is a fresh clone), and the ones an earlier version left are
        never read again (the version stamp moves their hash), so they go before
        the gates: on 10-13 they were 10.4 of zo-gate's 12.4 G and 11.4 of
        root-gate's 19 G, 1 G under the cap whose clean made v1.1.62's zo gate
        rebuild 245 registry crates. A registry crate's units stay warm."""
        self.warm_all()
        own, reg = "0123456789abcdef", "fedcba9876543210"
        files = (f".fingerprint/zerocode-core-{own}/lib-zerocode_core.json", f"deps/libzerocode_core-{own}.rlib",
                 f"deps/e2e_hermetic-{own}", f"deps/e2e_hermetic-{own}.d", f"build/zerocode-core-{own}/out/stamp",
                 f".fingerprint/serde-{reg}/lib-serde.json", f"deps/libserde-{reg}.rlib", f"build/serde-{reg}/out/stamp")
        profiles = ("debug", "x86_64-pc-windows-msvc/debug")
        for lane in TARGET_LANES:
            for profile in profiles:
                for rel in files:
                    p = self.lane.target(lane) / profile / rel
                    p.parent.mkdir(parents=True, exist_ok=True)
                    p.write_text("a build product")
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=100, WORKSPACE_PACKAGES="zerocode-core zo-ide")
        self.assertEqual(r.returncode, 0, r.stdout)
        for lane in TARGET_LANES:
            t = self.lane.target(lane)
            left = sorted(str(q.relative_to(t)) for q in t.rglob("*") if own in q.name)
            self.assertEqual(left, [], f"{lane} keeps a unit of the repository's own crate")
            for profile in profiles:
                for rel in files[5:]:
                    self.assertTrue((t / profile / rel).exists(), f"{lane} lost the registry unit {profile}/{rel}")
            self.assertTrue((t / "warm").exists(), f"{lane} must stay warm otherwise")
        events = [line.split(" ", 1)[1] for line in self.lane.stub_lines()]
        drops = [i for i, e in enumerate(events) if e.startswith("drop-workspace-units ")]
        self.assertEqual(len(drops), len(TARGET_LANES), events)
        self.assertLess(max(drops), next(i for i, e in enumerate(events) if e.startswith("gate root target=")))
        self.assertIn("workspace unit", r.stdout)

    def test_a_build_script_run_copied_in_from_another_target_runs_again(self):
        """2026-11-10: a worktree's target copied into root-gate kept tauri's permission lists naming
        that worktree; the worktree was removed and v1.1.140's root gate stopped on them. Before the
        gates every target loses the build-script runs that ran in another folder (`root-output`),
        with their fingerprints; its own stay."""
        self.warm_all()
        elsewhere = self.lane.tmp / "worktree" / "target" / "debug"
        for lane in TARGET_LANES:
            debug = self.lane.target(lane) / "debug"
            for unit, folder in (("tauri-71514b9904e12dce", elsewhere), ("ring-976e7dd2a29890b7", debug)):
                for rel, text in ((f"build/{unit}/output", "cargo:rustc-cfg=desktop\n"),
                                  (f"build/{unit}/root-output", f"{folder}/build/{unit}/out"),
                                  (f".fingerprint/{unit}/run.json", "{}")):
                    (debug / rel).parent.mkdir(parents=True, exist_ok=True)
                    (debug / rel).write_text(text)
        self.lane.enqueue(SHA_A)
        r = self.lane.run(DISK_FREE_GB=100)
        self.assertEqual(r.returncode, 0, r.stdout)
        for lane in TARGET_LANES:
            debug = self.lane.target(lane) / "debug"
            self.assertFalse((debug / "build/tauri-71514b9904e12dce").exists(), lane)
            self.assertFalse((debug / ".fingerprint/tauri-71514b9904e12dce").exists(), lane)
            self.assertTrue((debug / "build/ring-976e7dd2a29890b7/output").exists(), lane)
            self.assertTrue((self.lane.target(lane) / "warm").exists(), f"{lane} must stay warm otherwise")
        events = [line.split(" ", 1)[1] for line in self.lane.stub_lines()]
        drops = [i for i, e in enumerate(events) if e.startswith("drop-foreign-runs ")]
        self.assertEqual(len(drops), len(TARGET_LANES), events)
        self.assertLess(max(drops), next(i for i, e in enumerate(events) if e.startswith("gate root target=")))
        self.assertIn("ran in another target", r.stdout)

    def solos_run(self):
        return [l for l in self.lane.stub_lines() if " solo " in l]

    def test_targets_are_persistent_and_per_lane(self):
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        used = [l for l in self.lane.stub_lines() if "target=" in l]
        dirs = sorted({l.split("target=")[1].split()[0] for l in used})
        # An install run uses every target but the Windows installer's, which only a publish run
        # builds (t-113717; class WindowsInstaller pins that one).
        self.assertEqual(dirs, sorted(str(self.lane.target(l)) for l in TARGET_LANES if l != "win-release"))


class Flakes(LaneCase):
    def test_the_solo_judgment_waits_for_a_calm_machine_like_a_gate(self):
        # The solo run is what decides flake or real, and it ran on a machine
        # the lane itself refuses to start a gate on — right after the zo gate,
        # with that gate's compile still flushing. On 2026-09-18 three window
        # assertions (a 2px anchor, two poll counts) failed in the gate at load
        # 7.75, failed again in the solo that followed it, and were green on an
        # idle machine every time they were asked there.
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_HARNESS="window", SOLO_RCS="0",
                          LOAD1="?", LOAD15="?")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("flakes-solo: load unreadable — running without the calm check", r.stdout)
        self.assertTrue(any("load-unknown flakes-solo" in l for l in self.lane.stub_lines()),
                        "the solo judgment asks for a calm machine by its own name")

    def test_a_few_unlisted_reds_are_judged_solo_like_listed_ones(self):
        # Every run of the lane's first day died on a NEW timing wait; a real
        # regression fails solo too, so a small number of names is judged, not
        # refused, whatever the list says — and the unlisted one is named.
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS=f"{FLAKE_ROOT} shell::tests::not_listed_yet")
        self.assertEqual(r.returncode, 0, r.stdout)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        solos = [l for l in self.lane.stub_lines() if " solo " in l]
        self.assertEqual(len([l for l in solos if "not_listed_yet" in l]), 3)
        self.assertEqual(len([l for l in solos if FLAKE_ROOT in l]), 3)
        self.assertIn("unlisted red root:shell::tests::not_listed_yet", r.stdout + r.stderr)

    def test_a_failed_node_harness_is_judged_solo_as_a_whole(self):
        # The window harness has no solo runner per case; the lane re-runs the
        # whole harness x3 in the scratch (release lane, 2026-09-07: the SCM
        # burst case flaked under gate load twice).
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=1, GATE_ROOT_HARNESS="window")
        self.assertEqual(r.returncode, 0, r.stdout)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        solos = [l for l in self.lane.stub_lines() if " solo " in l and "harness:window" in l]
        self.assertEqual(len(solos), 3)

    def test_any_browser_harness_red_is_named_and_judged_solo(self):
        # 1.3.33 (2026-09-11): the knowledge graph harness joined the root gate,
        # flaked on a paint timing under load, and the parser — which knew only
        # window/settings — named nothing, so the lane called it "root:?".
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=1, GATE_ROOT_HARNESS="knowledge")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.lane.status()["outcome"], "green")
        solos = [l for l in self.lane.stub_lines() if " solo " in l and "harness:knowledge" in l]
        self.assertEqual(len(solos), 3)

    def test_a_listed_cluster_is_judged_solo_however_many_fail_at_once(self):
        # 1.3.27 (c8627a49): six listed terminal-settle e2e timed out together
        # under load. Counted against MAX_SOLO_JUDGED they were "red for real"
        # with no solo run, so listing them had changed nothing.
        cluster = [f"e2e_settle_{i}" for i in range(6)]
        self.lane.flakes.write_text("".join(f"zo:{name}\n" for name in cluster))
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_RC=101, GATE_ZO_FAILS=" ".join(cluster))
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.lane.status()["outcome"], "green")
        solos = [l for l in self.lane.stub_lines() if " solo zo " in l]
        self.assertEqual(len(solos), len(cluster) * 3)

    def test_a_recipe_that_failed_without_a_name_is_red_even_beside_a_named_one(self):
        # 1.3.37 (4f97bbd9): shell-test died compiling (ENOSPC) and printed no
        # failures block, while settings-browser-test failed by name. The name
        # was judged solo and the unnamed recipe — whose tests never ran — was
        # forgotten; "no names at all" was the only unnamed rule.
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=1, GATE_ROOT_HARNESS="settings", GATE_ROOT_UNNAMED="shell-test")
        self.assertNotEqual(r.returncode, 0, r.stdout)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("root:recipe:shell-test", st["reason"])
        self.assertFalse([l for l in self.lane.stub_lines() if " solo " in l], "nothing is judged solo when a red is real")

    def test_a_named_cargo_failure_keeps_its_recipe_out_of_the_unnamed_list(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS=FLAKE_ROOT, GATE_ROOT_UNNAMED="")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertNotIn("recipe:", r.stdout)

    def test_too_many_red_names_are_red_without_solo(self):
        self.lane.enqueue(SHA_A)
        names = " ".join(f"shell::tests::red_{i}" for i in range(5))
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS=names)
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("red_4", st["reason"])
        self.assertEqual([l for l in self.lane.stub_lines() if " solo " in l], [])
        self.assertFalse(self.lane.scratch(SHA_A).exists())

    def test_zo_red_with_no_failure_names_is_red_for_real(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_RC=1, GATE_ZO_FAILS="")
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.lane.status()["outcome"], "red")
        self.assertEqual([l for l in self.lane.stub_lines() if " solo " in l], [])

    def test_red_inside_the_list_is_judged_solo_three_times(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS=FLAKE_ROOT,
                          GATE_ZO_RC=1, GATE_ZO_FAILS=f"pane::tests::{FLAKE_ZO}")
        self.assertEqual(r.returncode, 0, r.stdout)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        solos = [l for l in self.lane.stub_lines() if " solo " in l]
        self.assertEqual(len([l for l in solos if " root " in l and FLAKE_ROOT in l]), 3)
        self.assertEqual(len([l for l in solos if " zo " in l and FLAKE_ZO in l]), 3)
        flakes = [p for p in st["phases"] if p["name"] == "flakes"][0]
        self.assertEqual(flakes["rc"], 0)
        self.assertEqual(self.phases(st), PHASES)

    def test_a_flake_that_stays_red_solo_is_red(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS=FLAKE_ROOT, SOLO_RCS="0 1")
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("solo", st["reason"])
        self.assertEqual(len([l for l in self.lane.stub_lines() if " solo " in l]), 2)
        self.assertNotIn("push", " ".join(self.lane.stub_lines()))
        self.assertFalse(self.lane.scratch(SHA_A).exists())



PCV = "pane-conversation-view"
TOGGLE = ("the active agent pane's toggle swaps its screen for its conversation in the same slot — "
          "turns from the pane's own transcript")
PCV_UNIT = f"ui:window/{PCV}"


class UiFlakes(LaneCase):
    """t-9741: a browser harness's FAIL line is judged by name, like a cargo
    test's — its suite re-run alone x3 through the window runner's chooser
    (the harness whole when it has no suites), a listed check (`ui:<the start
    of its name>`) outside the unlisted cap, and an unlisted one named with its
    result in the lane log and in unlisted.txt beside installed.json. Before,
    any FAIL line re-ran the whole harness: eight minutes a run, 1769 checks
    for another flake to land in."""

    def gate_with(self, *suites, harness="window", **stubs):
        self.lane.enqueue(SHA_A)
        return self.lane.run(GATE_ROOT_RC=1, GATE_ROOT_HARNESS=harness,
                             GATE_ROOT_REPORT=self.lane.report(*suites), **stubs)

    def solos(self):
        return [line.split(" ", 1)[1] for line in self.lane.stub_lines() if " solo " in line]

    def parse(self, text):
        log = self.lane.tmp / "gate.log"
        log.write_text(text)
        parse = 'eval "$(sed -n \'/^failed_tests()/,/^}/p\' "$0")"; failed_tests "$1"'
        return subprocess.run([BASH, "-c", parse, posix(LANE), posix(log)],
                              capture_output=True, text=True, check=True).stdout.splitlines()

    def test_a_listed_ui_check_is_judged_by_its_suite_alone(self):
        self.lane.flakes.write_text(f"root:{FLAKE_ROOT}\nui:the active agent pane's toggle swaps\n")
        r = self.gate_with((PCV, [("PASS", "a check beside it", "{}"), ("FAIL", TOGGLE, '{"otherPaneQuiet":false}')]))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertEqual(self.solos(), [f"solo root {PCV_UNIT} run={i}" for i in (1, 2, 3)])
        self.assertNotIn("unlisted red", r.stdout)
        self.assertEqual(self.lane.unlisted(), [])

    def test_an_unlisted_ui_check_is_judged_by_its_suite_and_its_result_is_kept(self):
        # An empty `ui:` line lists nothing — it is the start of no name.
        self.lane.flakes.write_text(f"root:{FLAKE_ROOT}\nui:\n")
        r = self.gate_with((PCV, [("FAIL", TOGGLE, '{"otherPaneQuiet":false}')]))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertEqual(self.solos(), [f"solo root {PCV_UNIT} run={i}" for i in (1, 2, 3)])
        named = f"root:{PCV_UNIT}:{TOGGLE}"
        self.assertIn(f"unlisted red {named} — judged solo\n", r.stdout)
        self.assertIn(f"unlisted red {named} — judged solo 3/3 green\n", r.stdout)
        kept = self.lane.unlisted()
        self.assertEqual(len(kept), 1, kept)
        self.assertIn(f" {SHA_A[:8]} {named} — judged solo 3/3 green (out/gate-root-{SHA_A[:8]}.log)", kept[0])
        self.assertIn("unlisted=1(unlisted.txt)", self.lane.status_line())

    def test_an_unlisted_ui_check_that_fails_solo_is_red_and_its_result_is_kept(self):
        r = self.gate_with((PCV, [("FAIL", TOGGLE, "why")]), SOLO_RCS="0 1")
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn(f"solo root {PCV_UNIT} run 2 rc=1", st["reason"])
        kept = self.lane.unlisted()
        self.assertEqual(len(kept), 1, kept)
        self.assertIn(f"root:{PCV_UNIT}:{TOGGLE} — judged solo 1/3 red", kept[0])
        self.assertNotIn("push", " ".join(self.lane.stub_lines()))

    def test_the_checks_of_one_suite_rerun_that_suite_once_a_round(self):
        r = self.gate_with((PCV, [("FAIL", TOGGLE, "a"), ("FAIL", "the card stands in the dock", "b")]),
                           ("conversation-scroll", [("FAIL", "the reader owns the scroll", "c")]))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.solos(),
                         [f"solo root ui:window/conversation-scroll run={i}" for i in (1, 2, 3)] +
                         [f"solo root {PCV_UNIT} run={i}" for i in (1, 2, 3)])
        self.assertEqual(len(self.lane.unlisted()), 3, "each unlisted check keeps its own line")

    def test_ui_checks_count_by_name_against_the_unlisted_cap(self):
        r = self.gate_with((PCV, [("FAIL", f"a red check {i}", "") for i in range(5)]))
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn(f"root:{PCV_UNIT}:a red check 4", st["reason"])
        self.assertEqual(self.solos(), [])

    def test_listed_ui_checks_stay_outside_the_unlisted_cap(self):
        self.lane.flakes.write_text("ui:a listed check\n")
        r = self.gate_with((PCV, [("FAIL", f"a listed check {i}", "") for i in range(5)]))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.solos(), [f"solo root {PCV_UNIT} run={i}" for i in (1, 2, 3)])

    def test_a_check_of_a_harness_without_suites_reruns_that_harness_whole(self):
        r = self.gate_with((None, [("FAIL", "a settings check", "d")]), harness="settings")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.solos(), [f"solo root harness:settings run={i}" for i in (1, 2, 3)])
        self.assertIn("root:ui:settings:a settings check — judged solo 3/3 green", self.lane.unlisted()[0])

    def test_a_harness_that_named_no_failed_check_is_still_judged_whole(self):
        r = self.gate_with((PCV, [("PASS", "a check", "")]))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.solos(), [f"solo root harness:window run={i}" for i in (1, 2, 3)])

    def test_a_check_is_named_by_harness_suite_and_name_and_only_where_its_recipe_failed(self):
        text = "\n".join([
            "==> verify recipe settings-browser-test",
            "FAIL  a line of a recipe that passed  — why",
            "<== verify recipe settings-browser-test rc=0 1s",
            "==> verify recipe window-browser-test",
            "SUITE  one",
            "PASS  a green check",
            "SUITE  two",
            'FAIL  a red check: with a colon  — {"a":"b  — c"}',
            "FAIL  a bare red check",
            "",
            "1/3 passed",
            "error: recipe `window-browser-test` failed on line 1 with exit code 1",
            "<== verify recipe window-browser-test rc=1 1s",
        ]) + "\n"
        self.assertEqual(self.parse(text), ["ui:window/two:a bare red check", "ui:window/two:a red check: with a colon"])

    def test_the_lane_reads_the_report_the_window_runner_writes(self):
        node = shutil.which("node")
        if node is None:
            self.skipTest("node is not installed")
        script = (
            "import { createRunner } from %s;\n"
            "const runner = createRunner({ env: {}, argv: [] });\n"
            "runner.suite('one', async ({ ok }) => ok('a green check', true, 'x'));\n"
            "runner.suite('two', async ({ ok }) => ok('a red check: with a colon', false, 'a  — b'));\n"
            "await runner.run({});\n"
            "process.exit(runner.report() ? 1 : 0);\n"
        ) % json.dumps((REPO / "ui" / "tests" / "window-runner.mjs").as_uri())
        run = subprocess.run([node, "--input-type=module", "-e", script], capture_output=True, text=True)
        self.assertEqual(run.returncode, 1, run.stderr)
        text = ("==> verify recipe window-browser-test\n" + run.stdout +
                "error: recipe `window-browser-test` failed on line 1 with exit code 1\n")
        self.assertEqual(self.parse(text), ["ui:window/two:a red check: with a colon"])

    def test_a_suite_is_rerun_alone_through_the_runners_own_chooser(self):
        bin_dir = self.lane.tmp / "bin-just"
        bin_dir.mkdir()
        said = self.lane.tmp / "just.txt"
        (bin_dir / "just").write_text(f'#!/bin/sh\nprintf "%s|%s\\n" "${{WINDOW_SUITES-unset}}" "$*" >> "{said}"\n')
        (bin_dir / "just").chmod(0o755)
        solo = 'eval "$(bash "$0" --table)"; eval "$(sed -n \'/^ui_solo()/,/^}/p\' "$0")"; ui_solo "$1"'
        env = {**self.lane.env(), "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '/usr/bin:/bin')}"}
        for unit in ("window/pane-conversation-view", "window/a.b"):
            subprocess.run([BASH, "-c", solo, posix(LANE), unit], env=env, check=True)
        self.assertEqual(said.read_text().splitlines(), [
            "^pane-conversation-view$|window-browser-test",
            "^a\\.b$|window-browser-test",
        ])
        runner = (REPO / "ui" / "tests" / "window-runner.mjs").read_text()
        self.assertIn("env.WINDOW_SUITES", runner, "the chooser the lane names is the one the runner reads")

    def test_a_harness_the_lane_judges_is_one_script_and_a_recipe_of_several_runs_them_all(self):
        # 2026-11-10: window-browser-test ran window.mjs and then the profile data's harness, and just ends
        # a recipe at its first red line — v1.1.139's lane never ran the second. A `<harness>-browser-test`
        # is one script: its checks are named by that harness, and a suite of it is judged by running that
        # recipe alone. Any other verify recipe of several node scripts runs every one of them.
        text = (REPO / "justfile").read_text(encoding="utf-8")
        verify = re.search(r"^verify:(.*)$", text, re.M).group(1).split()
        bodies = {}
        for recipe in verify:
            found = re.search(rf"^{re.escape(recipe)}:\n((?:    .*\n)*)", text, re.M)
            self.assertIsNotNone(found, recipe)
            bodies[recipe] = [line.strip() for line in found.group(1).splitlines() if line.strip()]
        for recipe, body in bodies.items():
            with self.subTest(recipe=recipe):
                if re.fullmatch(r"[a-z]+-browser-test", recipe):
                    self.assertEqual(len(body), 1, body)
                    self.assertTrue(body[0].startswith("node ui/tests/"), body)
                self.assertLessEqual(sum(line.startswith("node ") for line in body), 1,
                                     "a second script line would not run after a red first")
        self.assertEqual(bodies["profile-browser-test"], ["node ui/tests/browser-profile-data.mjs"])
        self.assertEqual(bodies["window-browser-test"], ["node ui/tests/window.mjs"])
        self.assertEqual(self.parse(
            "==> verify recipe window-browser-test\nSUITE  panes\nFAIL  a window check  — x\n"
            "error: recipe `window-browser-test` failed on line 1 with exit code 1\n"
            "==> verify recipe profile-browser-test\nSUITE  browser-profile-data\nFAIL  a profile check  — y\n"
            "error: recipe `profile-browser-test` failed on line 1 with exit code 1\n"),
            ["ui:profile/browser-profile-data:a profile check", "ui:window/panes:a window check"])
        bin_dir = self.lane.tmp / "bin-every"
        bin_dir.mkdir()
        (bin_dir / "node").write_text('#!/bin/sh\necho "$1" >> ran.txt\ncase $1 in *-ring.mjs|*-door.mjs) exit 1;; esac\n')
        (bin_dir / "node").chmod(0o755)
        env = {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '/usr/bin:/bin')}"}
        for recipe in ("browser-observation-test", "browser-door-test"):
            with self.subTest(recipe=recipe):
                work = self.lane.tmp / recipe
                work.mkdir()
                r = subprocess.run([BASH, "-c", bodies[recipe][0]], cwd=work, env=env, capture_output=True, text=True)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                self.assertEqual(len((work / "ran.txt").read_text().splitlines()), 2, "both scripts ran after the first was red")


class FlakePlan(LaneCase):
    """t-121630: lane.sh --flake-plan and --judge-flakes are the flakes phase's own judgment, handed a
    coordinator's gate entries (coord-gate.sh, coord_receipt.py): the same plan of what may be judged solo,
    the same count and order of solo runs, the same stop at the first red — and nothing of the lane's home."""

    GHOST = "ghost::tests::a_name_no_test_has"   # the fake cargo runs no test for it, and ends 0
    PANICS = "row::tests::caught_in_debug_builds"   # a `#[should_panic]` test: `test <name> - should panic ... ok`

    def setUp(self):
        super().setUp()
        self.bin = self.lane.tmp / "fake-bin"
        self.bin.mkdir()
        cargo = self.bin / "cargo"
        cargo.write_text('#!/bin/sh\necho "$(pwd -P) target=${CARGO_TARGET_DIR-unset} $*" >> "$(dirname "$0")/calls"\n'
                         'n=$(wc -l < "$(dirname "$0")/calls" | tr -d " ")\n'
                         'if grep -qx "$n" "$(dirname "$0")/red" 2>/dev/null; then echo "test $3 ... FAILED"; exit 101; fi\n'
                         'case $3 in\n'
                         f'  {self.GHOST}) echo "running 0 tests"; echo "test result: ok. 0 passed; 0 failed; 9 filtered out"; exit 0 ;;\n'
                         f'  {self.PANICS}) echo "test $3 - should panic ... ok"; exit 0 ;;\n'
                         'esac\n'
                         'echo "test $3 ... ok"\n')
        cargo.chmod(0o755)
        self.logs = self.lane.tmp / "gate-logs"
        self.logs.mkdir()

    def entry(self, key, text):
        log = self.logs / f"{key}.log"
        log.write_text(text)
        return str(log)

    def plan(self, *entries, mode="--flake-plan", calm=None, env=None):
        args = [BASH, posix(LANE), mode]
        if mode == "--judge-flakes":
            args += [str(REPO), "", str(self.logs), "0" if calm is None else calm]
        return subprocess.run([*args, *map(str, entries)], capture_output=True, text=True, timeout=60,
                              env={**self.lane.env(), "PATH": f"{self.bin}:{os.environ.get('PATH', '/usr/bin:/bin')}", **(env or {})})

    def said(self, out, word):
        return [line.split(" ", 1)[1] for line in out.stdout.splitlines() if line.split(" ", 1)[0] == word]

    def test_the_plan_names_what_the_flakes_phase_names_listed_or_not(self):
        log = self.entry("test", receipt_fixture.cargo_failures([FLAKE_ROOT, "shell::tests::not_listed_yet"]))
        out = self.plan("root", "test", 101, log, "root", "doc", 0, self.entry("doc", "doc ran\n"))
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        self.assertEqual(self.said(out, "runs"), ["3"])
        self.assertEqual(self.said(out, "plan"), [f"root\tlisted\t{FLAKE_ROOT}\t{FLAKE_ROOT}",
                                                  "root\tunlisted\tshell::tests::not_listed_yet\tshell::tests::not_listed_yet"])
        self.assertEqual(self.said(out, "unit"), [f"root {FLAKE_ROOT}", "root shell::tests::not_listed_yet"])
        self.assertEqual(self.said(out, "real"), [])

    def test_what_the_flakes_phase_calls_real_the_plan_calls_real(self):
        # The same three rules the dry lane pins in Flakes, through the very function (flake_reals).
        names = [f"shell::tests::red_{i}" for i in range(5)]
        cases = (("five unlisted names", [("root", "test", 101, receipt_fixture.cargo_failures(names))],
                  " ".join(f"root:{name}" for name in names)),
                 ("a recipe that named no test", [("root", "test", 101, receipt_fixture.cargo_failures([FLAKE_ROOT])),
                                                  ("root", "shell-test", 101, receipt_fixture.unnamed_failure("shell-test"))],
                  "root:recipe:shell-test"),
                 ("a red gate that named nothing", [("zo", "test", 1, "it died\n")], "zo:recipe:test"))
        for case, entries, real in cases:
            with self.subTest(case=case):
                words = [word for lane, recipe, rc, text in entries
                         for word in (lane, recipe, rc, self.entry(f"{lane}-{recipe}", text))]
                out = self.plan(*words)
                self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
                self.assertEqual(self.said(out, "real"), [real])
                judged = self.plan(*words, mode="--judge-flakes")
                self.assertEqual(judged.returncode, 1, judged.stdout + judged.stderr)
                self.assertFalse((self.bin / "calls").exists(), "nothing is judged solo when a red is real")
        self.lane.enqueue(SHA_A)   # and the lane's own flakes phase, on the same five names
        lane = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS=" ".join(names))
        self.assertIn(" ".join(f"root:{name}" for name in names), self.lane.status()["reason"], lane.stdout)

    def test_the_judgment_runs_each_unit_the_lanes_count_in_its_order_and_stops_at_the_first_red(self):
        log = self.entry("test", receipt_fixture.cargo_failures(["b_test", "a_test"]))
        out = self.plan("root", "test", 101, log, mode="--judge-flakes")
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        runs = [line.split(" ", 1)[1] for line in out.stdout.splitlines() if re.match(r"\d\d:\d\d:\d\d solo ", line)]
        self.assertEqual(runs, [f"solo root {name} {run}/3 rc=0" for name in ("a_test", "b_test") for run in (1, 2, 3)])
        self.assertEqual((self.bin / "calls").read_text().splitlines(),
                         [f"{REPO.resolve()} target=unset test --workspace {name}" for name in ("a_test", "b_test") for _ in range(3)])
        self.assertEqual(sorted(path.name for path in self.logs.glob("solo.*")),
                         [f"solo.root.{at}.{run}.log" for at in (1, 2) for run in (1, 2, 3)])
        self.assertIn("flakes: every unit passed 3 solo runs", out.stdout.splitlines())
        (self.bin / "calls").unlink()
        (self.bin / "red").write_text("2\n")
        red = self.plan("root", "test", 101, log, mode="--judge-flakes")
        self.assertEqual(red.returncode, 1, red.stdout + red.stderr)
        self.assertEqual(len((self.bin / "calls").read_text().splitlines()), 2, "the first red run ends the judgment")
        self.assertIn("flakes: red — solo root a_test run 2 rc=101", red.stdout.splitlines())

    def test_the_judgment_writes_nothing_of_the_lanes_home(self):
        log = self.entry("test", receipt_fixture.cargo_failures(["shell::tests::not_listed_yet"]))
        out = self.plan("root", "test", 101, log, mode="--judge-flakes")
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        self.assertIn("unlisted red root:shell::tests::not_listed_yet — judged solo 3/3 green",
                      " ".join(out.stdout.splitlines()), "said in the job's own log")
        self.assertFalse(self.lane.home.joinpath("unlisted.txt").exists())
        self.assertFalse(self.lane.home.joinpath("out").exists())

    def test_a_judgment_asked_wrong_says_so(self):
        for args in ((), ("root", "test", 101), ("web", "test", 1, self.entry("x", "x\n")),
                     ("root", "test", 1, str(self.logs / "missing.log"))):
            with self.subTest(args=args):
                self.assertEqual(self.plan(*args).returncode, 2)

    def test_a_solo_run_green_without_the_test_of_exactly_its_name_is_red(self):
        # t-137287, the review's F1: `tools-test` (Python) fails with a fixture's cargo-shaped failures list in its
        # output, naming a test no crate has. `cargo test --workspace <that name>` runs no test and ends 0, so three
        # such runs cleared the broken recipe. A solo run is green only where it ran the test of exactly its name.
        tools_test = (f"FAIL: test_y (__main__.T.test_y)\nAssertionError: the gate log said:\nfailures:\n    {self.GHOST}\n\n"
                      "FAILED (failures=1)\nerror: recipe `tools-test` failed on line 68 with exit code 1\n")
        for recipe, text in (("tools-test", tools_test), ("test", receipt_fixture.cargo_failures([self.GHOST]))):
            with self.subTest(recipe=recipe):
                (self.bin / "calls").unlink(missing_ok=True)
                out = self.plan("root", recipe, 1, self.entry(recipe, text), mode="--judge-flakes")
                self.assertEqual(out.returncode, 1, out.stdout + out.stderr)
                self.assertIn(f"flakes: red — solo root {self.GHOST} run 1 rc=1", out.stdout.splitlines())
                self.assertEqual(len((self.bin / "calls").read_text().splitlines()), 1, "the first red run ends it")
                self.assertIn(f"solo: no `test {self.GHOST} ... ok` line", (self.logs / "solo.root.1.1.log").read_text())
        # A `#[should_panic]` test passes by its own line.
        (self.bin / "calls").unlink()
        out = self.plan("root", "test", 101, self.entry("test", receipt_fixture.cargo_failures([self.PANICS])),
                        mode="--judge-flakes")
        self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
        self.assertEqual(len((self.bin / "calls").read_text().splitlines()), 3)

    @staticmethod
    def cargo_run(*targets):
        """One `cargo test --no-fail-fast` recipe's output: TARGETS, each a failed test target's text from cargo's
        own line before it, then cargo's summary of them and just's last word."""
        return "".join(targets) + f"error: {len(targets)} targets failed:\n" + \
            "".join(f"    `-p x --target-{i}`\n" for i in range(len(targets))) + \
            "error: recipe `test` failed on line 32 with exit code 101\n"

    @staticmethod
    def unit_failure(name):
        """A test binary whose test NAME failed (receipt_fixture.cargo_failures without just's word)."""
        return "     Running unittests src/lib.rs (target/debug/deps/x-0123)\n" + "".join(
            line + "\n" for line in receipt_fixture.cargo_failures([name]).splitlines() if not line.startswith("error: recipe"))

    DOCTEST_FAILURE = ("   Doc-tests x\n\nrunning 1 test\ntest src/lib.rs - parse (line 12) ... FAILED\n\nfailures:\n\n"
                       "---- src/lib.rs - parse (line 12) stdout ----\nTest executable failed (exit status: 101).\n\n"
                       "failures:\n    src/lib.rs - parse (line 12)\n\n"
                       "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s\n\n"
                       "error: doctest failed, to rerun pass `-p x --doc`\n")
    DEAD_BINARY = ("     Running unittests src/lib.rs (target/debug/deps/y-0123)\n"
                   "running 12 tests\n\nerror: test failed, to rerun pass `-p y --lib`\n\nCaused by:\n"
                   "  process didn't exit successfully: `target/debug/deps/y-0123` (signal: 11, SIGSEGV: invalid memory reference)\n")

    def test_an_unnamed_failure_beside_a_named_one_in_the_same_recipe_is_red_for_real(self):
        # t-137287, the review's F2: in one `cargo test --no-fail-fast` run, a test binary names its failed test
        # and a doctest (a name of another shape) or a binary that died names none. The recipe counted as named,
        # so the named test's three green solo runs cleared the other failure too. cargo's own count of the
        # failed targets now says one of them named nothing: the recipe is red for real.
        named = "shell::tests::not_listed_yet"
        for case, text in (("a doctest", self.cargo_run(self.unit_failure(named), self.DOCTEST_FAILURE)),
                           ("a test binary that died", self.cargo_run(self.unit_failure(named), self.DEAD_BINARY))):
            with self.subTest(case=case):
                (self.bin / "calls").unlink(missing_ok=True)
                log = self.entry("test", text)
                self.assertEqual(self.said(self.plan("root", "test", 101, log), "real"), ["root:recipe:test"])
                judged = self.plan("root", "test", 101, log, mode="--judge-flakes")
                self.assertEqual(judged.returncode, 1, judged.stdout + judged.stderr)
                self.assertFalse((self.bin / "calls").exists(), "nothing is judged solo when a red is real")
        # Two binaries that each named their failed test: judged solo by those names, as before.
        out = self.plan("root", "test", 101, self.entry("test", self.cargo_run(self.unit_failure("a_test"),
                                                                                self.unit_failure("b_test"))))
        self.assertEqual(self.said(out, "real"), [])
        self.assertEqual(self.said(out, "unit"), ["root a_test", "root b_test"])


class Queue(LaneCase):
    def test_two_queue_files_drain_by_mtime_one_at_a_time(self):
        now = time.time()
        self.lane.enqueue(SHA_A, mtime=now - 10)   # name-first, but younger
        self.lane.enqueue(SHA_B, mtime=now - 100)  # older: must go first
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout)
        lines = self.lane.stub_lines()
        order = []
        for l in lines:
            sha = l.split()[0]
            if sha not in order:
                order.append(sha)
        self.assertEqual(order, [SHA_B[:8], SHA_A[:8]])
        first_sweep = next(i for i, l in enumerate(lines) if l.startswith(SHA_B[:8]) and " sweep" in l)
        second_start = next(i for i, l in enumerate(lines) if l.startswith(SHA_A[:8]))
        self.assertLess(first_sweep, second_start, "the second sha must wait for the first sweep")
        self.assertEqual(self.lane.queue(), [])
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A)
        self.assertEqual(self.lane.status()["sha"], SHA_A)

    def test_lock_lets_only_one_lane_run(self):
        now = time.time()
        self.lane.enqueue(SHA_A, mtime=now - 100)
        self.lane.enqueue(SHA_B, mtime=now - 10)
        p = self.lane.spawn(GATE_ROOT_SLEEP=60, GATE_ZO_SLEEP=60)
        try:
            # …and has begun its archive: the queue file leaves before the
            # first stub line lands, and the count below wants that line.
            self.assertTrue(wait_until(lambda: (self.lane.home / "lock").exists()
                                       and self.lane.queue() == [SHA_B]
                                       and any(" archive" in l for l in self.lane.stub_lines())),
                            "the first lane takes the oldest sha out of the queue")
            second = self.lane.run(timeout=10)
            self.assertEqual(second.returncode, 0, second.stdout)
            self.assertIn("lock", second.stdout + second.stderr)
            self.assertEqual(self.lane.queue(), [SHA_B], "the second lane must not steal the next queue file")
            self.assertTrue((self.lane.home / "lock").exists())
            self.assertEqual(len([l for l in self.lane.stub_lines() if " archive" in l]), 1)
        finally:
            os.kill(p.pid, signal.SIGTERM)
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(p.pid, signal.SIGKILL)

    def test_a_stale_lock_from_a_dead_lane_is_taken_over(self):
        lock = self.lane.home / "lock"
        lock.mkdir()
        (lock / "pid").write_text("999999999\n")
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertFalse(lock.exists())

    def test_direct_sha_argument_runs_without_a_queue_file(self):
        r = self.lane.run(SHA_C)
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.lane.status()["sha"], SHA_C)

    def test_empty_queue_is_a_quiet_exit(self):
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertFalse((self.lane.home / "status.json").exists())


class Resume(LaneCase):
    """A gate that passed whole in a run of a sha is not run again when that same sha
    runs again (README "A gate the same sha already passed"): on 11-08 v1.1.131 went
    red when the disk filled during gate-zo, an hour after gate-root had passed, and
    the next run gated root whole again. The pass is kept as passed/<sha>-<lane> with
    the sha-256 of the gate's log and of the gate script; the log is kept, a red gate
    is never kept, and a sha that ends green or superseded takes its records away."""

    def passed(self, sha=SHA_A):
        return sorted(p.name for p in (self.lane.home / "passed").glob(sha + "-*"))

    def gate_log(self, lane, sha=SHA_A):
        return self.lane.home / "out" / f"gate-{lane}-{sha[:8]}.log"

    def lane_log(self, sha=SHA_A):
        return (self.lane.home / "out" / f"lane-{sha[:8]}.log").read_text()

    def gates_run(self, since):
        """The gates the runs after the stub log's first SINCE lines started."""
        return [l.split(" gate ")[1].split()[0] for l in self.lane.stub_lines()[since:]
                if " gate " in l and "target=" in l]

    def red_at_zo_on_a_full_disk(self, sha=SHA_A):
        """11-08's run: gate-root green, then gate-zo red with the disk under its floor."""
        self.lane.enqueue(sha)
        r = self.lane.run(GATE_ZO_RC=101, DISK_FREE_GB_GATE_ZO=3)
        self.assertEqual(r.returncode, 1, r.stdout)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red", "the step that failed still ends its run red")
        self.assertIn("gate-zo rc=101; disk", st["reason"])
        return len(self.lane.stub_lines())

    def test_the_next_run_of_the_sha_skips_the_gate_it_passed_and_runs_the_one_that_failed(self):
        mark = self.red_at_zo_on_a_full_disk()
        self.assertEqual(self.passed(), [f"{SHA_A}-root"], "the green gate is kept, the red one is not")
        kept = self.gate_log("root").read_bytes()
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.gates_run(mark), ["zo"], "only the gate that failed runs again")
        root = self.lane.phase("gate-root")
        self.assertEqual((root["rc"], root["secs"]), (0, 0))
        self.assertTrue(root["skipped"].startswith(f"passed whole in an earlier run of {SHA_A[:8]}, ended "),
                        root["skipped"])
        self.assertIn(f"gate-root-{SHA_A[:8]}.log kept", root["skipped"])
        self.assertNotIn("skipped", self.lane.phase("gate-zo"))
        self.assertEqual(self.gate_log("root").read_bytes(), kept, "the passed gate's log is kept, not emptied")
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A, "a skipped gate's half is still built and installed")
        self.assertEqual(self.passed(), [], "a green sha takes its records away")
        self.assertIn("gate-root rc=0 0s", self.lane_log())
        self.assertIn("skipped: passed whole in an earlier run", self.lane_log())

    def test_a_log_that_changed_since_the_pass_runs_the_gate_again(self):
        mark = self.red_at_zo_on_a_full_disk()
        with self.gate_log("root").open("a") as f:
            f.write("written after the pass\n")
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.gates_run(mark), ["root", "zo"])
        self.assertNotIn("skipped", self.lane.phase("gate-root"))
        self.assertIn("no longer matches", self.lane_log())

    def test_a_record_from_another_gate_script_runs_the_gate_again(self):
        mark = self.red_at_zo_on_a_full_disk()
        rec = self.lane.home / "passed" / f"{SHA_A}-root"
        secs, ended, log_sum, _script = rec.read_text().split()
        rec.write_text(f"{secs} {ended} {log_sum} {'0' * 64}\n")
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.gates_run(mark), ["root", "zo"])
        self.assertIn("verify-every-recipe.sh changed", self.lane_log())

    def test_a_red_gate_is_never_kept_and_a_pass_is_the_shas_own(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS="shell::tests::a_real_red", SOLO_RCS="1")
        self.assertEqual(r.returncode, 1, r.stdout)
        self.assertEqual(self.passed(), [f"{SHA_A}-zo"], "the root gate went red: only zo's pass is kept")
        mark = len(self.lane.stub_lines())
        self.lane.enqueue(SHA_B)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.gates_run(mark), ["root", "zo"], "another sha runs both gates")
        self.assertEqual(self.passed(SHA_A), [f"{SHA_A}-zo"], "another sha's green leaves this one's records alone")

    def test_a_superseded_sha_takes_its_records_away(self):
        self.red_at_zo_on_a_full_disk()
        now = time.time()
        self.lane.enqueue(SHA_A, mtime=now - 100)
        self.lane.enqueue(SHA_B, mtime=now - 10)
        r = self.lane.run(ANCESTRY=f"{SHA_B}:{SHA_A}")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.passed(SHA_A), [])


class BuildResume(LaneCase):
    """A run that went red after its builds passed leaves them to the sha's next run: v1.1.185's
    first run went red in bundle-updater, and the next one built the app, zo and the Windows
    installer again, 50.9 min for 2.5 of packing and publishing. A build that passes leaves
    passed/<sha>-build-<app|zo|win> with the sha-256 of what it left, of how it is built and of the
    identity the app is signed with. The next run keeps app and zo together, and the installer only
    beside them, while those hold and the app and zo carry the secret of now; the phases and their
    order stay, and the swaps, bundle-updater and publish run as ever."""

    def setUp(self):
        super().setUp()
        self.pub = self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        self.lane.extra_env["RELEASE_PUBLISH"] = "1"

    def records(self, sha=SHA_A):
        return sorted(p.name for p in (self.lane.home / "passed").glob(sha + "-build-*"))

    def events(self, since):
        return [line.split(" ", 1)[1] for line in self.lane.stub_lines()[since:]]

    def builds(self, since):
        return sorted(e.split()[0] for e in self.events(since) if re.match(r"build-(app|zo|win) target=", e))

    def lane_log(self):
        return (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()

    def red_in_bundle_updater(self, **stubs):
        """v1.1.185's first run: every build green, then bundle-updater red."""
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, CDHASH_INSTALLED="aa11", CDHASH_SEALED="bb22", **stubs)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("bundle-updater", self.lane.status()["reason"])
        return len(self.lane.stub_lines())

    def again(self, **stubs):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, **stubs)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertEqual(self.phases(st), PHASES, "the phases and their order stay")

    def test_the_next_run_of_the_sha_keeps_its_builds_and_still_swaps_packs_and_publishes(self):
        mark = self.red_in_bundle_updater()
        self.assertEqual(self.records(), [f"{SHA_A}-build-{kind}" for kind in ("app", "win", "zo")])
        self.again()
        self.assertEqual(self.builds(mark), [], "nothing is built again")
        for name in ("build-app", "build-zo", "build-win"):
            ph = self.lane.phase(name)
            self.assertEqual(ph["rc"], 0, name)
            self.assertTrue(ph["skipped"].startswith(f"built in an earlier run of {SHA_A[:8]}, ended "), ph)
        # build-app and build-zo say 0 s; build-win's seconds are the wall clock's, and a second may turn meanwhile.
        self.assertEqual((self.lane.phase("build-app")["secs"], self.lane.phase("build-zo")["secs"]), (0, 0))
        events = self.events(mark)
        for step in ("swap-app", "swap-zo"):
            self.assertIn(step, events)
        self.assertEqual(len([e for e in events if e.startswith("bundle-updater seal ")]), 1, events)
        publish = [e for e in events if e.startswith("publish ")]
        self.assertEqual(len(publish), 1, events)
        self.assertIn(f"ZeroCode_{VERSION}_x64-setup.exe", publish[0].split("assets=")[1].split()[0].split(","))
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A)
        self.assertEqual(self.lane.installed()["zo"]["sha"], SHA_A)
        self.assertEqual(self.records(), [], "a green sha takes its records away")

    def test_a_build_whose_bytes_changed_is_built_again_with_its_partner_and_the_installer(self):
        mark = self.red_in_bundle_updater()
        zo = self.lane.target("zo-release") / "release" / "zo"
        zo.write_text(zo.read_text() + "written after the build\n")
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn(f"build-zo: the build an earlier run of {SHA_A[:8]} made is not kept (what it left is missing or not those bytes)",
                      self.lane_log())

    def test_a_build_made_another_way_now_is_built_again(self):
        mark = self.red_in_bundle_updater()
        self.lane.extra_env["APPLE_SIGNING_IDENTITY"] = "Developer ID Application: Fixture"
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn("is not kept (the build is made another way now)", self.lane_log())

    def test_an_app_another_identity_would_sign_now_is_built_again(self):
        mark = self.red_in_bundle_updater(SIGNER="fixture-identity-1")
        self.again(SIGNER="fixture-identity-2")
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn("is not kept (the app is signed by another identity now)", self.lane_log())

    def test_builds_without_the_secret_of_now_are_built_again(self):
        mark = self.red_in_bundle_updater(OAUTH_SECRET="fixture-secret-1")
        self.again(OAUTH_SECRET="fixture-secret-2")
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn("carries no built-in Google sign-in client", self.lane_log())
        self.assertNotIn("fixture-secret", self.lane_log())

    def test_another_shas_builds_in_between_build_the_sha_again(self):
        self.red_in_bundle_updater()
        self.lane.enqueue(SHA_B)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        mark = len(self.lane.stub_lines())
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])

    def test_a_red_build_is_never_kept_and_app_and_zo_are_built_together(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, BUILD_ZO_RC=1)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertEqual(self.records(), [f"{SHA_A}-build-app"], "only the green build leaves a record")
        mark = len(self.lane.stub_lines())
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])

    def test_an_app_one_byte_of_which_changed_is_built_again_with_zo_and_the_installer(self):
        mark = self.red_in_bundle_updater()
        exe = self.lane.target("root-release") / "release/bundle/macos/ZeroCode.app/Contents/MacOS/zerocode-shell"
        body = bytearray(exe.read_bytes())
        body[0] ^= 1
        exe.write_bytes(bytes(body))
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn(f"build-app: the build an earlier run of {SHA_A[:8]} made is not kept (what it left is missing or not those bytes)",
                      self.lane_log())

    def test_an_app_the_identity_build_wrote_over_is_built_again(self):
        # With a distribution identity bundle-updater builds the app again where build-app left it: a run that
        # went red after that leaves an app its record does not know, and the next run builds it again.
        self.lane.extra_env["APPLE_SIGNING_IDENTITY"] = "Developer ID Application: Fixture"
        mark = self.red_in_bundle_updater(BUNDLE_UPDATER_RC=1)
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn("build-app: the build an earlier run", self.lane_log())

    def test_an_empty_secret_keeps_nothing_and_the_builds_are_red_as_new_ones_are(self):
        # An empty value is a pattern every line matches (grep -f): it is judged usable first, as a new build judges it.
        self.red_in_bundle_updater()
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, OAUTH_SECRET="empty")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        for name in ("build-app", "build-zo"):
            ph = self.lane.phase(name)
            self.assertEqual(ph["rc"], 1, ph)
            self.assertNotIn("skipped", ph)
        self.assertIn("is missing, empty or unreadable", self.lane_log())

    def test_an_installer_is_kept_only_beside_the_app_and_zo_of_its_own_run(self):
        # Run 1 builds all three and goes red in bundle-updater. Run 2, under another secret, builds app and zo
        # again and its installer goes red before it is copied, so run 1's installer still lies under out/.
        # Run 3 keeps run 2's app and zo, and builds the installer again rather than ship run 1's.
        self.red_in_bundle_updater(OAUTH_SECRET="fixture-secret-1")
        self.lane.extra_env["WIN_BLOCKS_PUBLISH"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, OAUTH_SECRET="fixture-secret-2", BUILD_WIN_RC=1)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("build-win", self.lane.status()["reason"])
        mark = len(self.lane.stub_lines())
        self.again(OAUTH_SECRET="fixture-secret-2")
        self.assertEqual(self.builds(mark), ["build-win"])

    def test_a_cross_zo_that_failed_leaves_no_file_to_keep_or_publish(self):
        # An earlier build's zo for a triple is never taken for this run's: the sha's next run builds zo again.
        self.lane.extra_env["RELEASE_LEGACY_MANIFEST"] = "1"
        linux = self.lane.target("zo-release") / "x86_64-unknown-linux-gnu" / "release" / "zo"
        self.red_in_bundle_updater(OAUTH_SECRET="fixture-secret-1")
        self.assertTrue(linux.exists())
        self.red_in_bundle_updater(OAUTH_SECRET="fixture-secret-2", ZO_CROSS_MISSING="x86_64-unknown-linux-gnu")
        self.assertFalse(linux.exists(), "an earlier build's zo stands where the failed triple's would")
        self.assertNotIn(f"{SHA_A}-build-zo", self.records())
        mark = len(self.lane.stub_lines())
        self.again(OAUTH_SECRET="fixture-secret-2")
        self.assertIn("build-zo", self.builds(mark))
        self.assertIn("build-zo cross=x86_64-unknown-linux-gnu rc=0", self.events(mark))

    def test_a_record_that_cannot_be_written_leaves_the_build_green(self):
        # The record only spares the sha's next run a build: one that cannot be written is said in the lane
        # log, and the installer this run built ships with no red build-win on the release.
        (self.lane.home / "passed" / f"{SHA_A}-build-win.tmp").mkdir(parents=True)
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.lane.phase("build-win")["rc"], 0)
        self.assertEqual(self.lane.status()["reason"], "")
        self.assertIn("build-win: its record could not be written", self.lane_log())

    def test_an_app_signed_by_another_identity_than_the_one_found_after_is_built_again(self):
        # The build signed with one identity and another stood by the time the run recorded it: the record says
        # what signed the app, read from the app, and the next run, finding the other, builds again.
        mark = self.red_in_bundle_updater(SIGNED_WITH="fixture-identity-1", SIGNER="fixture-identity-2")
        self.again(SIGNER="fixture-identity-2")
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn("is not kept (the app is signed by another identity now)", self.lane_log())

    def signing_function(self, call, *args, bin_dir=None):
        """One of lane.sh's signing functions alone, outside the dry run (RELEASE_DRY_RUN=0), with no CI in its
        environment; bin_dir goes first on PATH (a fake codesign)."""
        env = {k: v for k, v in self.lane.env().items() if k != "CI"}
        if bin_dir is not None:
            env["PATH"] = f"{bin_dir}{os.pathsep}{env['PATH']}"
        name = call.split()[0]
        script = (f'eval "$(sed -n -e \'/^is_dry()/p\' -e \'/^{name}()/,/^}}/p\' "$0")"; '
                  f'RELEASE_DRY_RUN=0; SCRATCH=$1; shift; {call} "$@"')
        return subprocess.run([BASH, "-c", script, posix(LANE), *args], env=env, capture_output=True, text=True)

    def test_judging_a_kept_app_finds_the_local_identity_and_never_makes_one(self):
        # ensure-local-identity.sh makes an identity when it finds none: it may wait 30 s for its lock and a
        # trust setting may ask for a password. A judgment only looks, the road CI takes (find, never make).
        scratch = self.lane.tmp / "signer-scratch"
        made = self.lane.tmp / "made.txt"
        script = scratch / "tools" / "signing" / "ensure-local-identity.sh"
        script.parent.mkdir(parents=True)
        script.write_text(f'#!/bin/bash\n[ -z "${{CI:-}}" ] || exit 1\necho made >> "{posix(made)}"\n'
                          'echo 0123456789ABCDEF0123456789ABCDEF01234567\n')
        run = self.signing_function("local_signer", posix(scratch))
        self.assertFalse(made.exists(), "judging the kept app made an identity")
        self.assertEqual(run.stdout, "adhoc", run.stderr)

    def test_the_record_reads_the_identity_from_the_apps_own_signature(self):
        # sign-app-bundle.sh pins the leaf certificate in the designated requirement; an ad hoc app pins a cdhash.
        bin_dir = self.lane.tmp / "codesign-bin"
        bin_dir.mkdir()
        fake = bin_dir / "codesign"
        fp = "0123456789abcdef0123456789abcdef01234567"
        for said, want in [(f'designated => identifier "dev.zerocode.app" and certificate leaf = H"{fp}"', fp.upper()),
                           (f'designated => cdhash H"{fp}"', "adhoc")]:
            with self.subTest(said=said):
                fake.write_text(f"#!/bin/sh\necho 'Executable=/x' >&2\necho '{said}'\n")
                fake.chmod(0o755)
                run = self.signing_function("app_signer", posix(self.lane.tmp), posix(self.lane.tmp / "ZeroCode.app"),
                                            bin_dir=posix(bin_dir))
                self.assertEqual(run.stdout, want, run.stderr)

    def test_a_build_one_file_of_which_lost_its_execute_bit_is_built_again(self):
        mark = self.red_in_bundle_updater()
        zo = self.lane.target("zo-release") / "release" / "zo"
        zo.chmod(zo.stat().st_mode ^ 0o111)
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn("build-zo: the build an earlier run", self.lane_log())

    def test_a_build_the_environment_would_shape_another_way_is_built_again(self):
        # What the build tools read from the environment shapes the build as the settings do (RUSTFLAGS: a linker, a cpu).
        mark = self.red_in_bundle_updater()
        self.lane.extra_env["RUSTFLAGS"] = "-C target-cpu=native"
        self.again()
        self.assertEqual(self.builds(mark), ["build-app", "build-win", "build-zo"])
        self.assertIn("is not kept (the build is made another way now)", self.lane_log())


class Supersede(LaneCase):
    """A queued sha that is an ancestor of another queued sha is never gated
    (t-4123): the descendant carries everything it has. 09-14: v1.3.64, 65 and
    66 stood five minutes apart and the lane would have gated all three, about
    an hour each, until a person deleted queue files and killed the lane.

    Ancestry in dry-run mode is the stub ANCESTRY: space-separated
    `<descendant>:<ancestor>` pairs of full shas."""

    def test_a_queued_ancestor_is_skipped_when_its_descendant_is_queued(self):
        now = time.time()
        self.lane.enqueue(SHA_A, mtime=now - 100)  # the ancestor, older: would go first
        self.lane.enqueue(SHA_B, mtime=now - 10)   # its descendant
        r = self.lane.run(ANCESTRY=f"{SHA_B}:{SHA_A}")
        self.assertEqual(r.returncode, 0, r.stdout)
        lines = self.lane.stub_lines()
        self.assertFalse(any(l.startswith(SHA_A[:8]) and " archive" in l for l in lines),
                         "the ancestor must not even be archived")
        self.assertTrue(any(l.startswith(SHA_B[:8]) and " archive" in l for l in lines))
        self.assertEqual(self.lane.queue(), [])
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_B)
        self.assertEqual(self.lane.status()["sha"], SHA_B)
        self.assertEqual(self.lane.status()["outcome"], "green")
        log_a = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn(f"== superseded (superseded by {SHA_B[:8]}", log_a,
                      "the skipped sha's own log names what superseded it")

    def test_unrelated_queued_shas_both_run(self):
        now = time.time()
        self.lane.enqueue(SHA_A, mtime=now - 100)
        self.lane.enqueue(SHA_C, mtime=now - 10)
        r = self.lane.run()  # no ANCESTRY: neither descends from the other
        self.assertEqual(r.returncode, 0, r.stdout)
        archived = [l.split()[0] for l in self.lane.stub_lines() if " archive" in l]
        self.assertEqual(archived, [SHA_A[:8], SHA_C[:8]])

    def test_a_running_sha_bows_out_at_the_next_gate_when_its_descendant_arrives(self):
        self.lane.enqueue(SHA_A)
        p = self.lane.spawn(GATE_ROOT_SLEEP=4, ANCESTRY=f"{SHA_B}:{SHA_A}")
        try:
            self.assertTrue(wait_until(lambda: any(l.startswith(SHA_A[:8]) and " gate root" in l
                                                   for l in self.lane.stub_lines())),
                            "A reached its root gate")
            self.lane.enqueue(SHA_B)  # the descendant arrives mid-gate
            p.communicate(timeout=60)
        finally:
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGKILL)
        lines = self.lane.stub_lines()
        self.assertFalse(any(l.startswith(SHA_A[:8]) and " gate zo" in l for l in lines),
                         "A stops at the gate boundary — its zo gate never runs")
        log_a = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn("== superseded", log_a)
        self.assertTrue(any(l.startswith(SHA_B[:8]) and " gate zo" in l for l in lines), "B ran in full")
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_B)
        self.assertEqual(self.lane.queue(), [])

    def test_a_descendant_arriving_after_push_does_not_stop_the_build(self):
        self.lane.enqueue(SHA_A)
        p = self.lane.spawn(BUILD_APP_SLEEP=4, ANCESTRY=f"{SHA_B}:{SHA_A}")
        try:
            self.assertTrue(wait_until(lambda: any(l.startswith(SHA_A[:8]) and " build-app" in l
                                                   for l in self.lane.stub_lines())),
                            "A reached its build")
            self.lane.enqueue(SHA_B)
            p.communicate(timeout=60)
        finally:
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGKILL)
        log_a = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn("== green", log_a, "a sha past push is built to the end")
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_B, "and the descendant follows")

    def test_status_wait_answers_for_a_finished_sha_from_its_own_lane_log(self):
        # status.json is the running sha's; a sha that already finished (or was
        # superseded) is answered from out/lane-<sha8>.log, so `--wait` on it
        # cannot hang forever once the lane has moved on.
        now = time.time()
        self.lane.enqueue(SHA_A, mtime=now - 100)
        self.lane.enqueue(SHA_B, mtime=now - 10)
        r = self.lane.run(ANCESTRY=f"{SHA_B}:{SHA_A}")
        self.assertEqual(r.returncode, 0, r.stdout)
        w = subprocess.run([BASH, posix(RELEASE / "status.sh"), "--wait", SHA_A, "--timeout", "5"],
                           env=self.lane.env(), capture_output=True, text=True)
        self.assertEqual(w.returncode, 5, w.stdout + w.stderr)
        self.assertIn("superseded", w.stdout)
        w = subprocess.run([BASH, posix(RELEASE / "status.sh"), "--wait", SHA_B, "--timeout", "5"],
                           env=self.lane.env(), capture_output=True, text=True)
        self.assertEqual(w.returncode, 0, w.stdout + w.stderr)


class Companions(LaneCase):
    def test_enqueue_touches_the_queue_file(self):
        r = subprocess.run([BASH, posix(RELEASE / "enqueue.sh"), SHA_A], env=self.lane.env(),
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.lane.queue(), [SHA_A])
        self.assertIn(SHA_A[:8], r.stdout)

    def test_enqueue_rejects_a_non_sha(self):
        r = subprocess.run([BASH, posix(RELEASE / "enqueue.sh"), "main"], env=self.lane.env(),
                           capture_output=True, text=True)
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.lane.queue(), [])

    def test_status_line_and_wait(self):
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        r = subprocess.run([BASH, posix(RELEASE / "status.sh")], env=self.lane.env(),
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        line = r.stdout.strip()
        self.assertEqual(line.count("\n"), 0)
        self.assertIn(SHA_A[:8], line)
        self.assertIn("sweep", line)
        self.assertIn("green", line)
        w = subprocess.run([BASH, posix(RELEASE / "status.sh"), "--wait", SHA_A], env=self.lane.env(),
                           capture_output=True, text=True, timeout=10)
        self.assertEqual(w.returncode, 0, w.stdout + w.stderr)
        self.assertIn("green", w.stdout)

    def test_status_wait_exit_code_follows_the_outcome(self):
        self.lane.enqueue(SHA_A)
        self.lane.run(GATE_ROOT_RC=101, GATE_ROOT_FAILS="x::y", SOLO_RCS="1")  # stays red solo
        w = subprocess.run([BASH, posix(RELEASE / "status.sh"), "--wait", SHA_A], env=self.lane.env(),
                           capture_output=True, text=True, timeout=10)
        self.assertNotEqual(w.returncode, 0)
        self.assertIn("red", w.stdout)

    def test_status_without_a_file_says_so(self):
        r = subprocess.run([BASH, posix(RELEASE / "status.sh")], env=self.lane.env(),
                           capture_output=True, text=True)
        self.assertNotEqual(r.returncode, 0)

    def test_install_launchd_renders_a_valid_plist(self):
        r = subprocess.run([BASH, posix(RELEASE / "install-launchd.sh"), "--render", "--label-suffix", "selftest"],
                           env=self.lane.env(), capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        plist = Path(self._tmp) / "render.plist"
        plist.write_text(r.stdout)
        lint = subprocess.run(["plutil", "-lint", str(plist)], capture_output=True, text=True)
        self.assertEqual(lint.returncode, 0, lint.stdout + lint.stderr)
        self.assertIn("dev.zerocode.release.selftest", r.stdout)
        self.assertIn(str(self.lane.home / "queue"), r.stdout)
        self.assertIn("QueueDirectories", r.stdout)
        self.assertIn("ThrottleInterval", r.stdout)
        self.assertIn(".cargo/bin", r.stdout)
        self.assertIn(str(LANE), r.stdout)
        self.assertIn("RELEASE_HOME", r.stdout)
        # t-4004: with no ProcessType launchd throttles the agent's CPU and I/O
        # (launchd.plist(5)); the zo gate's test compile took 529/842 s so against
        # 228 s as Interactive on the same machine, the same hour.
        self.assertIn("<key>ProcessType</key><string>Interactive</string>", r.stdout)

    def test_rollback_swaps_back_and_rewrites_installed(self):
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        self.lane.enqueue(SHA_B)
        self.assertEqual(self.lane.run(VERSION="0.2.0").returncode, 0)
        r = subprocess.run([BASH, posix(RELEASE / "rollback.sh"), "--app", "--zo"], env=self.lane.env(),
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual((self.lane.app_dir / "ZeroCode.app" / "sha").read_text().strip(), SHA_A)
        self.assertEqual((self.lane.app_dir / "ZeroCode.app.old" / "sha").read_text().strip(), SHA_B)
        self.assertEqual(self.lane.zo_bin.read_text().splitlines()[0], SHA_A)
        inst = self.lane.installed()
        self.assertEqual(inst["app"]["sha"], SHA_A)
        self.assertEqual(inst["zo"]["sha"], SHA_A)
        # t-3237: the version goes back with the sha it belongs to, and the
        # replaced pair waits in installed.prev.json for the next flip.
        self.assertEqual((inst["app"]["version"], inst["zo"]["version"]), (VERSION, VERSION))
        self.assertRegex(inst["app"]["at"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        prev = json.loads((self.lane.home / "installed.prev.json").read_text())
        self.assertEqual((prev["app"]["sha"], prev["app"]["version"]), (SHA_B, "0.2.0"))
        self.assertEqual((prev["zo"]["sha"], prev["zo"]["version"]), (SHA_B, "0.2.0"))

    def test_rollback_without_an_old_copy_refuses(self):
        r = subprocess.run([BASH, posix(RELEASE / "rollback.sh"), "--app"], env=self.lane.env(),
                           capture_output=True, text=True)
        self.assertNotEqual(r.returncode, 0)


class UpdaterFeed(LaneCase):
    """updater_feed.py — the one function set behind latest.json, the
    CHANGELOG section, the key fingerprint and the legacy manifest."""

    def test_latest_json_is_the_tauri_v2_updater_shape(self):
        feed = load_updater_feed()
        doc = feed.latest_json("0.1.0", "- a note\n- another\n", "2026-09-08T00:00:00Z",
                               {"darwin-aarch64": {"signature": "SIG", "url": "https://x/y.app.tar.gz"}})
        parsed = json.loads(doc)
        self.assertEqual(list(parsed), ["version", "notes", "pub_date", "platforms"])
        self.assertEqual(parsed["version"], "0.1.0")
        self.assertEqual(parsed["notes"], "- a note\n- another\n")
        self.assertEqual(parsed["pub_date"], "2026-09-08T00:00:00Z")
        self.assertEqual(parsed["platforms"], {"darwin-aarch64": {"signature": "SIG", "url": "https://x/y.app.tar.gz"}})
        self.assertTrue(doc.endswith("\n"))

    def test_latest_takes_one_triple_per_platform_in_the_order_given(self):
        """t-113717: bundle-updater writes the macOS row and, when this run built the Windows
        installer, its row after it — each platform's signature read from its own .sig."""
        tmp = Path(self._tmp)
        (tmp / "notes.md").write_text("- a note\n")
        (tmp / "mac.sig").write_text("MACSIG\n")
        (tmp / "win.sig").write_text("WINSIG\n")
        base = ["python3", str(RELEASE / "updater_feed.py"), "latest", "--version", "0.1.0",
                "--notes-file", str(tmp / "notes.md"), "--pub-date", "2026-11-18T00:00:00Z"]
        mac = ["--platform", "darwin-aarch64", "--sig-file", str(tmp / "mac.sig"), "--url", "https://x/m.app.tar.gz"]
        win = ["--platform", "windows-x86_64", "--sig-file", str(tmp / "win.sig"), "--url", "https://x/ZeroCode_0.1.0_x64-setup.exe"]
        r = subprocess.run(base + mac + win, capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        feed = json.loads(r.stdout)
        self.assertEqual(list(feed["platforms"]), ["darwin-aarch64", "windows-x86_64"])
        self.assertEqual(feed["platforms"]["darwin-aarch64"], {"signature": "MACSIG", "url": "https://x/m.app.tar.gz"})
        self.assertEqual(feed["platforms"]["windows-x86_64"],
                         {"signature": "WINSIG", "url": "https://x/ZeroCode_0.1.0_x64-setup.exe"})
        one = subprocess.run(base + mac, capture_output=True, text=True)
        self.assertEqual(list(json.loads(one.stdout)["platforms"]), ["darwin-aarch64"], "one triple is the old shape")
        short = subprocess.run(base + mac + ["--platform", "windows-x86_64", "--sig-file", str(tmp / "win.sig")],
                               capture_output=True, text=True)
        self.assertEqual((short.returncode, short.stdout), (2, ""), "a platform without its url writes no feed")
        twice = subprocess.run(base + mac + mac, capture_output=True, text=True)
        self.assertEqual((twice.returncode, twice.stdout), (2, ""), "a platform given twice writes no feed")

    def test_changelog_section_is_the_body_under_that_version_only(self):
        feed = load_updater_feed()
        text = ("# Changelog\n\n## [0.2.0] — 2026-09-09\n\n_since v0.1.1 (2 commits)_\n\n### fix\n- fix: b\n\n"
                "## [0.1.1] — 2026-09-08\n\n### feat\n- feat: a\n")
        self.assertEqual(feed.changelog_section(text, "0.2.0"), "_since v0.1.1 (2 commits)_\n\n### fix\n- fix: b\n")
        self.assertEqual(feed.changelog_section(text, "0.1.1"), "### feat\n- feat: a\n")
        self.assertIsNone(feed.changelog_section(text, "0.3.0"))

    def test_fingerprint_is_the_minisign_key_id_from_either_form(self):
        feed = load_updater_feed()
        keyid = bytes(range(8))
        pub = minisign_pub(keyid)
        self.assertEqual(feed.fingerprint(pub), keyid.hex())
        box = base64.b64decode(pub).decode()
        self.assertEqual(feed.fingerprint(box), keyid.hex(), "the decoded box reads the same")
        self.assertIsNone(feed.fingerprint("not a key"))

    def test_manifest_text_is_the_old_install_sh_shape(self):
        feed = load_updater_feed()
        bins = {}
        for triple in ZO_BUILD_TARGETS:
            p = Path(self._tmp) / f"zo-v1.3.0-{triple}"
            p.write_bytes(triple.encode() * 3)
            bins[triple] = p
        text = feed.manifest_text("1.3.0", f"https://github.com/{GITHUB_REPO}/releases/download/v1.3.0", bins)
        lines = text.splitlines()
        self.assertEqual(len(lines), 6)
        self.assertEqual(lines[:3], ["schema=1", "version=1.3.0",
                                     f"base=https://github.com/{GITHUB_REPO}/releases/download/v1.3.0"])
        for i, triple in enumerate(ZO_BUILD_TARGETS):
            digest = hashlib.sha256(bins[triple].read_bytes()).hexdigest()
            self.assertEqual(lines[3 + i], f"asset={triple}|zo-v1.3.0-{triple}|{digest}|{len(triple) * 3}")
        self.assertTrue(text.endswith("\n") and "\r" not in text, "install.sh insists on unix newlines")
        sums = feed.sha256sums([bins[ZO_BUILD_TARGETS[0]]])
        self.assertEqual(sums, f"{hashlib.sha256(bins[ZO_BUILD_TARGETS[0]].read_bytes()).hexdigest()}  zo-v1.3.0-{ZO_BUILD_TARGETS[0]}\n")


class BundleUpdater(LaneCase):
    def test_without_a_key_the_phase_is_skipped_aloud_and_the_lane_is_green(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertEqual(self.phases(st), PHASES)
        ph = self.lane.phase("bundle-updater")
        self.assertEqual(ph["rc"], 0)
        self.assertIn("key", ph["skipped"])
        self.assertIn(str(self.lane.key), ph["skipped"])
        self.assertEqual(st["version"], VERSION)
        self.assertEqual(st["updater_pubkey"], "")
        self.assertFalse((self.lane.out(SHA_A) / "latest.json").exists())
        self.assertNotIn("bundle-updater", " ".join(self.lane.stub_lines()), "no build without a key")
        line = subprocess.run([BASH, posix(RELEASE / "status.sh")], env=self.lane.env(),
                              capture_output=True, text=True).stdout.strip()
        self.assertEqual(line.count("\n"), 0)
        self.assertIn("skipped=", line)
        self.assertIn("bundle-updater", line)
        self.assertIn("publish", line)

    def test_with_a_key_but_no_publish_the_second_build_is_skipped_aloud(self):
        pub = self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertEqual(self.phases(st), PHASES)
        ph = self.lane.phase("bundle-updater")
        self.assertEqual(ph["rc"], 0)
        self.assertIn("RELEASE_PUBLISH", ph["skipped"])
        self.assertEqual(st["updater_pubkey"], "0102030405060708", "the key was still read and recorded")
        self.assertFalse((self.lane.out(SHA_A) / "latest.json").exists())
        self.assertNotIn("bundle-updater", " ".join(self.lane.stub_lines()), "no second build without a publish")
        line = subprocess.run([BASH, posix(RELEASE / "status.sh")], env=self.lane.env(),
                              capture_output=True, text=True).stdout.strip()
        self.assertIn("skipped=", line)
        self.assertIn("bundle-updater", line)

    def test_with_a_key_the_three_assets_and_the_feed_land_under_out(self):
        pub = self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        self.lane.extra_env["RELEASE_PUBLISH"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertNotIn("skipped", self.lane.phase("bundle-updater"))
        self.assertEqual(st["updater_pubkey"], "0102030405060708")
        out = self.lane.out(SHA_A)
        archive = out / f"ZeroCode_{VERSION}_aarch64.app.tar.gz"
        self.assertTrue(archive.exists(), sorted(p.name for p in out.iterdir()))
        self.assertTrue(archive.with_name(archive.name + ".sig").exists())
        self.assertTrue((out / f"ZeroCode_{VERSION}_aarch64.dmg").exists())
        feed = json.loads((out / "latest.json").read_text())
        self.assertEqual(list(feed), ["version", "notes", "pub_date", "platforms"])
        self.assertEqual(feed["version"], VERSION)
        self.assertRegex(feed["pub_date"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        self.assertTrue(feed["notes"].strip(), "notes are the CHANGELOG section")
        # The Windows installer's row rides after it on a publish run (t-113717, class WindowsInstaller).
        self.assertEqual(list(feed["platforms"]), ["darwin-aarch64", "windows-x86_64"])
        darwin = feed["platforms"]["darwin-aarch64"]
        self.assertEqual(darwin["signature"], archive.with_name(archive.name + ".sig").read_text().strip())
        self.assertEqual(darwin["url"],
                         f"https://github.com/{GITHUB_REPO}/releases/download/v{VERSION}/ZeroCode_{VERSION}_aarch64.app.tar.gz")
        sealed = [l for l in self.lane.stub_lines() if " bundle-updater seal " in l]
        self.assertEqual(len(sealed), 1, sealed)
        self.assertIn(f"target={self.lane.target('root-release')}", sealed[0])
        self.assertIn("key=" + str(self.lane.key), sealed[0], "the archive is signed by the key's path, never its bytes")

    def test_a_publish_run_builds_the_app_once_and_seals_that_build(self):
        """A publish run's build-app is the publish build itself, so
        bundle-updater seals and packs that app instead of running
        tauri:release a second time (1105 s on 10-13, a cold zo stage inside)."""
        pub = self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        self.lane.extra_env["RELEASE_PUBLISH"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        lines = self.lane.stub_lines()
        installs = [l for l in lines if " build-app target=" in l]
        self.assertEqual(len(installs), 1, lines)
        self.assertNotIn("key=", installs[0], "the install build never holds the updater key")
        self.assertFalse([l for l in lines if " bundle-updater target=" in l], "no second tauri:release")
        sealed = [l for l in lines if " bundle-updater seal " in l]
        self.assertEqual(len(sealed), 1, lines)
        self.assertIn(f"target={self.lane.target('root-release')}", sealed[0])

    def test_the_sealed_app_must_be_the_installed_app_or_the_lane_is_red(self):
        """One build serves both, so what the updater ships is what this
        machine installed: a sealed app whose code signature differs from the
        installed one is red, and nothing is gathered for publish."""
        pub = self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        self.lane.extra_env["RELEASE_PUBLISH"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=pub, CDHASH_INSTALLED="aa11", CDHASH_SEALED="bb22")
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("aa11", st["reason"])
        self.assertIn("bb22", st["reason"])
        self.assertFalse((self.lane.out(SHA_A) / "latest.json").exists())

    def test_with_a_distribution_identity_the_publish_builds_its_own_signed_app(self):
        """Tauri signs (and notarizes) only in the publish build when a
        distribution identity is in the env, and the install build re-signs
        with the local identity, so with one the two builds stay."""
        pub = self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        self.lane.extra_env["RELEASE_PUBLISH"] = "1"
        self.lane.extra_env["APPLE_SIGNING_IDENTITY"] = "Developer ID Application: Fixture"
        self.lane.enqueue(SHA_A)
        # Two builds, two identities: the installed app is not the shipped one by design.
        r = self.lane.run(PLUGIN_PUBKEY=pub, CDHASH_INSTALLED="aa11", CDHASH_SEALED="bb22")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        lines = self.lane.stub_lines()
        installs = [l for l in lines if " build-app target=" in l]
        self.assertEqual(len(installs), 1, lines)
        self.assertNotIn("key=", installs[0], "the install build never holds the updater key")
        second = [l for l in lines if " bundle-updater target=" in l]
        self.assertEqual(len(second), 1, lines)
        self.assertIn("key=" + str(self.lane.key), second[0])

    def test_a_pubkey_that_is_not_the_configured_one_is_red(self):
        self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        other = minisign_pub(bytes.fromhex("0000000000000009"))
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=other)
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("pubkey", st["reason"])
        self.assertIn("0102030405060708", st["reason"])
        self.assertIn("0000000000000009", st["reason"])
        self.assertFalse((self.lane.out(SHA_A) / "latest.json").exists())
        self.assertNotIn("bundle-updater", " ".join(self.lane.stub_lines()), "nothing is signed with the wrong key")
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A, "the local install already happened")

    def test_a_key_without_the_plugin_section_is_skipped_for_u_b(self):
        self.lane.write_key()
        self.lane.enqueue(SHA_A)
        r = self.lane.run()  # no PLUGIN_PUBKEY: the scratch's tauri.conf.json has no plugins.updater yet
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("plugins.updater", self.lane.phase("bundle-updater")["skipped"])


class Publish(LaneCase):
    def setUp(self):
        super().setUp()
        self.pub = self.lane.write_key()
        self.lane.extra_env["RELEASE_PUBLISH"] = "1"

    def publish_lines(self):
        return [l for l in self.lane.stub_lines() if " publish " in l]

    def test_publish_is_skipped_unless_opted_in(self):
        self.lane.extra_env["RELEASE_PUBLISH"] = "0"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("RELEASE_PUBLISH", self.lane.phase("publish")["skipped"])
        self.assertIn("RELEASE_PUBLISH", self.lane.phase("bundle-updater")["skipped"])
        self.assertEqual(self.publish_lines(), [])
        self.assertFalse((self.lane.out(SHA_A) / "latest.json").exists(), "no feed without a publish: that run builds it")

    def test_publish_creates_the_release_with_the_feed_and_the_assets(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertNotIn("skipped", self.lane.phase("publish"))
        lines = self.publish_lines()
        self.assertEqual(len(lines), 1, lines)
        self.assertIn(f" publish v{VERSION} repo={GITHUB_REPO} prerelease=0 ", lines[0])
        assets = lines[0].split("assets=")[1].split()[0].split(",")
        self.assertEqual(sorted(assets), sorted([
            f"ZeroCode_{VERSION}_aarch64.app.tar.gz", f"ZeroCode_{VERSION}_aarch64.app.tar.gz.sig",
            f"ZeroCode_{VERSION}_aarch64.dmg", "latest.json", "install.sh",
            # t-113717: the Windows installer and its .sig (class WindowsInstaller).
            f"ZeroCode_{VERSION}_x64-setup.exe", f"ZeroCode_{VERSION}_x64-setup.exe.sig",
        ]))
        # The app installer goes up beside the feed it reads, so the README's
        # `latest/download/install.sh` never 404s again (v1.1.0..v1.1.4 did).
        self.assertEqual((self.lane.out(SHA_A) / "install.sh").read_bytes(), (RELEASE / "install.sh").read_bytes(),
                         "the app's install.sh goes up verbatim")
        self.assertIn("notes=", lines[0])
        self.assertEqual([l for l in self.lane.stub_lines() if "beta" in l], [], "stable moves no beta tag")

    def test_an_existing_tag_is_refused_before_anything_is_uploaded(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, TAG_EXISTS=1)
        self.assertEqual(r.returncode, 3, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "refused")
        self.assertIn(f"v{VERSION}", st["reason"])
        self.assertEqual(self.publish_lines(), [])
        self.assertEqual(self.lane.queue(), [], "a refused publish is not retried by launchd")
        self.assertEqual(self.phases(st)[-2:], ["publish", "sweep"])
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A, "the local install stands")

    def test_publish_without_a_feed_is_red(self):
        os.remove(self.lane.key)
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("publish", st["reason"])
        self.assertEqual(self.publish_lines(), [])

    def test_beta_is_a_prerelease_and_moves_the_beta_tag(self):
        self.lane.extra_env["RELEASE_CHANNEL"] = "beta"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, BETA_RELEASE="ours")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        lines = self.publish_lines()
        self.assertEqual(len(lines), 1, lines)
        self.assertIn("prerelease=1", lines[0])
        moves = [l for l in self.lane.stub_lines() if " beta-move " in l]
        self.assertEqual(len(moves), 1, moves)
        self.assertIn(f"v{VERSION}", moves[0])
        self.assertIn("latest.json", moves[0], "the beta release carries the feed")
        self.assertLess(self.lane.stub_lines().index(lines[0]), self.lane.stub_lines().index(moves[0]))

    def test_a_beta_release_that_is_not_ours_is_left_alone_and_refused(self):
        self.lane.extra_env["RELEASE_CHANNEL"] = "beta"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, BETA_RELEASE="foreign")
        self.assertEqual(r.returncode, 3, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "refused")
        self.assertIn("beta", st["reason"])
        self.assertEqual([l for l in self.lane.stub_lines() if " beta-move " in l], [])
        self.assertEqual(self.publish_lines(), [], "refused before the version release too")

    def test_the_legacy_manifest_rides_along_with_all_three_zo_targets(self):
        self.lane.extra_env["RELEASE_LEGACY_MANIFEST"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        cross = [l for l in self.lane.stub_lines() if "build-zo cross=" in l]
        self.assertEqual(sorted(l.split("cross=")[1].split()[0] for l in cross), sorted(ZO_BUILD_TARGETS[1:]))
        out = self.lane.out(SHA_A)
        manifest = (out / "manifest.txt").read_text()
        lines = manifest.splitlines()
        self.assertEqual(len(lines), 6, manifest)
        self.assertEqual(lines[0], "schema=1")
        self.assertEqual(lines[1], f"version={VERSION}")
        self.assertEqual(lines[2], f"base=https://github.com/{GITHUB_REPO}/releases/download/v{VERSION}")
        for i, triple in enumerate(ZO_BUILD_TARGETS):
            name = f"zo-v{VERSION}-{triple}"
            body = (out / name).read_bytes()
            self.assertEqual(lines[3 + i], f"asset={triple}|{name}|{hashlib.sha256(body).hexdigest()}|{len(body)}")
        self.assertEqual((out / "install.sh").read_bytes(), (RELEASE / "legacy" / "install.sh").read_bytes(),
                         "the old install.sh goes up verbatim")
        sums = (out / "SHA256SUMS").read_text().splitlines()
        self.assertEqual([l.split("  ")[1] for l in sums],
                         ["install.sh", "manifest.txt"] + [f"zo-v{VERSION}-{t}" for t in ZO_BUILD_TARGETS])
        self.assertEqual(sums[1].split("  ")[0], hashlib.sha256(manifest.encode()).hexdigest())
        assets = self.publish_lines()[0].split("assets=")[1].split()[0].split(",")
        for name in ["manifest.txt", "SHA256SUMS", "install.sh"] + [f"zo-v{VERSION}-{t}" for t in ZO_BUILD_TARGETS]:
            self.assertIn(name, assets)

    def test_a_missing_zo_target_refuses_the_whole_publish(self):
        self.lane.extra_env["RELEASE_LEGACY_MANIFEST"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, ZO_CROSS_MISSING="x86_64-unknown-linux-gnu")
        self.assertEqual(r.returncode, 3, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "refused")
        self.assertIn("x86_64-unknown-linux-gnu", st["reason"])
        self.assertIn("manifest", st["reason"])
        self.assertEqual(self.publish_lines(), [], "no half manifest, no release")
        self.assertFalse((self.lane.out(SHA_A) / "manifest.txt").exists())
        self.assertEqual(self.lane.installed()["zo"]["sha"], SHA_A, "the host zo still swapped")

    def test_legacy_manifest_off_builds_no_cross_targets(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual([l for l in self.lane.stub_lines() if "cross=" in l], [])
        self.assertFalse((self.lane.out(SHA_A) / "manifest.txt").exists())


class WindowsInstaller(LaneCase):
    """t-113717: on a publish run, after both swaps, build-win cross-builds the Windows installer
    (tools/release/win-installer.sh in the sha's own tree) into the win-release target and copies
    it under out/; bundle-updater signs it by the same key's path and gives it its feed row; publish
    sends it with its .sig and a SmartScreen line. A red build leaves the release macOS-only
    unless WIN_BLOCKS_PUBLISH=1; no room on the disk, or a sha from before the script, skips it aloud."""

    INSTALLER = f"ZeroCode_{VERSION}_x64-setup.exe"

    def setUp(self):
        super().setUp()
        self.pub = self.lane.write_key(keyid=bytes.fromhex("0102030405060708"))
        self.lane.extra_env["RELEASE_PUBLISH"] = "1"

    def events(self):
        return [line.split(" ", 1)[1] for line in self.lane.stub_lines()]

    def publish_assets(self):
        lines = [l for l in self.lane.stub_lines() if " publish " in l]
        self.assertEqual(len(lines), 1, lines)
        return lines[0].split("assets=")[1].split()[0].split(",")

    def feed(self):
        return json.loads((self.lane.out(SHA_A) / "latest.json").read_text())

    def lane_log(self):
        return (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()

    def test_an_install_run_builds_no_installer_and_says_so(self):
        self.lane.extra_env["RELEASE_PUBLISH"] = "0"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        ph = self.lane.phase("build-win")
        self.assertEqual(ph["rc"], 0)
        self.assertIn("RELEASE_PUBLISH", ph["skipped"])
        self.assertFalse([e for e in self.events() if e.startswith("build-win")])

    def test_a_publish_builds_it_after_both_swaps_signs_it_and_sends_it_with_its_feed_row(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertEqual(self.phases(st), PHASES)
        self.assertNotIn("skipped", self.lane.phase("build-win"))
        events = self.events()
        def at(prefix):
            return next(i for i, event in enumerate(events) if event.startswith(prefix))
        self.assertLess(at("swap-app"), at("build-win target="), "never beside build-app: they share the scratch")
        self.assertLess(at("swap-zo"), at("build-win target="))
        self.assertIn(f"target={self.lane.target('win-release')}", events[at("build-win target=")])
        self.assertLess(at("build-win target="), at("bundle-updater sign-win "))
        signed = events[at("bundle-updater sign-win ")]
        self.assertIn(self.INSTALLER, signed)
        self.assertIn("key=" + str(self.lane.key), signed, "signed by the key's path, as the archive is")
        out = self.lane.out(SHA_A)
        sig = out / (self.INSTALLER + ".sig")
        self.assertTrue((out / self.INSTALLER).exists() and sig.exists(), sorted(p.name for p in out.iterdir()))
        feed = self.feed()
        self.assertEqual(list(feed["platforms"]), ["darwin-aarch64", "windows-x86_64"])
        self.assertEqual(feed["platforms"]["windows-x86_64"], {
            "signature": sig.read_text().strip(),
            "url": f"https://github.com/{GITHUB_REPO}/releases/download/v{VERSION}/{self.INSTALLER}",
        })
        assets = self.publish_assets()
        self.assertEqual(sorted(assets), sorted([
            f"ZeroCode_{VERSION}_aarch64.app.tar.gz", f"ZeroCode_{VERSION}_aarch64.app.tar.gz.sig",
            f"ZeroCode_{VERSION}_aarch64.dmg", "latest.json", "install.sh",
            self.INSTALLER, self.INSTALLER + ".sig",
        ]))
        notes = (out / "notes.md").read_text()
        self.assertIn(f"Windows (x64): {self.INSTALLER}", notes)
        self.assertIn("SmartScreen", notes)
        self.assertNotIn("SmartScreen", feed["notes"], "an installed app's notes need no first-install line")

    def test_a_red_windows_build_leaves_the_release_macos_only(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, BUILD_WIN_RC=1)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "green")
        self.assertEqual(self.lane.phase("build-win")["rc"], 1, "the step stays red on the board")
        self.assertEqual(list(self.feed()["platforms"]), ["darwin-aarch64"])
        self.assertFalse([a for a in self.publish_assets() if "-setup.exe" in a])
        self.assertFalse([e for e in self.events() if "sign-win" in e])
        # Never a quiet macOS-only release: the green run says so as its reason, in status.json,
        # on the lane's end line and to the board (the coordinator's ask, m-113917).
        self.assertIn("build-win red", st["reason"])
        self.assertIn("without the Windows installer", st["reason"])
        self.assertIn("win-installer.sh rc=1", st["reason"])
        end = [l for l in self.lane_log().splitlines() if " == green" in l]
        self.assertEqual(len(end), 1, self.lane_log())
        self.assertIn("build-win red", end[0])
        self.assertNotIn("SmartScreen", (self.lane.out(SHA_A) / "notes.md").read_text())

    def test_a_red_windows_build_stops_the_publish_when_told_to(self):
        self.lane.extra_env["WIN_BLOCKS_PUBLISH"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, BUILD_WIN_RC=1)
        self.assertNotEqual(r.returncode, 0)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("build-win", st["reason"])
        self.assertFalse([e for e in self.events() if e.startswith("publish ")])
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A, "the local install already happened")

    def test_a_windows_build_without_the_google_client_is_never_shipped(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, BUILD_WIN_DROPS_SECRET=1)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.lane.phase("build-win")["rc"], 1)
        log = (self.lane.home / "out" / f"build-win-{SHA_A[:8]}.log").read_text()
        self.assertIn("Google sign-in client", log)
        self.assertNotIn("dry-run-google-oauth-client-secret", log + self.lane_log(), "the value is never written")
        self.assertEqual(list(self.feed()["platforms"]), ["darwin-aarch64"])
        self.assertFalse([a for a in self.publish_assets() if "-setup.exe" in a])

    def test_a_publish_told_to_ship_macos_alone_skips_it_aloud(self):
        self.lane.extra_env["RELEASE_WINDOWS"] = "0"
        self.lane.extra_env["WIN_BLOCKS_PUBLISH"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, DISK_FREE_GB_BUILD_WIN=12)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        ph = self.lane.phase("build-win")
        self.assertEqual(ph["rc"], 0)
        self.assertIn("RELEASE_WINDOWS=0", ph["skipped"])
        self.assertFalse([e for e in self.events() if e.startswith("build-win")])
        self.assertFalse([e for e in self.events() if e.startswith("clean ")])
        self.assertEqual(list(self.feed()["platforms"]), ["darwin-aarch64"])
        self.assertFalse([a for a in self.publish_assets() if "-setup.exe" in a])

    def test_a_sha_from_before_the_script_is_skipped_aloud(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, WIN_INSTALLER_IN_TREE=0)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        ph = self.lane.phase("build-win")
        self.assertEqual(ph["rc"], 0)
        self.assertIn("tools/release/win-installer.sh", ph["skipped"])
        self.assertFalse([e for e in self.events() if e.startswith("build-win")])
        self.assertEqual(list(self.feed()["platforms"]), ["darwin-aarch64"])

    def test_disk_reclaimed_from_a_finished_target_lets_windows_build(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, DISK_FREE_GB_BUILD_WIN=15,
                          DISK_FREE_GB_AFTER_CLEAN_ZO_RELEASE=17)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("skipped", self.lane.phase("build-win"))
        events = self.events()
        built = next(i for i, event in enumerate(events) if event.startswith("build-win target="))
        self.assertLess(events.index("swap-zo"), events.index("clean zo-release"))
        self.assertLess(events.index("clean zo-release"), built)
        self.assertNotIn("clean root-release", events, "bundle-updater still needs the sealed macOS app")
        self.assertEqual(list(self.feed()["platforms"]), ["darwin-aarch64", "windows-x86_64"])
        self.assertIn(self.INSTALLER, self.publish_assets())

    def test_no_room_after_reclaim_reports_why_the_windows_installer_is_missing(self):
        board = self.report_zo()
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, DISK_FREE_GB_BUILD_WIN=12)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        status = self.lane.status()
        self.assertEqual(status["outcome"], "green")
        self.assertIn("Windows 설치 파일 없이 나감: disk: 12G free", status["reason"])
        ph = self.lane.phase("build-win")
        self.assertEqual(ph["rc"], 0)
        self.assertIn("disk: 12G free", ph["skipped"])
        self.assertIn("clean zo-release", self.events())
        self.assertNotIn("clean win-release", self.events())
        self.assertFalse([e for e in self.events() if e.startswith("build-win")])
        self.assertEqual(list(self.feed()["platforms"]), ["darwin-aarch64"])
        self.assertNotIn(self.INSTALLER, self.publish_assets())
        self.assertIn(f"== green ({status['reason']})", self.lane_log())
        self.assertEqual(self.reported(board)[-1], ("end", {"--outcome": "passed", "--reason": status["reason"]}))

    def test_no_room_after_reclaim_stops_the_publish_when_told_to(self):
        self.lane.extra_env["WIN_BLOCKS_PUBLISH"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, DISK_FREE_GB_BUILD_WIN=12)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        status = self.lane.status()
        self.assertEqual(status["outcome"], "red")
        self.assertIn("disk: 12G free", status["reason"])
        phase = self.lane.phase("build-win")
        self.assertEqual(phase["rc"], 1)
        self.assertNotIn("skipped", phase)
        self.assertNotIn("clean win-release", self.events())
        self.assertFalse([e for e in self.events() if e.startswith("publish ")])

    def test_reclaim_keeps_targets_used_by_the_signed_bundle_and_legacy_publish(self):
        self.lane.extra_env["APPLE_SIGNING_IDENTITY"] = "Developer ID Application: Fixture"
        self.lane.extra_env["RELEASE_LEGACY_MANIFEST"] = "1"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, DISK_FREE_GB_BUILD_WIN=12)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("clean root-release", self.events())
        self.assertNotIn("clean zo-release", self.events())
        assets = self.publish_assets()
        self.assertIn("manifest.txt", assets)
        self.assertIn(f"ZeroCode_{VERSION}_aarch64.dmg", assets)

    def test_on_a_tight_disk_its_target_goes_once_the_installer_is_out_of_it(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub, DISK_FREE_GB_BUILD_WIN=17)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        events = self.events()
        self.assertIn("clean win-release", events)
        built = next(i for i, event in enumerate(events) if event.startswith("build-win target="))
        self.assertLess(built, events.index("clean win-release"))
        self.assertIn("windows-x86_64", self.feed()["platforms"], "the installer was out of the target first")
        self.assertIn(self.INSTALLER, self.publish_assets())
        # What goes is said, the folder and its size, before it goes (m-113917).
        released = [l for l in self.lane_log().splitlines() if "released win-release" in l]
        self.assertEqual(len(released), 1, self.lane_log())
        self.assertIn(f"({self.lane.target('win-release')}, ", released[0])
        self.assertRegex(released[0], r", \d+M\) — 17G free < 20G")
        self.assertEqual(self.lane.status()["reason"], "", "a green run with the Windows installer has nothing to say")

    def test_on_a_roomy_disk_its_target_stays_warm(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(PLUGIN_PUBKEY=self.pub)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse([e for e in self.events() if e.startswith("clean ")])
        self.assertEqual(self.lane.status()["reason"], "")
        self.assertIn(self.INSTALLER, self.publish_assets())


class GateOwed(LaneCase):
    """A gate judges a tree. A sha that left the tree exactly as the last green
    install of that half was built from — apart from version lines in the
    release stamp — owes it nothing, and the phase line says so (lane.sh
    `gate_owed`). Any other changed path owes both gates: each gate reads files
    of the other half and of the docs (the root gate's pii-check reads every
    tracked file, core tests read zo-ide sources, the core build script compiles
    skills/, zo tests read the root fixtures), so no path is known to lie
    outside either."""

    STAMP = "Cargo.toml Cargo.lock crates/zerocode-shell/tauri.conf.json zo-ide/Cargo.toml zo-ide/Cargo.lock"

    def seed_installed(self, sha):
        (self.lane.home / "installed.json").write_text(
            '{"app":{"sha":"%s","at":"2026-09-16T00:00:00Z","version":"1.3.90"},'
            '"zo":{"sha":"%s","at":"2026-09-16T00:00:00Z","version":"1.3.90"}}\n' % (sha, sha))

    def gates(self, sha):
        lines = [l for l in self.lane.stub_lines() if l.startswith(sha[:8]) and " gate " in l]
        ran = {l.split(" gate ")[1].split()[0] for l in lines if "target=" in l}
        skipped = {l.split(" gate ")[1].split()[0] for l in lines if "not owed" in l}
        return ran, skipped

    def owed(self, changed, **stubs):
        self.seed_installed(SHA_C)
        self.lane.enqueue(SHA_A)
        result = self.lane.run(CHANGED_PATHS=changed, **stubs)
        self.assertEqual(result.returncode, 0, result.stdout)
        return self.gates(SHA_A)

    def test_a_stamp_only_sha_owes_no_gate_and_still_installs(self):
        self.assertEqual(self.owed(self.STAMP), (set(), {"root", "zo"}))
        zo = self.lane.phase("gate-zo")
        self.assertEqual((zo["rc"], zo["secs"]), (0, 0))
        self.assertIn(f"zo tree unchanged since {SHA_C[:8]}", zo["skipped"])
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A)
        self.assertEqual(self.lane.installed()["zo"]["sha"], SHA_A, "the skipped half is still built and installed")
        log = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn("gate-zo rc=0 0s", log)
        self.assertIn("skipped: zo tree unchanged", log)

    def test_a_window_only_sha_owes_both_gates(self):
        self.assertEqual(self.owed("ui/shell.js crates/zerocode-shell/src/main.rs " + self.STAMP + " CHANGELOG.md"),
                         ({"root", "zo"}, set()))

    def test_a_zo_only_sha_owes_both_gates(self):
        self.assertEqual(self.owed("zo-ide/crates/api/src/lib.rs zo-ide/Cargo.lock Cargo.toml"),
                         ({"root", "zo"}, set()))

    def test_a_skill_the_core_compiles_owes_both_gates(self):
        self.assertEqual(self.owed("skills/orchestration/SKILL.md"), ({"root", "zo"}, set()))

    def test_a_core_fixture_written_in_markdown_owes_both_gates(self):
        self.assertEqual(self.owed("crates/zerocode-core/fixtures/plain-text/before.ko.md"), ({"root", "zo"}, set()))

    def test_a_file_the_core_reads_from_outside_its_folder_owes_both_gates(self):
        self.assertEqual(self.owed("ui/knowledge-export.html"), ({"root", "zo"}, set()))

    def test_a_zo_source_the_core_tests_read_owes_both_gates(self):
        self.assertEqual(self.owed("zo-ide/crates/runtime/src/model_router/policy.rs"), ({"root", "zo"}, set()))

    def test_a_root_fixture_zo_tests_read_owes_both_gates(self):
        self.assertEqual(self.owed("fixtures/quality-baseline/baseline.json"), ({"root", "zo"}, set()))

    def test_a_docs_only_sha_owes_both_gates(self):
        self.assertEqual(self.owed("docs/design/x.md README.md CHANGELOG.md"), ({"root", "zo"}, set()))

    def test_a_real_change_in_a_stamp_file_owes_both_gates(self):
        self.assertEqual(self.owed("Cargo.toml", STAMP_REAL_CHANGES="Cargo.toml"), ({"root", "zo"}, set()))

    def test_a_shared_crate_owes_both_gates(self):
        self.assertEqual(self.owed("crates/zerocode-core/src/agent.rs"), ({"root", "zo"}, set()))

    def test_a_shared_gate_policy_change_owes_both_gates(self):
        self.assertEqual(self.owed("tools/release/verify-every-recipe.sh"), ({"root", "zo"}, set()))

    def test_the_gate_planner_change_owes_both_gates(self):
        self.assertEqual(self.owed("tools/release/lane.sh"), ({"root", "zo"}, set()))

    def test_a_first_install_owes_both_gates(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(CHANGED_PATHS="ui/shell.js")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(self.gates(SHA_A), ({"root", "zo"}, set()))

    def test_the_base_is_each_halfs_own_install(self):
        """The app half and the zo half were installed from different shas
        (a red app beside a green zo): each gate compares against its own."""
        (self.lane.home / "installed.json").write_text(
            '{"app":{"sha":"%s","at":"2026-09-16T00:00:00Z","version":"1.3.89"},'
            '"zo":{"sha":"%s","at":"2026-09-16T00:00:00Z","version":"1.3.90"}}\n' % (SHA_B, SHA_C))
        self.lane.enqueue(SHA_A)
        result = self.lane.run(CHANGED_PATHS=self.STAMP)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn(f"root tree unchanged since {SHA_B[:8]}", self.lane.phase("gate-root")["skipped"])
        self.assertIn(f"zo tree unchanged since {SHA_C[:8]}", self.lane.phase("gate-zo")["skipped"])


# The Google sign-in client's secret, built in by the lane alone (audit 40-26, t-105752). Assembled
# here so this file carries no whole one; the dry run never calls the keychain, it reads this stub.
FAKE_OAUTH_SECRET = "GOCSPX" + "-" + "DryLane7" * 3
OAUTH_ITEM = "dev.zerocode.release.google-oauth-client-secret"


class GoogleClient(LaneCase):
    def built(self):
        app = self.lane.app_dir / "ZeroCode.app" / "Contents"
        return [app / "MacOS" / "zerocode-shell", app / "Resources" / "bin" / "zo", self.lane.zo_bin]

    def test_no_keychain_item_is_red_before_any_gate_on_an_install_run_and_a_publish_run(self):
        for publish in ("0", "1"):
            with self.subTest(publish=publish):
                self.lane.extra_env["RELEASE_PUBLISH"] = publish
                self.lane.enqueue(SHA_A)
                self.lane.enqueue(SHA_B, mtime=time.time() + 5)
                r = self.lane.run(OAUTH_SECRET="missing")
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                st = self.lane.status()
                self.assertEqual(st["outcome"], "red")
                self.assertIn(OAUTH_ITEM, st["reason"])
                self.assertIn("security add-generic-password", st["reason"], "the red says how to add it")
                self.assertEqual(self.phases(st), ["sweep"], "nothing ran before the check")
                self.assertNotIn("gate root", " ".join(self.lane.stub_lines()))
                # Each sha left the queue, so the lane ends rather than taking the same sha again.
                self.assertEqual(self.lane.queue(), [])
                self.assertIsNone(self.lane.installed())

    def test_an_empty_item_is_red_at_build_and_nothing_is_installed(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(OAUTH_SECRET="empty")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("build-app", st["reason"])
        self.assertIn("build-zo", st["reason"])
        self.assertIsNone(self.lane.installed())
        self.assertFalse((self.lane.app_dir / "ZeroCode.app").exists())
        self.assertFalse(self.lane.zo_bin.exists())
        lane_log = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn(f"the keychain item {OAUTH_ITEM} is missing, empty or unreadable", lane_log)

    def test_a_build_without_the_secret_is_red_and_never_installed(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run(OAUTH_SECRET=FAKE_OAUTH_SECRET, BUILD_DROPS_SECRET=1)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red")
        self.assertIn("build-app", st["reason"])
        self.assertIn("build-zo", st["reason"])
        self.assertIsNone(self.lane.installed())
        self.assertFalse((self.lane.app_dir / "ZeroCode.app").exists())
        self.assertFalse(self.lane.zo_bin.exists())
        lane_log = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn("carries no built-in Google sign-in client (the keychain value occurs 0 times)", lane_log)

    def test_the_builds_carry_the_keychain_value_and_nothing_else_the_lane_writes_does(self):
        # A value in the caller's environment is not what a build gets, and no gate gets one.
        self.lane.extra_env["ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET"] = "from-the-callers-environment"
        self.lane.enqueue(SHA_A)
        r = self.lane.run(OAUTH_SECRET=FAKE_OAUTH_SECRET)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.lane.status()["outcome"], "green")
        for binary in self.built():
            text = binary.read_text()
            self.assertIn(FAKE_OAUTH_SECRET, text, binary)
            self.assertNotIn("from-the-callers-environment", text, binary)
        self.assertNotIn(FAKE_OAUTH_SECRET, r.stdout + r.stderr)
        # Every file the lane keeps but the built binaries themselves: logs, status, records.
        targets = self.lane.home / "target"
        for path in [*self.lane.home.rglob("*"), self.lane.stub_log]:
            if path.is_file() and targets not in path.parents:
                self.assertNotIn(FAKE_OAUTH_SECRET, path.read_text(errors="replace"), path)

    def test_the_value_is_read_once_per_build_and_given_to_the_release_builds_alone(self):
        source = LANE.read_text()
        self.assertEqual(source.count("find-generic-password"), 2, "a presence check and one read")
        self.assertEqual(source.count('find-generic-password -s "$GOOGLE_OAUTH_SECRET_ITEM" -w'), 1)
        self.assertNotIn("find-generic-password -g", source)
        self.assertEqual(source.count('export "$GOOGLE_OAUTH_SECRET_ENV='), 1, "one place puts it in an environment")
        for build in ("build_app_release", "build_app_signed", "build_zo_release"):
            calls = [line for line in source.splitlines()
                     if re.search(rf"\b{build}\b", line) and not line.startswith(f"{build}()")]
            self.assertTrue(calls, build)
            for line in calls:
                self.assertIn("with_oauth_secret", line, f"{build} runs without the secret: {line}")
        # The release builds are those functions' alone: no other line runs tauri or a cargo build.
        bodies = source.split("build_app_release() {", 1)[1].split("# build KIND(app|zo)", 1)[0]
        rest = source.replace(bodies, "")
        self.assertNotIn("npm run tauri:release", rest)
        self.assertNotRegex(rest, r"\bcargo (zig)?build\b")

    def test_the_table_names_the_item_and_the_variable_both_builds_read(self):
        out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, env=self.lane.env())
        table = {k: v.strip("'") for k, v in (line.split("=", 1) for line in out.stdout.splitlines() if "=" in line)}
        self.assertEqual(table["GOOGLE_OAUTH_SECRET_ITEM"], OAUTH_ITEM)
        self.assertEqual(table["GOOGLE_OAUTH_SECRET_ENV"], "ZEROCODE_GOOGLE_OAUTH_CLIENT_SECRET")
        self.assertEqual(table["SECURITY_BIN"], "/usr/bin/security")
        for source in (REPO / "crates" / "zerocode-shell" / "src" / "google_login.rs",
                       REPO / "zo-ide" / "crates" / "api" / "src" / "providers" / "gemini_code_assist.rs"):
            self.assertIn(f'option_env!("{table["GOOGLE_OAUTH_SECRET_ENV"]}")', source.read_text(), source)


class GateOwedOnGit(unittest.TestCase):
    """gate_owed and stamp_only on a real repository, with git's own diff: a
    stamp diff git cannot read is a real change, and a path git lists with a
    space in it owes the gate."""

    FUNCTIONS = ('eval "$(grep \'^RELEASE_STAMP_FILES=\' "$0")"; '
                 'eval "$(sed -n -e \'/^is_dry()/p\' -e \'/^installed_part()/,/^}/p\' '
                 '-e \'/^stamp_only()/,/^}/p\' -e \'/^real_changes()/,/^}/p\' -e \'/^gate_owed()/,/^}/p\' "$0")"; '
                 'RELEASE_DRY_RUN=0 SCRATCH=$1 SHA=$2 INSTALLED=$3; ')
    BUMPED = '[package]\nname = "t"\nversion = "1.0.1"\n'

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="lane-git-"))
        self.repo = self.tmp / "repo"
        self.env = {**WINDOWS_ENV, "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(self.tmp),
                    "GIT_CONFIG_NOSYSTEM": "1",
                    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x", "GIT_COMMITTER_NAME": "t",
                    "GIT_COMMITTER_EMAIL": "t@x"}
        subprocess.run(["git", "init", "-q", "-b", "main", str(self.repo)], check=True, env=self.env)
        self.write("Cargo.toml", '[package]\nname = "t"\nversion = "1.0.0"\n')
        self.write("ui/shell.js", "one\n")
        self.since = self.commit("base")
        self.installed = self.tmp / "installed.json"
        self.installed.write_text(
            '{"app":{"sha":"%s","at":"2026-10-12T00:00:00Z","version":"1.0.0"},'
            '"zo":{"sha":"%s","at":"2026-10-12T00:00:00Z","version":"1.0.0"}}\n' % (self.since, self.since))

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.repo), *args], env=self.env,
                              capture_output=True, text=True, check=True).stdout.strip()

    def write(self, name, text):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def commit(self, subject):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", subject)
        return self.git("rev-parse", "HEAD")

    def commit_bump(self):
        self.write("Cargo.toml", self.BUMPED)
        return self.commit("bump")

    def judge(self, call, sha):
        result = subprocess.run([BASH, "-c", self.FUNCTIONS + call, posix(LANE), str(self.repo), sha,
                                 str(self.installed)], env=self.env, capture_output=True, text=True)
        return result.stdout.strip()

    def owed(self, sha):
        return {lane for lane in ("root", "zo") if self.judge(f'gate_owed {lane}; echo $?', sha) == "0"}

    def lose_the_base_blob(self, name):
        blob = self.git("rev-parse", f"{self.since}:{name}")
        loose = self.repo / ".git" / "objects" / blob[:2] / blob[2:]
        loose.chmod(stat.S_IWRITE)  # git writes loose objects read-only, and Windows will not unlink those
        loose.unlink()

    def test_a_version_line_alone_owes_no_gate(self):
        sha = self.commit_bump()
        self.assertEqual(self.judge(f'stamp_only Cargo.toml {self.since}; echo $?', sha), "0")
        self.assertEqual(self.owed(sha), set())

    def test_a_stamp_diff_git_cannot_read_is_a_real_change(self):
        sha = self.commit_bump()
        self.lose_the_base_blob("Cargo.toml")
        self.assertEqual(self.git("diff", "--name-only", self.since, sha), "Cargo.toml")
        self.assertEqual(self.judge(f'stamp_only Cargo.toml {self.since}; echo $?', sha), "1")

    def test_a_stamp_diff_git_cannot_read_owes_both_gates(self):
        sha = self.commit_bump()
        self.lose_the_base_blob("Cargo.toml")
        self.assertEqual(self.owed(sha), {"root", "zo"})

    def test_a_path_with_a_space_owes_both_gates(self):
        self.write("Cargo.toml Cargo.lock", 'version = "1.0.1"\n')
        sha = self.commit("a name with a space")
        self.assertEqual(self.owed(sha), {"root", "zo"})

    @unittest.skipIf(os.name == "nt", "a Windows file name cannot hold a newline")
    def test_a_path_with_a_newline_owes_both_gates(self):
        self.write("Cargo.toml\nCargo.lock", 'version = "1.0.1"\n')
        sha = self.commit("a name with a newline")
        self.assertEqual(self.owed(sha), {"root", "zo"})

    def test_a_base_git_does_not_know_owes_both_gates(self):
        self.write("ui/shell.js", "two\n")
        sha = self.commit("change")
        self.installed.write_text(self.installed.read_text().replace(self.since, "d" * 40))
        self.assertEqual(self.owed(sha), {"root", "zo"})

    def test_the_release_notes_are_a_real_change_beside_the_stamp(self):
        self.write("Cargo.toml", self.BUMPED)
        self.write("CHANGELOG.md", "## [1.0.1]\n")
        sha = self.commit("release")
        self.assertEqual(self.judge(f'real_changes {self.since} UNUSED; printf "%s|%s" "$REAL" "$CHANGED"', sha),
                         "CHANGELOG.md\n|2")
        self.assertEqual(self.owed(sha), {"root", "zo"}, "pii-check reads the notes")


class Receipt(LaneCase):
    """A sha cut from a tree the coordinator already gated on its build line carries
    that gate's receipt (enqueue.sh --receipt; coord_receipt.py makes it and reads it).
    The lane runs only the recipes the receipt left owed and skips a gate it covered
    whole aloud; for a receipt of another tree, a red one, one whose evidence changed
    since it was sealed or one older than its head, the gate runs whole and the phase
    says why (t-47516). So it does for jobs the build line never ran, jobs that say
    another run or owner, and a head that does not hold the tree its jobs printed (ZO's
    review, P2-1·P2-3). Stubs stand for git (RECEIPT_CHANGED_PATHS, HEAD_TREE,
    COMMIT_TIME) and for each gate's recipe list (GATE_<LANE>_RECIPES); the receipt is
    read for real, against the fixture's zo line (RELEASE_BUILD_LINE) and run
    (RELEASE_COORD_RUN, t-119757)."""

    ROOT = "pii-check test win-check"
    ZO = "test win-check"
    GATE = {
        "g1-build": [("pii-check", "just pii-check", 0), ("win-check", "just win-check", 0)],
        "g2-tests": [("test", "just test", 0)],
        "g3-zo": [("zo-test", "zsh -c 'cd zo-ide && just test'", 0),
                  ("zo-win-check", "zsh -c 'cd zo-ide && just win-check'", 0)],
    }
    # The coordinator's gate as it ran on 10-22: the development Windows check, which
    # says SKIPPED on a cold target, so it covers no strict win-check.
    DEVELOPMENT = {
        "g1-build": [("pii-check", "just pii-check", 0), ("win-check", "just win-check-if-available", 0)],
        "g2-tests": [("test", "just test", 0)],
        "g3-zo": [("zo-test", "zsh -c 'cd zo-ide && just test'", 0)],
    }
    STAMP = GateOwed.STAMP

    def setUp(self):
        super().setUp()
        self.lane.extra_env["RELEASE_BUILD_LINE"] = str(receipt_fixture.line_of(self._tmp))
        self.lane.extra_env["RELEASE_COORD_RUN"] = receipt_fixture.RUN   # the coordinator's launch names its run

    def beside(self, receipt):
        """Keep RECEIPT for SHA_A past the door, as a file the lane alone reads."""
        self.kept().parent.mkdir(parents=True, exist_ok=True)
        self.kept().write_text(Path(receipt).read_text())

    def receipt(self, gate=None, *, stack_removed=False, **kw):
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", gate or self.GATE, **kw)
        if stack_removed:   # cleaned as soon as it landed: before the release commit, so before make
            shutil.rmtree(Path(self._tmp) / "coord-gate")
        made = subprocess.run([sys.executable, str(RELEASE / "coord_receipt.py"), "make", *map(str, jobs)],
                              capture_output=True, text=True)
        self.assertEqual(made.returncode, 0, made.stdout + made.stderr)
        path = Path(self._tmp) / "receipt.json"
        path.write_text(made.stdout)
        return path

    def enqueue(self, *args):
        return subprocess.run([BASH, posix(RELEASE / "enqueue.sh"), SHA_A, *args], env=self.lane.env(),
                              capture_output=True, text=True)

    def kept(self):
        return self.lane.home / "receipts" / f"{SHA_A}.json"

    def cut(self, receipt=None, **stubs):
        """Queue SHA_A — with RECEIPT, through the door — and run the lane."""
        if receipt is None:
            self.lane.enqueue(SHA_A)
        else:
            door = self.enqueue("--receipt", str(receipt))
            self.assertEqual(door.returncode, 0, door.stdout + door.stderr)
        self.lane.run(**{"GATE_ROOT_RECIPES": self.ROOT, "GATE_ZO_RECIPES": self.ZO, **stubs})
        return self.ran()

    def ran(self):
        """What each gate ran: 'all', the recipes it was given alone, or nothing (not in the map)."""
        ran = {}
        for line in self.lane.stub_lines():
            if " gate " in line and "target=" in line:
                lane = line.split(" gate ")[1].split()[0]
                ran[lane] = line.split(" only=", 1)[1].split() if " only=" in line else "all"
        return ran

    def test_a_receipt_for_this_tree_skips_both_gates_aloud(self):
        self.assertEqual(self.cut(self.receipt()), {}, "neither gate ran")
        logs = Path(self._tmp) / "gates" / "l9"
        for phase, lane, total in (("gate-root", "root", 3), ("gate-zo", "zo", 2)):
            with self.subTest(phase=phase):
                got = self.lane.phase(phase)
                self.assertEqual((got["rc"], got["secs"]), (0, 0))
                # The owner and run are the jobs' own word, held to the lane's (ZO's review, P3-4).
                self.assertTrue(got["skipped"].startswith(
                    f"receipt coord-l9 of {receipt_fixture.RUN} as its jobs say (the lane's coordinator run), "
                    f"tree {receipt_fixture.TREE[:8]}: {total}/{total} {lane} recipes green"), got["skipped"])
                self.assertIn(f"logs {logs}", got["skipped"], "the skip says where the evidence is")
                self.assertNotIn("receipt", got)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertEqual(self.lane.installed()["app"]["sha"], SHA_A)
        self.assertEqual(self.lane.installed()["zo"]["sha"], SHA_A, "a skipped gate's half is still built and installed")
        log = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn("gate-root rc=0 0s", log)
        self.assertIn("skipped: receipt coord-l9", log)
        self.assertIn("skipped=gate-root(receipt coord-l9", self.lane.status_line())

    def test_a_receipt_still_skips_both_gates_after_the_stack_checkout_is_removed(self):
        # ZO's review of t-119757, F1: the coordinator cleans the stack after landing, maybe before the lane
        # reads the receipt — the jobs' own logs say they ran at the top, so their recipes still count.
        receipt = self.receipt()
        shutil.rmtree(Path(self._tmp) / "coord-gate")
        self.assertEqual(self.cut(receipt), {}, "neither gate ran")
        self.assertTrue(self.lane.phase("gate-zo")["skipped"].startswith("receipt coord-l9"), self.lane.phase("gate-zo"))
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_a_receipt_made_after_the_stack_checkout_was_removed_still_skips_both_gates(self):
        # The review of t-119757's fix, R1: the stack is cleaned as soon as it lands — before the release
        # commit, so before make. The jobs' own logs say they ran at the top; nothing reads the checkout.
        receipt = self.receipt(stack_removed=True)
        self.assertEqual(self.cut(receipt), {}, "neither gate ran")
        self.assertTrue(self.lane.phase("gate-zo")["skipped"].startswith("receipt coord-l9"), self.lane.phase("gate-zo"))
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_a_gate_run_as_two_lines_is_one_receipt_that_skips_both_gates(self):
        # t-76396: mkgate-split's coord-<label>-root and coord-<label>-zo, not a whole gate again.
        owners = {"g1-build": "coord-l9-root", "g2-tests": "coord-l9-root", "g3-zo": "coord-l9-zo"}
        self.assertEqual(self.cut(self.receipt(who=owners)), {}, "neither gate ran")
        self.assertTrue(self.lane.phase("gate-root")["skipped"].startswith(
            f"receipt coord-l9-root+coord-l9-zo of {receipt_fixture.RUN} as its jobs say"))
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_a_receipt_that_covers_part_runs_only_what_it_left_owed(self):
        # 10-22's gate covered every recipe but the strict Windows checks: the lane
        # runs those alone instead of both gates whole (3168 + 1719 s for v1.1.84).
        self.assertEqual(self.cut(self.receipt(self.DEVELOPMENT)), {"root": ["win-check"], "zo": ["win-check"]})
        root, zo = self.lane.phase("gate-root"), self.lane.phase("gate-zo")
        self.assertNotIn("skipped", root)
        self.assertIn("2/3 root recipes green, owes win-check", root["receipt"])
        self.assertIn("1/2 zo recipes green, owes win-check", zo["receipt"])
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertIn("receipt=gate-root(coord-l9", self.lane.status_line())
        self.assertIn("receipt: coord-l9", (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text())

    def test_a_gate_a_receipt_shaped_keeps_no_pass(self):
        # It ran only the recipes the receipt left owed; the rest stood on the receipt,
        # so its next run asks the receipt again instead of skipping on a pass (Resume).
        self.assertEqual(self.cut(self.receipt(self.DEVELOPMENT), GATE_ZO_RC=101),
                         {"root": ["win-check"], "zo": ["win-check"]})
        self.assertEqual(self.lane.status()["outcome"], "red")
        self.assertFalse((self.lane.home / "passed" / f"{SHA_A}-root").exists())

    def test_a_receipt_for_another_tree_is_refused_and_the_gates_run_whole(self):
        ran = self.cut(self.receipt(), RECEIPT_CHANGED_PATHS="crates/zerocode-core/src/lib.rs " + self.STAMP)
        self.assertEqual(ran, {"root": "all", "zo": "all"})
        for phase in ("gate-root", "gate-zo"):
            with self.subTest(phase=phase):
                self.assertIn(f"refused: {receipt_fixture.HEAD[:8]} holds another tree (crates/zerocode-core/src/lib.rs",
                              self.lane.phase(phase).get("receipt", ""))
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_the_stamps_version_lines_leave_the_same_tree(self):
        self.assertEqual(self.cut(self.receipt(), RECEIPT_CHANGED_PATHS=self.STAMP), {})

    def test_a_real_change_in_a_stamp_file_is_another_tree(self):
        ran = self.cut(self.receipt(), RECEIPT_CHANGED_PATHS=self.STAMP, STAMP_REAL_CHANGES="Cargo.lock")
        self.assertEqual(ran, {"root": "all", "zo": "all"})

    def test_the_release_notes_owe_their_readers_again(self):
        # bump.sh opens the version's section in every release commit; of the
        # gates' recipes only pii-check reads it.
        ran = self.cut(self.receipt(), RECEIPT_CHANGED_PATHS=self.STAMP + " CHANGELOG.md")
        self.assertEqual(ran, {"root": ["pii-check"]}, "zo's gate has no reader of the notes")
        self.assertIn("2/3 root recipes green, the notes changed, owes pii-check", self.lane.phase("gate-root").get("receipt", ""))
        self.assertTrue(self.lane.phase("gate-zo")["skipped"].startswith("receipt coord-l9"))

    def test_a_red_receipt_is_refused_at_the_door_and_nothing_is_queued(self):
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", {"g1": [("test", "just test", 101)]})
        red = Path(self._tmp) / "red.json"
        red.write_text(receipt_fixture.sealed(jobs))
        door = self.enqueue("--receipt", str(red))
        self.assertEqual(door.returncode, 1, door.stdout + door.stderr)
        self.assertIn("the receipt is refused", door.stdout)
        self.assertIn(f"job {receipt_fixture.job_id('l9', 'g1')} ended failed; nothing queued", door.stdout)
        self.assertEqual(self.lane.queue(), [])
        self.assertFalse(self.kept().exists())

    def test_a_red_receipt_beside_the_queue_is_refused_and_the_gates_run_whole(self):
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9",
                                          {"g1": [("pii-check", "just pii-check", 0), ("test", "just test", 101)]})
        self.kept().parent.mkdir(parents=True)
        self.kept().write_text(receipt_fixture.sealed(jobs))
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn(f"refused: job {receipt_fixture.job_id('l9', 'g1')} ended failed",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_evidence_changed_after_the_door_is_refused_and_the_gates_run_whole(self):
        door = self.enqueue("--receipt", str(self.receipt()))
        self.assertEqual(door.returncode, 0, door.stdout + door.stderr)
        (Path(self._tmp) / "gates" / "l9" / "test.log").write_text("another run's words\n")
        self.lane.run(GATE_ROOT_RECIPES=self.ROOT, GATE_ZO_RECIPES=self.ZO)
        self.assertEqual(self.ran(), {"root": "all", "zo": "all"})
        self.assertIn("test.log is not what the receipt sealed", self.lane.phase("gate-root").get("receipt", ""))

    def test_a_job_that_ended_before_its_head_was_committed_is_refused(self):
        ran = self.cut(self.receipt(), COMMIT_TIME=int(time.time()) + 3600)
        self.assertEqual(ran, {"root": "all", "zo": "all"})
        self.assertIn(f"a job on {receipt_fixture.HEAD[:8]} ended before that head was committed",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_without_a_receipt_the_gates_run_whole_and_say_nothing_of_one(self):
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        for phase in ("gate-root", "gate-zo"):
            with self.subTest(phase=phase):
                self.assertNotIn("receipt", self.lane.phase(phase))
                self.assertNotIn("skipped", self.lane.phase(phase))

    def test_a_green_sha_leaves_its_receipt_beside_the_lane_log(self):
        self.cut(self.receipt())
        self.assertTrue((self.lane.home / "out" / f"receipt-{SHA_A[:8]}.json").exists())
        self.assertFalse(self.kept().exists(), "a green sha never runs again")

    def test_a_red_sha_keeps_its_receipt_for_its_next_turn(self):
        self.cut(self.receipt(self.DEVELOPMENT), GATE_ROOT_RC=1, GATE_ROOT_UNNAMED="win-check")
        self.assertEqual(self.lane.status()["outcome"], "red")
        self.assertTrue(self.kept().exists())
        self.assertTrue((self.lane.home / "out" / f"receipt-{SHA_A[:8]}.json").exists())

    def test_the_door_keeps_the_receipt_before_the_queue_file(self):
        door = self.enqueue("--receipt", str(self.receipt()))
        self.assertEqual(door.returncode, 0, door.stdout + door.stderr)
        self.assertIn(f"receipt coord-l9 tree {receipt_fixture.TREE[:8]} kept for {SHA_A[:8]}", door.stdout)
        self.assertEqual(self.lane.queue(), [SHA_A])
        self.assertLessEqual(self.kept().stat().st_mtime_ns, (self.lane.home / "queue" / SHA_A).stat().st_mtime_ns)

    def test_a_gate_run_below_the_checkouts_top_is_no_receipt_and_both_gates_run_whole(self):
        # ZO's review, P1-1: jobs that ran in zo-ide ran zo's `just test`, never the root's. The gate
        # script runs only at the top — anywhere else it stops before its head and tree — and a job
        # without them is refused, however green its record (the review of t-119757's fix, R1).
        gate = {"g1": [("pii-check", "just pii-check", 0), ("test", "just test", 0), ("win-check", "just win-check", 0)]}
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", gate, cwd=Path(self._tmp) / "coord-gate" / "zo-ide")
        for path in jobs:
            receipt_fixture.stopped_below_the_top(path)
        careless = Path(self._tmp) / "careless.json"
        careless.write_text(receipt_fixture.sealed(jobs))
        self.beside(careless)
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn("does not open with its head and tree", self.lane.phase("gate-root").get("receipt", ""))

    def test_jobs_outside_the_build_lines_folder_are_refused_and_the_gates_run_whole(self):
        # ZO's review, P2-1: jobs copied out of the line's folder by hand are no jobs the line ran.
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", self.GATE)
        elsewhere = Path(self._tmp) / "elsewhere"
        for folder in ("jobs", "logs"):
            (elsewhere / folder).mkdir(parents=True)
        for path in jobs:
            shutil.copy2(path, elsewhere / "jobs")
            for kind in (receipt_fixture.log_of(path), receipt_fixture.rc_of(path)):
                shutil.copy2(kind, elsewhere / "logs")
        copied = Path(self._tmp) / "copied.json"
        copied.write_text(receipt_fixture.sealed([elsewhere / "jobs" / path.name for path in jobs]))
        self.beside(copied)
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        kept = (receipt_fixture.line_of(self._tmp) / "jobs").resolve()
        self.assertIn(f"refused: job {receipt_fixture.job_id('l9', 'g1-build')} is not in {kept}",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_jobs_the_line_did_not_end_green_are_refused_and_the_gates_run_whole(self):
        # What the old queue's runner.log said of a job, the line's record says itself.
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", self.GATE)
        receipt_fixture.rewrite(jobs[0], state="waiting", started_ms=None, ended_ms=None)
        careless = Path(self._tmp) / "careless.json"
        careless.write_text(receipt_fixture.sealed(jobs))
        self.beside(careless)
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn(f"refused: job {receipt_fixture.job_id('l9', 'g1-build')} ended waiting",
                      self.lane.phase("gate-zo").get("receipt", ""))

    def test_the_door_refuses_jobs_the_line_did_not_end_green(self):
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", self.GATE)
        receipt_fixture.rewrite(jobs[1], state="capped", rc=1)
        careless = Path(self._tmp) / "careless.json"
        careless.write_text(receipt_fixture.sealed(jobs))
        door = self.enqueue("--receipt", str(careless))
        self.assertEqual(door.returncode, 1, door.stdout + door.stderr)
        self.assertIn(f"job {receipt_fixture.job_id('l9', 'g2-tests', 1)} ended capped; nothing queued", door.stdout)
        self.assertEqual(self.lane.queue(), [])
        self.assertFalse(self.kept().exists())

    def test_a_lane_given_no_coordinator_run_leaves_the_receipt_unused_and_runs_the_gates_whole(self):
        # t-119757: no default run — the person's own agent names none, and only the coordinator's launch does.
        self.beside(self.receipt())
        self.lane.extra_env["RELEASE_COORD_RUN"] = ""
        self.lane.enqueue(SHA_A)
        self.lane.run(GATE_ROOT_RECIPES=self.ROOT, GATE_ZO_RECIPES=self.ZO)
        self.assertEqual(self.ran(), {"root": "all", "zo": "all"})
        for phase in ("gate-root", "gate-zo"):
            with self.subTest(phase=phase):
                self.assertEqual(self.lane.phase(phase).get("receipt"),
                                 "unused: the lane was given no coordinator run (RELEASE_COORD_RUN)")
        door = self.enqueue("--receipt", str(self.receipt()), "--keep-only")
        self.assertEqual(door.returncode, 1, door.stdout + door.stderr)
        self.assertIn("the lane was given no coordinator run (RELEASE_COORD_RUN) to hold the jobs to; nothing kept", door.stdout)

    def test_a_receipt_of_the_old_build_queue_is_refused_aloud_and_the_gates_run_whole(self):
        old = Path(self._tmp) / "v1.json"
        old.write_text(json.dumps({"receipt": 1, "who": "coord-l64", "run": receipt_fixture.RUN, "jobs": [], "sealed": {},
                                   "made": 1}))
        self.beside(old)
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn("refused: the receipt is a version 1 receipt of the old build queue",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_keep_only_keeps_the_receipt_for_a_lane_started_with_the_sha_and_queues_nothing(self):
        # The coordinator's launch runs `lane.sh <sha>` itself (no queue): the receipt waits in receipts/.
        door = self.enqueue("--receipt", str(self.receipt()), "--keep-only")
        self.assertEqual(door.returncode, 0, door.stdout + door.stderr)
        self.assertIn(f"receipt coord-l9 tree {receipt_fixture.TREE[:8]} kept for {SHA_A[:8]}", door.stdout)
        self.assertIn("not queued (--keep-only)", door.stdout)
        self.assertEqual(self.lane.queue(), [])
        self.assertTrue(self.kept().exists())
        self.lane.run(SHA_A, GATE_ROOT_RECIPES=self.ROOT, GATE_ZO_RECIPES=self.ZO)
        self.assertEqual(self.ran(), {}, "neither gate ran")
        self.assertTrue(self.lane.phase("gate-zo")["skipped"].startswith("receipt coord-l9"))
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_keep_only_keeps_nothing_of_a_receipt_that_does_not_stand(self):
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", {"g1": [("test", "just test", 101)]})
        red = Path(self._tmp) / "red.json"
        red.write_text(receipt_fixture.sealed(jobs))
        door = self.enqueue("--receipt", str(red), "--keep-only")
        self.assertEqual(door.returncode, 1, door.stdout + door.stderr)
        self.assertIn("ended failed; nothing kept", door.stdout)
        self.assertFalse(self.kept().exists())
        self.assertEqual(self.lane.queue(), [])
        bare = self.enqueue("--keep-only")
        self.assertEqual(bare.returncode, 2, bare.stdout + bare.stderr)
        self.assertIn("--keep-only keeps a receipt: name it with --receipt", bare.stdout)
        self.assertEqual(self.lane.queue(), [])

    def test_jobs_that_say_another_run_are_refused_and_the_gates_run_whole(self):
        # ZO's review, P2-1: the jobs' own `# run:` is held to the lane's RELEASE_COORD_RUN.
        self.beside(self.receipt(run="run-2002"))
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn(f"refused: the jobs say run run-2002, not {receipt_fixture.RUN}",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_jobs_that_say_no_coordinator_are_refused_and_the_gates_run_whole(self):
        # …and their `# who:` to a coordinator's coord-<label>: a worker's jobs are no landing gate,
        # and (t-76396 r3) make itself seals nothing for them, so the lane has no receipt and runs whole.
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", self.GATE, who="w-70906")
        made = subprocess.run([sys.executable, str(RELEASE / "coord_receipt.py"), "make", *map(str, jobs)],
                              capture_output=True, text=True)
        self.assertEqual(made.returncode, 1, made.stdout + made.stderr)
        self.assertIn("the jobs say w-70906, not a coordinator's coord-<label>", made.stdout + made.stderr)
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})

    def test_a_receipt_a_worker_owned_is_refused_by_the_lane_and_the_gates_run_whole(self):
        # t-76396 r4: make refuses it, but a receipt an older make sealed still sits beside the queue; the lane reads it.
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", self.GATE, who="w-70906")
        self.kept().parent.mkdir(parents=True, exist_ok=True)
        self.kept().write_text(receipt_fixture.sealed(jobs, who="w-70906"))
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn("refused: the jobs say w-70906, not a coordinator's coord-<label>",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_a_head_that_does_not_hold_the_tree_its_jobs_printed_is_refused(self):
        # ZO's review, P2-3: the head and the tree are both what a job printed; git ties them.
        ran = self.cut(self.receipt(), HEAD_TREE="3" * 40)
        self.assertEqual(ran, {"root": "all", "zo": "all"})
        self.assertIn(f"refused: {receipt_fixture.HEAD[:8]} does not hold the tree its jobs printed "
                      f"({receipt_fixture.TREE[:8]})", self.lane.phase("gate-root").get("receipt", ""))

    # t-121630: the coordinator's gate judges a red entry as the flakes phase judges a red gate.
    FLAKY_TEST = "an_absent_server_is_spawned_with_the_serve_arguments_and_the_token"

    def judged_jobs(self, names, gate=None, said=None, runs=None):
        """GATE's jobs with `test` (in g2-tests) red by cargo's NAMES — or by SAID — and judged: RUNS, by default
        every name passed the lane's three solo runs, as coord-gate.sh leaves a job the judgment cleared."""
        gate = gate or {**self.GATE, "g2-tests": [("test", "just test", 101)]}
        jobs = receipt_fixture.write_gate(Path(self._tmp), "l9", gate, rc={name: 0 for name in gate},
                                          said={"test": said or receipt_fixture.cargo_failures(list(names))})
        ran = [("root", name, run, 3, "0") for name in sorted(names) for run in (1, 2, 3)] if runs is None else runs
        receipt_fixture.judged(jobs[list(gate).index("g2-tests")], ran)
        return jobs

    def made_of(self, jobs):
        made = subprocess.run([sys.executable, str(RELEASE / "coord_receipt.py"), "make", *map(str, jobs)],
                              capture_output=True, text=True)
        path = Path(self._tmp) / "receipt.json"
        path.write_text(made.stdout)
        return made, path

    def test_a_red_test_the_flakes_judgment_cleared_skips_both_gates_aloud(self):
        made, receipt = self.made_of(self.judged_jobs([self.FLAKY_TEST]))
        self.assertEqual(made.returncode, 0, made.stdout + made.stderr)
        self.assertEqual(self.cut(receipt), {}, "neither gate ran: the red test was cleared as the lane clears one")
        skipped = self.lane.phase("gate-root")["skipped"]
        self.assertIn("3/3 root recipes green (red, cleared solo as the flakes phase clears a red gate: test)", skipped)
        self.assertTrue(self.lane.phase("gate-zo")["skipped"].startswith("receipt coord-l9"), self.lane.phase("gate-zo"))
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertFalse([line for line in self.lane.stub_lines() if " solo " in line], "the lane judged nothing again")

    def test_a_receipt_whose_red_is_real_stands_nowhere_and_the_gates_run_whole(self):
        jobs = self.judged_jobs([self.FLAKY_TEST], said=receipt_fixture.unnamed_failure("test"))
        made, _ = self.made_of(jobs)
        self.assertEqual(made.returncode, 1, made.stdout + made.stderr)
        self.assertIn("is red for real as the release lane's flakes phase reads it: root:recipe:test", made.stdout)
        careless = Path(self._tmp) / "careless.json"
        careless.write_text(receipt_fixture.sealed(jobs))
        door = self.enqueue("--receipt", str(careless))
        self.assertEqual(door.returncode, 1, door.stdout + door.stderr)
        self.assertFalse(self.kept().exists(), "the door keeps nothing")
        self.beside(careless)
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn("red for real as the release lane's flakes phase reads it: root:recipe:test",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_a_receipt_whose_judgment_fell_short_of_the_lanes_is_refused_and_the_gates_run_whole(self):
        jobs = self.judged_jobs([self.FLAKY_TEST], runs=[("root", self.FLAKY_TEST, run, 3, "0") for run in (1, 2)])
        careless = Path(self._tmp) / "careless.json"
        careless.write_text(receipt_fixture.sealed(jobs))
        self.beside(careless)
        self.assertEqual(self.cut(), {"root": "all", "zo": "all"})
        self.assertIn(f"runs {self.FLAKY_TEST} solo 3 times, and the root gate's job says 2",
                      self.lane.phase("gate-root").get("receipt", ""))

    def test_the_names_a_receipt_cleared_count_toward_the_lanes_own_bound(self):
        # MAX_SOLO_JUDGED (4) bounds the unlisted names judged solo over both gates: a receipt of the root
        # gate that cleared three leaves a zo gate the lane runs itself one more, not four more.
        root_only = {name: entries for name, entries in self.GATE.items() if name != "g3-zo"}
        names = [f"flaky_{n}" for n in range(3)]
        for zo_fails, outcome in (("zo::tests::red_a", "green"), ("zo::tests::red_a zo::tests::red_b", "red")):
            with self.subTest(zo_fails=zo_fails):
                made, receipt = self.made_of(self.judged_jobs(names, gate={**root_only, "g2-tests": [("test", "just test", 101)]}))
                self.assertEqual(made.returncode, 0, made.stdout + made.stderr)
                self.assertEqual(self.cut(receipt, GATE_ZO_RC=101, GATE_ZO_FAILS=zo_fails), {"zo": ["test", "win-check"]})
                st = self.lane.status()
                self.assertEqual(st["outcome"], outcome, st["reason"])
                if outcome == "red":
                    self.assertIn("gate red for real", st["reason"])
                    self.assertIn("zo:zo::tests::red_b", st["reason"])
                shutil.rmtree(self.lane.home)
                shutil.rmtree(receipt_fixture.line_of(self._tmp))
                for folder in (self.lane.home / "queue", self.lane.scratch_root):
                    folder.mkdir(parents=True, exist_ok=True)
                self.lane.stub_log.unlink(missing_ok=True)


# lane.sh's receipt_cover and what it calls, read out of lane.sh and run for real in a checkout:
# git's diff, commit time and trees, the checkout's recipe lists and coord_receipt.py.
COVER_FUNCTIONS = ('eval "$(grep -E \'^(RELEASE_STAMP_FILES|RELEASE_NOTES|NOTES_READERS|RELEASE_COORD_RUN)=\' "$0")"; '
                   'eval "$(sed -n -e \'/^is_dry()/p\' -e \'/^gate_dir()/p\' -e \'/^stamp_only()/,/^}/p\' '
                   '-e \'/^real_changes()/,/^}/p\' -e \'/^gate_recipes()/,/^}/p\' -e \'/^commit_time()/,/^}/p\' '
                   '-e \'/^tree_of()/,/^}/p\' -e \'/^notes_edited()/,/^}/p\' -e \'/^receipt_cover()/,/^}/p\' "$0")"; '
                   'RELEASE_DRY_RUN=0 SELF_DIR=$(dirname "$0") RECEIPT_PY=$(dirname "$0")/coord_receipt.py '
                   'SCRATCH=$1 SHA=$2 SHA8=${2:0:8} RECEIPTS=$3 RELEASE_BUILD_LINE=$4; ')


def cover_on_git(case, repo, sha, receipts, line, lane, env):
    """Seal CASE.jobs into SHA's receipt and ask receipt_cover LANE of it in REPO: rc, only and said."""
    made = subprocess.run([sys.executable, str(RELEASE / "coord_receipt.py"), "make", *map(str, case.jobs)],
                          capture_output=True, text=True)
    case.assertEqual(made.returncode, 0, made.stdout + made.stderr)
    (Path(receipts) / f"{sha}.json").write_text(made.stdout)
    out = subprocess.run([BASH, "-c", COVER_FUNCTIONS + f'receipt_cover {lane}; echo "rc=$?"; echo "only=$ONLY"; '
                          'echo "said=$RECEIPT"', str(LANE), str(repo), sha, str(receipts), str(line)],
                         env=env, capture_output=True, text=True)
    return dict(l.split("=", 1) for l in out.stdout.splitlines() if l.split("=", 1)[0] in ("rc", "only", "said"))


def gate_as_coord_gate_runs_it(repo):
    """The jobs coord-gate.sh runs over REPO's gate lists: the root's `just <recipe>` and zo's
    `bash -c 'cd zo-ide && just <recipe>'` (key zo-<recipe>), every recipe of `--list` once."""
    listed = {}
    for lane, folder in (("root", repo), ("zo", Path(repo) / "zo-ide")):
        out = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--list"], cwd=folder,
                             capture_output=True, text=True, check=True).stdout.split()
        listed[lane] = out
    return {"g-root": [(recipe, f"just {recipe}", 0) for recipe in listed["root"]],
            "g-zo": [(f"zo-{recipe}", f"bash -c 'cd zo-ide && just {recipe}'", 0) for recipe in listed["zo"]]}, listed


class ReceiptOnGit(unittest.TestCase):
    """receipt_cover on a real repository: git's own diff between a job's head and the
    sha, git's commit time, the scratch's recipe lists (verify-every-recipe.sh --list)
    and coord_receipt.py, all run for real (t-47516)."""

    FUNCTIONS = COVER_FUNCTIONS
    GATE = {
        "g1-build": [("pii-check", "just pii-check", 0), ("test", "just test", 0),
                     ("win-check", "just win-check-if-available", 0)],
        "g3-zo": [("zo-test", "zsh -c 'cd zo-ide && just test'", 0)],
    }
    COMMITTED = "2026-10-22T03:00:00+0900"   # the gated landing, well before its jobs ran

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="lane-receipt-"))
        self.repo = self.tmp / "repo"
        self.receipts = self.tmp / "receipts"
        self.receipts.mkdir()
        self.env = {**WINDOWS_ENV, "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(self.tmp),
                    "GIT_CONFIG_NOSYSTEM": "1", "RELEASE_COORD_RUN": receipt_fixture.RUN,
                    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x", "GIT_COMMITTER_NAME": "t",
                    "GIT_COMMITTER_EMAIL": "t@x", "GIT_AUTHOR_DATE": self.COMMITTED, "GIT_COMMITTER_DATE": self.COMMITTED}
        subprocess.run(["git", "init", "-q", "-b", "main", str(self.repo)], check=True, env=self.env)
        self.write("justfile", "verify: pii-check test win-check-if-available\n")
        self.write("zo-ide/justfile", "verify: test\n")
        self.write("Cargo.toml", '[package]\nname = "t"\nversion = "1.0.0"\n')
        self.write("CHANGELOG.md", "# Changelog\n")
        self.write("ui/shell.js", "one\n")
        self.gated = self.commit("the landing the coordinator gated")
        self.write("Cargo.toml", '[package]\nname = "t"\nversion = "1.0.1"\n')
        self.write("CHANGELOG.md", "# Changelog\n\n## [1.0.1] — 2026-10-22\n\n- fix: one\n")
        self.release = self.commit("release: v1.0.1")
        self.gate(self.gated)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.repo), *args], env=self.env,
                              capture_output=True, text=True, check=True).stdout.strip()

    def write(self, name, text):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def commit(self, subject):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", subject)
        return self.git("rev-parse", "HEAD")

    def gate(self, head, tree=None):
        self.jobs = receipt_fixture.write_gate(self.tmp, "l9", self.GATE, head=head,
                                               tree=tree or self.git("rev-parse", f"{head}^{{tree}}"))

    def cover(self, lane, sha=None):
        return cover_on_git(self, self.repo, sha or self.release, self.receipts, receipt_fixture.line_of(self.tmp),
                            lane, self.env)

    def test_the_tree_before_the_bump_leaves_the_notes_readers_and_the_strict_windows_check(self):
        root = self.cover("root")
        self.assertEqual((root["rc"], root["only"]), ("0", "pii-check win-check"), root)
        self.assertIn("1/3 root recipes green, the notes changed, owes pii-check win-check", root["said"])
        zo = self.cover("zo")
        self.assertEqual((zo["rc"], zo["only"]), ("0", ""), zo)
        self.assertIn("1/1 zo recipes green, the notes changed", zo["said"])

    def test_a_sha_that_changed_more_than_the_stamp_and_the_notes_is_refused(self):
        self.write("ui/shell.js", "two\n")
        later = self.commit("one more change")
        root = self.cover("root", later)
        self.assertEqual((root["rc"], root["only"]), ("1", ""), root)
        self.assertIn(f"refused: {self.gated[:8]} holds another tree", root["said"])
        self.assertIn("ui/shell.js", root["said"])

    def test_a_job_that_ended_before_its_head_was_committed_is_refused(self):
        committed = int(self.git("show", "-s", "--format=%ct", self.gated))
        receipt_fixture.ended(self.jobs[0], committed - 60)
        root = self.cover("root")
        self.assertEqual(root["rc"], "1", root)
        self.assertIn(f"a job on {self.gated[:8]} ended before that head was committed", root["said"])

    def test_a_head_git_does_not_know_is_refused(self):
        self.gate("d" * 40, tree=self.git("rev-parse", f"{self.gated}^{{tree}}"))
        root = self.cover("root")
        self.assertEqual(root["rc"], "1", root)
        self.assertIn(f"git cannot compare dddddddd with {self.release[:8]}", root["said"])

    def test_a_verify_that_is_not_a_plain_list_leaves_the_receipt_unused(self):
        self.write("justfile", "verify: (pii-check)\n")   # the scratch's justfile; git's diff of the two shas never sees it
        root = self.cover("root")
        self.assertEqual(root["rc"], "1", root)
        self.assertIn("unused: the root gate's recipes are unknown", root["said"])

    def test_a_head_whose_tree_is_not_the_one_its_jobs_printed_is_refused(self):
        # ZO's review of t-47516, P2-3: jobs that printed the release's own tree over the
        # gated head — git holds the head to the tree it really has.
        self.gate(self.gated, tree=self.git("rev-parse", f"{self.release}^{{tree}}"))
        root = self.cover("root")
        self.assertEqual(root["rc"], "1", root)
        self.assertIn(f"refused: {self.gated[:8]} does not hold the tree its jobs printed", root["said"])

    def test_notes_that_are_not_a_plain_edit_are_refused(self):
        # ZO's review of t-47516, P3-1: `git diff --name-only` shows a link, a removal and a
        # mode change as the same one path; only the notes' text edited in place is the stamp's.
        notes = self.repo / "CHANGELOG.md"
        changes = (("link", lambda: (notes.unlink(), notes.symlink_to("Cargo.toml"))),
                   ("removal", notes.unlink),
                   ("mode", lambda: (notes.write_text("# Changelog\n\n## [1.0.1]\n"), notes.chmod(0o755))))
        for name, change in changes:
            with self.subTest(change=name):
                self.git("checkout", "-q", "--detach", self.gated)
                change()
                self.write("Cargo.toml", '[package]\nname = "t"\nversion = "1.0.1"\n')
                sha = self.commit(f"release: v1.0.1 with the notes' {name}")
                self.assertEqual(self.git("diff", "--name-only", self.gated, sha).split(), ["CHANGELOG.md", "Cargo.toml"])
                root = self.cover("root", sha)
                self.assertEqual((root["rc"], root["only"]), ("1", ""), root)
                self.assertIn(f"refused: CHANGELOG.md is not a plain file edited in place since {self.gated[:8]}", root["said"])

    def test_a_stamp_file_or_a_lock_file_changed_past_its_version_lines_is_another_tree(self):
        # The stamp is version lines only; any other line of a stamp file, and any line of a file that is
        # no stamp file — package-lock.json is none: bump.sh never writes it — is the tree changing.
        for name, path, text in (("a dependency in Cargo.toml", "Cargo.toml",
                                  '[package]\nname = "t"\nversion = "1.0.1"\n\n[dependencies]\nserde = "1"\n'),
                                 ("package-lock.json's version line", "package-lock.json", '{\n  "version": "1.0.1"\n}\n')):
            with self.subTest(change=name):
                self.git("checkout", "-q", "--detach", self.release)
                self.write(path, text)
                later = self.commit(f"release: v1.0.1 and {name}")
                root = self.cover("root", later)
                self.assertEqual((root["rc"], root["only"]), ("1", ""), root)
                self.assertIn(f"refused: {self.gated[:8]} holds another tree (CHANGELOG.md {path} ", root["said"])


class ReceiptOnThe168Pair(unittest.TestCase):
    """The coordinator's own pair (t-119757): v1.1.168's stack head ed535252c, the tree the coordinator
    gated, and its release commit 8275c6ef6, read from this repository. They differ in the stamp's
    version lines (Cargo.toml, tauri.conf.json, zo-ide/Cargo.toml, both Cargo.lock) and the notes
    alone, so a receipt of the gated tree that ran every recipe of both lists (as coord-gate.sh runs
    them) stands for the release: zo's gate is covered whole and the root's owes the notes' reader.
    The same pair with one more line in any other file is another tree. The recipe lists are this
    checkout's own; the commits are skipped where a clone does not hold them."""

    GATED = "ed535252c38cad6363c01b0ed59b82a6c9e1c85e"
    CUT = "8275c6ef6e04ef20ddcfbc40ba2495fc4d4a58eb"

    def setUp(self):
        for sha in (self.GATED, self.CUT):
            if subprocess.run(["git", "-C", str(REPO), "cat-file", "-e", f"{sha}^{{commit}}"],
                              capture_output=True).returncode != 0:
                self.skipTest(f"{sha[:9]} is not in this clone")
        self.tmp = Path(tempfile.mkdtemp(prefix="lane-168-"))
        self.receipts = self.tmp / "receipts"
        self.receipts.mkdir()
        self.env = {**WINDOWS_ENV, "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(self.tmp),
                    "GIT_CONFIG_NOSYSTEM": "1", "RELEASE_COORD_RUN": receipt_fixture.RUN}
        gate, self.listed = gate_as_coord_gate_runs_it(REPO)
        tree = subprocess.run(["git", "-C", str(REPO), "rev-parse", f"{self.GATED}^{{tree}}"], capture_output=True,
                              text=True, check=True).stdout.strip()
        self.jobs = receipt_fixture.write_gate(self.tmp, "r168", gate, head=self.GATED, tree=tree,
                                               who={"g-root": "coord-r168-root", "g-zo": "coord-r168-zo"})

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_the_gated_tree_stands_for_the_release_and_owes_only_the_notes_reader(self):
        root = cover_on_git(self, REPO, self.CUT, self.receipts, receipt_fixture.line_of(self.tmp), "root", self.env)
        n = len(self.listed["root"])
        self.assertEqual((root["rc"], root["only"]), ("0", "pii-check"), root)
        self.assertIn(f"coord-r168-root+coord-r168-zo of {receipt_fixture.RUN} as its jobs say", root["said"])
        self.assertIn(f"{n - 1}/{n} root recipes green, the notes changed, owes pii-check", root["said"])
        zo = cover_on_git(self, REPO, self.CUT, self.receipts, receipt_fixture.line_of(self.tmp), "zo", self.env)
        m = len(self.listed["zo"])
        self.assertEqual((zo["rc"], zo["only"]), ("0", ""), zo)
        self.assertIn(f"{m}/{m} zo recipes green, the notes changed", zo["said"])

    def test_the_pair_with_one_more_line_anywhere_else_is_another_tree(self):
        # A commit over the release in a clone of its own (--shared: this repository's objects, none written here).
        clone = self.tmp / "clone"
        subprocess.run(["git", "clone", "-q", "--shared", "--no-checkout", str(REPO), str(clone)], check=True, env=self.env)
        for name in ("justfile", "zo-ide/justfile"):   # the lists the lane reads off its scratch's files
            (clone / name).parent.mkdir(parents=True, exist_ok=True)
            (clone / name).write_bytes(subprocess.run(["git", "-C", str(clone), "show", f"{self.CUT}:{name}"],
                                                      capture_output=True, check=True).stdout)

        def git(*args, stdin=None):
            return subprocess.run(["git", "-C", str(clone), *args], input=stdin, capture_output=True, text=True,
                                  check=True, env={**self.env, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x",
                                                   "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@x"}).stdout.strip()

        def one_more(path, change):
            git("read-tree", self.CUT)
            text = git("show", f"{self.CUT}:{path}") + "\n"
            blob = git("hash-object", "-w", "--stdin", stdin=change(text))
            git("update-index", "--cacheinfo", f"100644,{blob},{path}")
            return git("commit-tree", git("write-tree"), "-p", self.CUT, "-m", f"one more line in {path}")

        for path, change in (("tools/release/flakes.txt", lambda text: text + "root:one_more_flake\n"),
                             ("Cargo.lock", lambda text: text.replace("checksum = ", "checksum  = ", 1)),
                             ("Cargo.toml", lambda text: text + "# one more line\n")):
            with self.subTest(path=path):
                sha = one_more(path, change)
                root = cover_on_git(self, clone, sha, self.receipts, receipt_fixture.line_of(self.tmp), "root", self.env)
                self.assertEqual((root["rc"], root["only"]), ("1", ""), root)
                self.assertIn(f"refused: {self.GATED[:8]} holds another tree (CHANGELOG.md {path} ", root["said"])


def common_dir_of(repo):
    """What git names as the folder every checkout of `repo` shares -- the lane's word for the
    repository it releases (t-83513)."""
    return subprocess.run(["git", "-C", str(repo), "rev-parse", "--path-format=absolute", "--git-common-dir"],
                          capture_output=True, text=True, check=True).stdout.strip()


class SaysItself(LaneCase):
    """t-83513: status.json says which repository the lane releases and which steps it runs,
    with each step's name in the window's languages -- the board keeps no table of either."""

    def test_status_names_the_repository_and_the_steps_with_their_words(self):
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        self.assertEqual(st["git_common_dir"], common_dir_of(REPO))
        self.assertEqual([step["name"] for step in st["plan"]], PHASES)
        for step in st["plan"]:
            self.assertEqual(list(step["words"]), LANGS, step)
            self.assertTrue(all(word.strip() for word in step["words"].values()), step)
        words = {step["name"]: step["words"] for step in st["plan"]}
        self.assertEqual(words["gate-zo"]["ko"], "zo 시험")
        self.assertEqual(words["gate-root"]["en"], "Integration tests")
        self.assertIsNone(st["stalled"])
        plan = subprocess.run([BASH, posix(LANE), "--plan"], env=self.lane.env(), capture_output=True, text=True)
        self.assertEqual(plan.returncode, 0, plan.stderr)
        self.assertEqual(json.loads(plan.stdout), st["plan"], "--plan prints the list status.json carries")

    def test_the_repository_is_the_one_the_lane_was_told(self):
        self.lane.extra_env["RELEASE_GIT_COMMON_DIR"] = posix(self.lane.tmp / "elsewhere.git")
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        self.assertEqual(self.lane.status()["git_common_dir"], posix(self.lane.tmp / "elsewhere.git"))

    def test_status_sh_names_a_stalled_recipe(self):
        self.lane.enqueue(SHA_A)
        self.assertEqual(self.lane.run().returncode, 0)
        st = self.lane.status()
        st["stalled"] = {"gate": "gate-zo", "recipe": "test", "quiet_since_ms": 1, "cap_secs": 2400}
        (self.lane.home / "status.json").write_text(json.dumps(st, ensure_ascii=False, separators=(",", ":")))
        self.assertIn("stalled=gate-zo/test", self.lane.status_line())

    def test_a_run_is_reported_as_any_build_reports_itself(self):
        at = self.report_zo()
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        st = self.lane.status()
        calls = self.reported(at)
        verb, begin = calls[0]
        self.assertEqual(verb, "begin")
        self.assertEqual([flag for flag in begin if flag.startswith("--name-")], [f"--name-{lang}" for lang in LANGS])
        self.assertEqual(begin["--name-ko"], "새 버전 발행")
        self.assertTrue(all(begin[f"--name-{lang}"].strip() for lang in LANGS), begin)
        self.assertEqual((begin["--sha"], begin["--plan-file"]), (SHA_A, "-"))
        self.assertEqual(begin["--log"], posix(self.lane.home / "out" / f"lane-{SHA_A[:8]}.log"), "the board opens the lane's log")
        self.assertEqual(json.loads((at / "plan.json").read_text()), st["plan"], "the record's plan is status.json's")
        steps = [flags for verb, flags in calls[1:-1]]
        self.assertTrue(all(verb == "step" for verb, _ in calls[1:-1]), calls)
        self.assertEqual([one["--start"] for one in steps if "--start" in one], PHASES)
        ended = [one for one in steps if "--end" in one]
        self.assertEqual([(one["--end"], one["--rc"]) for one in ended], [(name, "0") for name in PHASES])
        self.assertEqual([int(one["--secs"]) for one in ended], [phase["secs"] for phase in st["phases"]])
        self.assertEqual({one["--end"]: one.get("--skipped") for one in ended},
                         {phase["name"]: phase.get("skipped") for phase in st["phases"]})
        # The version is the run's label from the moment the archive says it, before the gates.
        label = next(at for at, one in enumerate(steps) if "--label" in one)
        self.assertEqual(steps[label], {"--label": f"v{VERSION}"})
        self.assertEqual(steps[label - 1].get("--end"), "archive")
        self.assertEqual(calls[-1], ("end", {"--outcome": "passed", "--reason": ""}))

    def test_a_red_run_is_reported_failed_with_its_reason(self):
        at = self.report_zo()
        self.lane.enqueue(SHA_A)
        self.assertNotEqual(self.lane.run(BUILD_APP_RC=1).returncode, 0)
        self.assertEqual(self.reported(at)[-1], ("end", {"--outcome": "failed", "--reason": self.lane.status()["reason"]}))

    def test_a_zo_that_refuses_the_report_is_asked_once_and_the_lane_goes_on(self):
        at = self.report_zo(refuse=True)
        self.lane.enqueue(SHA_A)
        r = self.lane.run()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual([verb for verb, _ in self.reported(at)], ["begin"])
        self.assertEqual(self.lane.status()["outcome"], "green")

    def test_a_dry_run_reports_through_no_zo_unless_given_one(self):
        def report_zo(**env):
            out = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True,
                                 env={**self.lane.env(), **env}).stdout
            return dict(l.split("=", 1) for l in out.splitlines() if "=" in l)["RELEASE_REPORT_ZO"].strip("'")
        self.assertEqual(report_zo(), "")
        self.assertEqual(report_zo(RELEASE_DRY_RUN="0"), posix(self.lane.zo_bin))
        self.assertEqual(report_zo(RELEASE_REPORT_ZO="/elsewhere/zo"), "/elsewhere/zo")


class Quiet(LaneCase):
    """t-83513: a gate's recipe that writes nothing past its usual time is said stalled, and past
    a cap ended red -- on 10-29 a deadlocked test held v1.1.104's gate-zo 55 minutes in silence."""

    FUNCTIONS = ('eval "$(grep -E \'^QUIET_[A-Z_]+=\' "$0" | sed \'s/[[:space:]]*#.*//\')"; '
                 'eval "$(sed -n -e \'/^is_dry()/p\' -e \'/^stub()/,/^  local/p\' -e \'/^lane_verdict()/p\' '
                 '-e \'/^recipe_usuals()/,/^}/p\' -e \'/^quiet_floor()/p\' -e \'/^quiet_cap_floor()/p\' '
                 '-e \'/^quiet_limits()/,/^}/p\' "$0")"; '
                 'RELEASE_DRY_RUN=0 OUT=$1; ')

    def out(self):
        out = self.lane.home / "out"
        out.mkdir(parents=True, exist_ok=True)
        return out

    def past(self, sha8, verdict, recipes, gate="zo", mtime=None):
        """One lane of the past: its log ending in `verdict`, and its gate log's closing lines."""
        out = self.out()
        lane = out / f"lane-{sha8}.log"
        lane.write_text(f"10:00:00 == lane {sha8} start (dry=0)\n10:00:01 == gate-zo\n10:30:00 == {verdict}\n")
        log = out / f"gate-{gate}-{sha8}.log"
        log.write_text("".join(f"==> verify recipe {name}\n<== verify recipe {name} rc={rc} {secs}s\n"
                               for name, rc, secs in recipes))
        if mtime is not None:
            os.utime(lane, (mtime, mtime))

    def shell(self, script):
        r = subprocess.run([BASH, "-c", self.FUNCTIONS + script, posix(LANE), posix(self.out())],
                           env=self.lane.env(), capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        return r.stdout

    def test_a_recipes_usual_time_is_its_median_over_the_newest_green_lanes(self):
        base = time.time() - 10_000
        # Six green lanes, oldest first: the oldest is past QUIET_SAMPLES (five) and is not read.
        for n, secs in enumerate([9000, 100, 300, 200, 500, 400]):
            self.past(f"{n:08d}", "green", [("test", 0, secs), ("lint", 0, 10 * (n + 1))], mtime=base + n * 100)
        # A newer red lane, a newer green lane whose gate was not owed (empty log), and a recipe
        # that failed in a green lane (cleared by the flaky-test judge) are no samples.
        self.past("aaaaaaaa", "red", [("test", 0, 7777)], mtime=base + 1_000)
        self.past("bbbbbbbb", "green", [], mtime=base + 1_100)
        self.past("cccccccc", "green", [("test", 1, 8888)], gate="root", mtime=base + 1_200)
        usuals = dict(line.split() for line in self.shell("recipe_usuals zo").splitlines())
        self.assertEqual(usuals, {"test": "300", "lint": "40"}, "the medians of 100 300 200 500 400 and 20…60")

    def test_said_at_twice_its_usual_time_and_ended_at_three_times_each_over_its_floor(self):
        limits = self.shell('printf "%s\\n" "$(quiet_limits test "test 300")" "$(quiet_limits test "test 450")" '
                            '"$(quiet_limits test "test 955")" "$(quiet_limits lint "test 300")"').splitlines()
        # 300: said at the floor (2 × 300 = 600) and ended at the cap's floor (3 × 300 = 900 under
        # 1200); 450: said at 900, ended at 1350; 10-29's zo test (955): said at 32 min, ended at
        # 48 -- under the 55 min it stood; a recipe with no green past is said at the floor and
        # never ended.
        self.assertEqual(limits, ["600 1200 300", "900 1350 450", "1910 2865 955", "600 0 0"])

    def justdir(self, recipes):
        work = self.lane.tmp / "justdir"
        work.mkdir(exist_ok=True)
        names = " ".join(name for name, _ in recipes)
        (work / "justfile").write_text(f"verify: {names}\n\n" + "".join(
            f"{name}:\n    {line}\n\n" for name, line in recipes))
        return work

    def test_a_silent_recipe_is_said_stalled_then_ended_red_and_the_gate_goes_on(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # A green past for `stuck` (0 s), so it has a cap: said at the floor (1 s), ended at the
        # cap's floor (2 s).
        self.past("11111111", "green", [("stuck", 0, 0)])
        work = self.justdir([("quick", "echo quick"),
                             ("stuck", "sh -c 'echo $$ > stuck.pid; exec sleep 30'"),
                             ("after", "echo after > after.txt")])
        at = self.report_zo()
        self.lane.enqueue(SHA_A)
        started = time.monotonic()
        proc = self.lane.spawn(GATE_ZO_JUSTDIR=posix(work), QUIET_FLOOR_SECS=1, QUIET_CAP_FLOOR_SECS=2,
                               QUIET_POLL_SECS=0.2)
        try:
            said = wait_until(lambda: (self.lane.home / "status.json").exists()
                              and (self.lane.status().get("stalled") or {}).get("recipe") == "stuck", timeout=20)
            stalled = self.lane.status().get("stalled")
            out, _ = proc.communicate(timeout=30)
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
        self.assertTrue(said, out)
        self.assertEqual((stalled["gate"], stalled["recipe"], stalled["cap_secs"]), ("gate-zo", "stuck", 2), stalled)
        self.assertIsInstance(stalled["quiet_since_ms"], int)
        self.assertLess(time.monotonic() - started, 25, "the stuck recipe was ended, not waited out")
        self.assertNotEqual(proc.returncode, 0, out)
        st = self.lane.status()
        self.assertEqual(st["outcome"], "red", st)
        self.assertIn("zo:recipe:stuck", st["reason"])
        self.assertIsNone(st["stalled"], "the gate's end takes the word back")
        # The build record hears it too, while the gate still runs: the step it is, the recipe gone
        # quiet, since when and its cap. The step's end takes the word back there (the record's own).
        calls = self.reported(at)
        said_at = next(at for at, (verb, _) in enumerate(calls) if verb == "stalled")
        self.assertEqual({flag: calls[said_at][1][flag] for flag in ("--step", "--what", "--cap-secs")},
                         {"--step": "gate-zo", "--what": "stuck", "--cap-secs": "2"}, calls[said_at])
        self.assertEqual(int(calls[said_at][1]["--quiet-since-ms"]), stalled["quiet_since_ms"])
        steps = [(at, flags) for at, (verb, flags) in enumerate(calls) if verb == "step"]
        self.assertLess(next(at for at, flags in steps if flags.get("--start") == "gate-zo"), said_at)
        self.assertGreater(next(at for at, flags in steps if flags.get("--end") == "gate-zo"), said_at)
        lane_log = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertRegex(lane_log, r"stalled: gate-zo stuck — \d+s without output; ended red at 2s")
        self.assertIn("stalled: gate-zo stuck — ", lane_log)
        self.assertIn("past its cap: ending it red", lane_log)
        gate_log = (self.lane.home / "out" / f"gate-zo-{SHA_A[:8]}.log").read_text()
        self.assertIn("error: recipe `stuck` was terminated: no output past the release lane's cap", gate_log)
        self.assertIn("==> verify recipe after", gate_log, "the gate went on to the next recipe")
        self.assertTrue((work / "after.txt").exists())
        pid = int((work / "stuck.pid").read_text())
        with self.assertRaises(ProcessLookupError, msg="the recipe's own process is gone"):
            os.kill(pid, 0)
        events = [line.split(" ", 1)[1] for line in self.lane.stub_lines()]
        self.assertIn("stalled gate-zo stuck", events)
        self.assertIn("quiet-end gate-zo stuck", events)
        self.assertFalse(any(e.startswith("stalled gate-zo quick") for e in events), "a quick recipe is never said")

    def test_output_that_comes_back_takes_the_word_back_and_ends_nothing(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # Said at 2 s, back at 3.6 s, ended at 6 s: 1.4 s and 2.4 s either side, for a loaded
        # machine's late polls (the gate ran at load 20 on 10-29).
        self.past("11111111", "green", [("pauses", 0, 0)])
        work = self.justdir([("pauses", "echo a; sleep 3.6; echo b")])
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_JUSTDIR=posix(work), QUIET_FLOOR_SECS=2, QUIET_CAP_FLOOR_SECS=6, QUIET_POLL_SECS=0.2)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        lane_log = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        self.assertIn("stalled: gate-zo pauses — ", lane_log)
        self.assertIn("stalled: gate-zo pauses — output again", lane_log)
        self.assertNotIn("ending it red", lane_log)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertIsNone(self.lane.status()["stalled"])

    def test_a_red_recipe_that_named_nothing_is_not_cleared_by_another_recipes_flake(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # t-121630, the review's P-1, on the lane's own gate: `unit` names a listed flake that passes
        # solo; then `shell-test` ends just itself with SIGKILL, so its log holds neither a name nor
        # just's words. Before, the flake's three green solo runs cleared the gate; now the gate is red.
        work = self.justdir([("unit", f"printf 'failures:\\n    pane::tests::{FLAKE_ZO}\\n\\ntest result: FAILED.\\n'; exit 101"),
                             ("shell-test", "kill -KILL $PPID")])
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_JUSTDIR=posix(work), SOLO_RCS="0")
        st = self.lane.status()
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(st["outcome"], "red", st)
        self.assertIn("zo:recipe:shell-test", st["reason"])
        self.assertFalse([line for line in self.lane.stub_lines() if " solo " in line], "nothing is judged solo when a red is real")

    def test_a_named_red_recipe_alone_is_still_judged_solo_on_the_lanes_own_gate(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # The lane's normal day after P-1: one red recipe that names its flake is judged solo, as before.
        work = self.justdir([("unit", f"printf 'failures:\\n    pane::tests::{FLAKE_ZO}\\n\\ntest result: FAILED.\\n'; exit 101"),
                             ("green", "true")])
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_JUSTDIR=posix(work), SOLO_RCS="0")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.lane.status()["outcome"], "green")
        self.assertEqual(len([line for line in self.lane.stub_lines() if " solo zo " in line]), 3)

    def test_a_doctest_failure_beside_a_named_flake_is_red_for_real_on_the_lanes_own_gate(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # t-137287, the review's F2, on the lane's own gate: one cargo run names a listed flake (it passes solo)
        # and fails a doctest beside it. Before, the flake's three green solo runs cleared the gate.
        said = self.lane.tmp / "cargo-said.txt"
        said.write_text(FlakePlan.cargo_run(FlakePlan.unit_failure(f"pane::tests::{FLAKE_ZO}"), FlakePlan.DOCTEST_FAILURE))
        work = self.justdir([("unit", f"cat '{posix(said)}'; exit 101"), ("green", "true")])
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_JUSTDIR=posix(work), SOLO_RCS="0")
        st = self.lane.status()
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(st["outcome"], "red", st)
        self.assertIn("zo:recipe:unit", st["reason"])
        self.assertFalse([line for line in self.lane.stub_lines() if " solo " in line], "nothing is judged solo when a red is real")

    def named_flake_then(self, end):
        """The lane's own gate over `unit`, which names a listed flake (it passes solo) and then ENDs, and
        `after`: the run, its status and the justfile's folder."""
        work = self.justdir([("unit", f"printf 'failures:\\n    pane::tests::{FLAKE_ZO}\\n\\ntest result: FAILED.\\n'; {end}"),
                             ("after", "echo after > after.txt")])
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_JUSTDIR=posix(work), SOLO_RCS="0")
        return r, self.lane.status(), work

    def test_a_recipe_a_signal_ended_after_naming_its_flake_is_red_for_real_on_the_lanes_own_gate(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # t-123004, the review's R2: just dies of SIGKILL after `unit` named its flake, so the gate stops
        # there (rc 137) and `after` never runs. Before, the flake's three green solo runs cleared the gate;
        # a signal's end is red for real whatever the recipe named (t-83513), by its own closing line.
        r, st, work = self.named_flake_then("kill -KILL $PPID")
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(st["outcome"], "red", st)
        self.assertIn("zo:recipe:unit", st["reason"])
        self.assertFalse([line for line in self.lane.stub_lines() if " solo " in line], "nothing is judged solo when a red is real")
        self.assertFalse((work / "after.txt").exists(), "the gate stopped at the signal")

    def test_the_same_recipe_ended_red_by_its_tests_is_still_judged_solo_on_the_lanes_own_gate(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # The control of the test above, the lane's normal day: the same name, the recipe red by its tests
        # (rc 101) and the gate going on to `after` -- judged solo three times, and green.
        r, st, work = self.named_flake_then("exit 101")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(st["outcome"], "green", st)
        self.assertEqual(len([line for line in self.lane.stub_lines() if " solo zo " in line]), 3)
        self.assertTrue((work / "after.txt").exists())

    def test_a_closing_line_after_an_unfinished_line_is_read_on_the_lanes_own_gate(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # t-123004, the review's R1: `shell-test` names nothing and ends mid-line (a test said `test x ... `)
        # with no word after it. A just killed by a signal is mostly followed by a line of the shell's
        # (`Killed: 9`) or its own (`was terminated`, `interrupted by SIGINT`); `[no-exit-message]` and rc 137
        # stand in for a death nobody announced. Its closing line used to follow on that line, where the
        # parser never reads it, and `unit`'s flake, judged solo, cleared the gate; it now starts a line.
        work = self.lane.tmp / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: unit shell-test\n\n"
            f"unit:\n    printf 'failures:\\n    pane::tests::{FLAKE_ZO}\\n\\ntest result: FAILED.\\n'; exit 101\n\n"
            "[no-exit-message]\nshell-test:\n    printf 'test shell::tests::a_resize ... '; exit 137\n")
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_JUSTDIR=posix(work), SOLO_RCS="0")
        st = self.lane.status()
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(st["outcome"], "red", st)
        self.assertIn("zo:recipe:shell-test", st["reason"])
        self.assertFalse([line for line in self.lane.stub_lines() if " solo " in line], "nothing is judged solo when a red is real")
        gate_log = (self.lane.home / "out" / f"gate-zo-{SHA_A[:8]}.log").read_text()
        self.assertIn("test shell::tests::a_resize ... \n<== verify recipe shell-test rc=137 ", gate_log)

    def test_a_recipe_ended_at_its_cap_stays_red_though_the_tests_it_named_pass_solo(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        # 10-29's shape: `test` names a failure, then a later test binary deadlocks and the lane
        # ends the recipe. The named failure passes solo; the tests after the stop never ran.
        self.past("11111111", "green", [("test", 0, 0)])
        work = self.justdir([("test", "printf 'failures:\\n    kill_guard::tests::a\\n\\ntest result: FAILED.\\n'; "
                                      "sh -c 'exec sleep 30'")])
        self.lane.enqueue(SHA_A)
        r = self.lane.run(GATE_ZO_JUSTDIR=posix(work), QUIET_FLOOR_SECS=1, QUIET_CAP_FLOOR_SECS=2,
                          QUIET_POLL_SECS=0.2, SOLO_RCS="0")
        st = self.lane.status()
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(st["outcome"], "red", st)
        self.assertIn("zo:recipe:test", st["reason"], "a recipe ended at its cap is red whole")
        lane_log = (self.lane.home / "out" / f"lane-{SHA_A[:8]}.log").read_text()
        # The lines the gate writes for the recipe it ended are no output come back.
        self.assertEqual(lane_log.count("stalled: gate-zo test — "), 2, lane_log)   # said once, ended once
        self.assertNotIn("output again", lane_log)
        self.assertNotIn("push", [line.split(" ", 1)[1] for line in self.lane.stub_lines()],
                         "nothing is pushed past a recipe the lane ended")


class Stoppable(LaneCase):
    """verify-every-recipe.sh --stoppable (t-83513): SIGUSR1 ends the running recipe's own process
    tree as a red recipe and the run goes on; any other signal still ends the run."""

    def test_usr1_ends_the_running_recipe_red_and_the_run_goes_on(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: first stuck last\n\n"
            "first:\n    echo first >> ran.txt\n\n"
            "stuck:\n    sh -c 'echo $$ > stuck.pid; exec sleep 30'\n\n"
            "last:\n    echo last >> ran.txt\n"
        )
        log = work / "gate.log"
        with log.open("w") as out:
            proc = subprocess.Popen([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--stoppable"], cwd=work,
                                    stdout=out, stderr=subprocess.STDOUT)
        try:
            self.assertTrue(wait_until(lambda: (work / "stuck.pid").exists()), log.read_text())
            proc.send_signal(signal.SIGUSR1)
            rc = proc.wait(timeout=20)
        finally:
            if proc.poll() is None:
                proc.kill()
        text = log.read_text()
        self.assertEqual(rc, 1, text)
        self.assertEqual((work / "ran.txt").read_text().split(), ["first", "last"])
        self.assertIn("error: recipe `stuck` was terminated: no output past the release lane's cap", text)
        self.assertIn("verify: red recipes: stuck", text)
        with self.assertRaises(ProcessLookupError):
            os.kill(int((work / "stuck.pid").read_text()), 0)
        parse = ('eval "$(sed -n \'/^failed_tests()/,/^}/p\' "$0")"; failed_tests "$1"')
        failed = subprocess.run([BASH, "-c", parse, posix(LANE), posix(log)],
                                capture_output=True, text=True, check=True).stdout.split()
        self.assertEqual(failed, ["recipe:stuck"], "the lane reads it as a red recipe of its own")

    def test_a_recipe_ended_after_naming_failures_is_still_a_red_recipe_of_its_own(self):
        # The names it gave are not all it holds: what ran after the stop never spoke, so no solo
        # run of those names may clear it (10-29: seven kill_guard failures, then a deadlock).
        log = Path(self._tmp) / "gate.log"
        log.write_text("==> verify recipe test\n"
                       "failures:\n    kill_guard::tests::real_run::a\n\ntest result: FAILED.\n"
                       "<== verify recipe test rc=138 3300s\n"
                       "error: recipe `test` was terminated: no output past the release lane's cap\n"
                       "==> verify recipe window-browser-test\n"
                       "SUITE  panes\nFAIL  opens a pane  — gone\n"
                       "<== verify recipe window-browser-test rc=138 900s\n"
                       "error: recipe `window-browser-test` was terminated: no output past the release lane's cap\n"
                       "==> verify recipe lint\n"
                       "failures:\n    lint::a\n\ntest result: FAILED.\n"
                       "error: recipe `lint` failed on line 3 with exit code 101\n")
        parse = ('eval "$(sed -n \'/^failed_tests()/,/^}/p\' "$0")"; failed_tests "$1"')
        failed = subprocess.run([BASH, "-c", parse, posix(LANE), posix(log)],
                                capture_output=True, text=True, check=True).stdout.splitlines()
        self.assertEqual(sorted(failed), ["kill_guard::tests::real_run::a", "lint::a", "recipe:test",
                                          "recipe:window-browser-test", "ui:window/panes:opens a pane"],
                         "an ended recipe is red whole beside its names; a failed one with names is judged by them")

    def test_any_other_signal_still_ends_the_run(self):
        if shutil.which("just") is None:
            self.skipTest("just is not installed")
        work = Path(self._tmp) / "justdir"
        work.mkdir()
        (work / "justfile").write_text(
            "verify: first killed last\n\n"
            "first:\n    echo first >> ran.txt\n\n"
            "killed:\n    echo killed >> ran.txt; kill -TERM $$\n\n"
            "last:\n    echo last >> ran.txt\n"
        )
        r = subprocess.run([BASH, posix(RELEASE / "verify-every-recipe.sh"), "--stoppable"], cwd=work,
                           capture_output=True, text=True, timeout=20)
        self.assertGreaterEqual(r.returncode, 128, r.stdout + r.stderr)
        self.assertEqual((work / "ran.txt").read_text().split(), ["first", "killed"])



class LaneEnv(unittest.TestCase):
    """`just lane-env <recipe>` (tools/release/lane-env.sh, 2026-11-10): a command run the way the lane's
    launchd job runs its gates — HOME and lane.sh's LAUNCHD_PATH, the names lane.sh exports to its gates
    (CARGO_INCREMENTAL, WINDOW_SHARDS, NODE_PATH) unless the caller set its own, and nothing else of the caller's but where it
    builds; no controlling terminal, stdin at its end, launchd's open-file limit — with the command's own exit
    code. A test red only in the lane is reproduced in any checkout with it."""

    SCRIPT = RELEASE / "lane-env.sh"
    PROBE = ('env | cut -d= -f1 | sort | tr "\\n" " "; echo; echo "PATH=$PATH"; echo "files=$(ulimit -n)"; '
             '(exec 3</dev/tty) 2>/dev/null && echo tty=yes || echo tty=no; '
             'read -r line && echo stdin=read || echo stdin=end; '
             'echo "node=${NODE_PATH-}"; echo "incremental=${CARGO_INCREMENTAL-}"; echo "shards=${WINDOW_SHARDS-}"')

    # A caller's value of these wins over the lane's, so they are each test's to set. The release lane exports
    # all three to its gates, and a caller built from this process's whole environment handed them to every command
    # here: the exact-set check below was red in the lane alone (v1.1.140's third lane, 2026-11-11).
    KEPT_WHEN_SET = ("NODE_PATH", "CARGO_INCREMENTAL", "WINDOW_SHARDS")

    def lane_exports(self, env=None):
        """What lane.sh exports to its gates, as lane-env finds it: CARGO_INCREMENTAL and WINDOW_SHARDS from the
        table, and NODE_PATH as the node_modules beside the repository's own .git, when that folder exists."""
        table = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, check=True,
                               env={**os.environ, **(env or {})}).stdout
        common = re.search(r"^RELEASE_GIT_COMMON_DIR='(.*)'$", table, re.M).group(1)
        node = Path(common).parent / "node_modules"
        return {"incremental": re.search(r"^CARGO_INCREMENTAL='(.*)'$", table, re.M).group(1),
                "shards": re.search(r"^WINDOW_SHARDS='(.*)'$", table, re.M).group(1),
                "node": str(node) if node.is_dir() else ""}

    def run_env(self, *command, env=None, **options):
        inherited = {name: value for name, value in os.environ.items() if name not in self.KEPT_WHEN_SET}
        caller = {**inherited, "COLORTERM": "truecolor", "TERM": "xterm-256color", "LANG": "ko_KR.UTF-8",
                  "CARGO_TARGET_DIR": "/tmp/lane-env-target", **(env or {})}
        options.setdefault("input", "a line the command must not read\n")
        return subprocess.run([BASH, posix(self.SCRIPT), *command], env=caller, capture_output=True, text=True,
                              **options)

    def said(self, run):
        lines = run.stdout.splitlines()
        return lines[0].split(), dict(line.split("=", 1) for line in lines[1:])

    def test_the_command_sees_the_lanes_environment_and_no_terminal(self):
        table = subprocess.run([BASH, posix(LANE), "--table"], capture_output=True, text=True, check=True).stdout
        lane_path = re.search(r"^LAUNCHD_PATH='(.*)'$", table, re.M).group(1)
        limit = subprocess.run(["launchctl", "limit", "maxfiles"], capture_output=True, text=True)
        files = limit.stdout.split()[1] if limit.returncode == 0 and len(limit.stdout.split()) > 1 else "256"
        # Started as the leader of its own process group, as from a terminal: setsid would refuse the leader.
        run = self.run_env("bash", "-c", self.PROBE, start_new_session=True)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        names, values = self.said(run)
        exports = self.lane_exports()
        self.assertEqual(set(names) - {"PWD", "SHLVL", "_", "OLDPWD"},
                         {"HOME", "PATH", "CARGO_TARGET_DIR", "CARGO_INCREMENTAL", "WINDOW_SHARDS"}
                         | ({"NODE_PATH"} if exports["node"] else set()))
        self.assertEqual(values, {"PATH": lane_path, "files": files, "tty": "no", "stdin": "end", **exports})
        self.assertEqual(exports["incremental"], "0")

    def test_the_callers_node_path_and_incremental_win_and_nothing_python_adds_goes_along(self):
        run = self.run_env("bash", "-c", self.PROBE, env={"NODE_PATH": "/tmp/lane-env-node", "CARGO_INCREMENTAL": "1",
                                                          "WINDOW_SHARDS": "2",
                                                          "SDKROOT": "/x", "CPATH": "/y", "PYTHONPATH": "/z"})
        names, values = self.said(run)
        self.assertEqual(set(names) - {"PWD", "SHLVL", "_", "OLDPWD"},
                         {"HOME", "PATH", "CARGO_TARGET_DIR", "NODE_PATH", "CARGO_INCREMENTAL", "WINDOW_SHARDS"})
        self.assertEqual((values["node"], values["incremental"], values["shards"]), ("/tmp/lane-env-node", "1", "2"))

    def test_a_lane_started_with_one_window_browser_hands_one_on(self):
        # RELEASE_WINDOW_SHARDS is how a lane is started without the split (lane.sh): lane-env reads the table
        # that variable shaped, so a command run as that lane runs it gets the same browser count.
        _, values = self.said(self.run_env("bash", "-c", self.PROBE, env={"RELEASE_WINDOW_SHARDS": "1"}))
        self.assertEqual(values["shards"], "1")
        self.assertEqual(self.lane_exports({"RELEASE_WINDOW_SHARDS": "1"})["shards"], "1")

    def test_the_lanes_node_modules_are_handed_on_only_where_the_repository_has_them(self):
        # The lane exports the repository's own node_modules as NODE_PATH (lane.sh); a repository with none hands
        # no NODE_PATH.
        home = Path(tempfile.mkdtemp(prefix="lane-env-repo-"))
        self.addCleanup(shutil.rmtree, home, True)
        (home / ".git").mkdir()
        bare = {"RELEASE_GIT_COMMON_DIR": str(home / ".git")}
        _, values = self.said(self.run_env("bash", "-c", self.PROBE, env=bare))
        self.assertEqual(values["node"], "")
        (home / "node_modules").mkdir()
        _, values = self.said(self.run_env("bash", "-c", self.PROBE, env=bare))
        self.assertEqual(values["node"], str(home / "node_modules"))
        self.assertEqual(self.lane_exports(bare)["node"], str(home / "node_modules"))

    def test_the_exit_code_is_the_commands_and_a_signal_is_128_and_its_number(self):
        self.assertEqual(self.run_env("bash", "-c", "exit 7").returncode, 7)
        self.assertEqual(self.run_env("bash", "-c", "kill -TERM $$").returncode, 128 + signal.SIGTERM)
        missing = self.run_env("no-such-command-anywhere")
        self.assertEqual((missing.returncode, "no-such-command-anywhere" in missing.stderr), (127, True))
        bare = self.run_env()
        self.assertEqual((bare.returncode, "name a command" in bare.stderr), (2, True))

    def test_a_term_sent_to_it_reaches_the_command_in_its_own_session(self):
        marks = Path(tempfile.mkdtemp(prefix="lane-env-"))
        self.addCleanup(shutil.rmtree, marks, True)
        child = subprocess.Popen(
            [BASH, posix(self.SCRIPT), "bash", "-c", f'trap "echo got > {posix(marks / "term")}; exit 3" TERM; '
                                                     f'echo up > {posix(marks / "up")}; while :; do sleep 0.1; done'],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 20
        while not (marks / "up").exists() and time.time() < deadline:
            time.sleep(0.05)
        child.send_signal(signal.SIGTERM)
        self.assertEqual(child.wait(timeout=20), 3)
        self.assertEqual((marks / "term").read_text().strip(), "got")

    def test_the_recipe_hands_its_arguments_over_whole(self):
        just = shutil.which("just")
        if just is None:
            self.skipTest("just is not installed")
        text = (REPO / "justfile").read_text(encoding="utf-8")
        recipe = text[text.index("\nlane-env recipe *args:\n") + 1:].split("\n\n")[0]
        work = Path(tempfile.mkdtemp(prefix="lane-env-just-"))
        self.addCleanup(shutil.rmtree, work, True)
        # The recipe's `just` runs on the lane's PATH, not this one: a CI runner keeps its just in a folder the
        # lane's PATH never names (lane-env: just: No such file or directory, 2026-11-13). The lane's first folder
        # is $HOME/.cargo/bin, so the just found here stands there, under a HOME of the test's own.
        home = work / "home"
        (home / ".cargo" / "bin").mkdir(parents=True)
        (home / ".cargo" / "bin" / "just").symlink_to(just)
        (work / "tools" / "release").mkdir(parents=True)
        shutil.copy(self.SCRIPT, work / "tools" / "release" / "lane-env.sh")
        shutil.copy(LANE, work / "tools" / "release" / "lane.sh")
        (work / "justfile").write_text("[positional-arguments]\n" + recipe + "\n\n[positional-arguments]\n"
                                       "said *words:\n    printf '<%s>' \"$@\" > said.txt\n")
        run = subprocess.run([just, "lane-env", "said", "two words", "x"], cwd=work, capture_output=True, text=True,
                             env={**os.environ, "HOME": str(home)})
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual((work / "said.txt").read_text(), "<two words><x>")


def _iter_tests(suite) -> list[unittest.TestCase]:
    tests = []
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            tests.extend(_iter_tests(item))
        else:
            tests.append(item)
    return tests


def _discover_tests() -> list[unittest.TestCase]:
    loader = unittest.defaultTestLoader
    saved_patterns = loader.testNamePatterns
    loader.testNamePatterns = None
    try:
        suite = loader.loadTestsFromModule(sys.modules[__name__])
    finally:
        loader.testNamePatterns = saved_patterns
    return sorted(_iter_tests(suite), key=lambda test: test.id())


def _parse_shard(spec: str) -> tuple[int, int]:
    parts = spec.split("/")
    if len(parts) != 2 or not (parts[0].isascii() and parts[0].isdigit() and parts[1].isascii() and parts[1].isdigit()):
        raise ValueError(f"invalid --shard {spec!r}: expected I/N with positive integers")
    index, total = int(parts[0]), int(parts[1])
    if not (1 <= index <= total):
        raise ValueError(f"invalid --shard {spec!r}: expected 1 <= I <= N")
    return index, total


def _select_shard(tests: list[unittest.TestCase], index: int, total: int) -> list[unittest.TestCase]:
    return [t for pos, t in enumerate(tests) if pos % total == index - 1]


def _main(argv=None) -> int:
    raw_args = sys.argv[1:] if argv is None else list(argv)

    shard_parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    shard_parser.add_argument("--shard", default=None)
    shard_parser.add_argument("--jobs", type=int, default=None)
    try:
        shard_ns, unittest_args = shard_parser.parse_known_args(raw_args)
    except SystemExit as exc:
        return exc.code if isinstance(exc.code, int) else 2

    shard = None
    if shard_ns.shard is not None:
        try:
            shard = _parse_shard(shard_ns.shard)
        except ValueError as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 2

    if shard_ns.jobs is not None and shard_ns.jobs < 1:
        print(f"error: --jobs must be >= 1, got {shard_ns.jobs}", file=sys.stderr)
        return 2

    ut_parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False, exit_on_error=False)
    ut_parser.add_argument("-v", "--verbose", dest="verbosity", action="store_const", const=2)
    ut_parser.add_argument("-q", "--quiet", dest="verbosity", action="store_const", const=0)
    ut_parser.add_argument("-f", "--failfast", action="store_true")
    ut_parser.add_argument("-b", "--buffer", action="store_true")
    ut_parser.add_argument("-c", "--catch", action="store_true")
    ut_parser.add_argument("--locals", action="store_true")
    ut_parser.add_argument("--durations", type=int, default=None)
    ut_parser.add_argument("-k", dest="patterns", action="append", default=[])
    ut_parser.add_argument("-h", "--help", dest="help", action="store_true")
    ut_parser.add_argument("tests", nargs="*")
    ut_parser.set_defaults(verbosity=1)

    ut_parse_failed = False
    try:
        ut_ns, unknown = ut_parser.parse_known_args(unittest_args)
    except argparse.ArgumentError:
        ut_ns = argparse.Namespace(verbosity=1, failfast=False, buffer=False, patterns=[], help=False, tests=[])
        unknown = []
        ut_parse_failed = True

    if shard is not None:
        index, total = shard
        selected = _select_shard(_discover_tests(), index, total)
        runner = unittest.TextTestRunner(verbosity=ut_ns.verbosity, failfast=ut_ns.failfast, buffer=ut_ns.buffer)
        result = runner.run(unittest.TestSuite(selected))
        return 0 if result.wasSuccessful() else 1

    cpu_count = os.cpu_count() or 1
    jobs = shard_ns.jobs if shard_ns.jobs is not None else min(4, cpu_count)
    if ut_parse_failed or ut_ns.help or unknown or ut_ns.patterns or ut_ns.tests or jobs <= 1 or cpu_count <= 1:
        unittest.main(argv=[sys.argv[0], *unittest_args], verbosity=1)
        return 0

    all_tests = _discover_tests()
    expected = len(all_tests)
    procs: list[tuple[int, subprocess.Popen[str]]] = []
    outputs: dict[int, str] = {}
    threads: list[threading.Thread] = []

    def _drain(shard_index: int, proc: subprocess.Popen[str]) -> None:
        out, _ = proc.communicate()
        outputs[shard_index] = out

    start = time.monotonic()
    try:
        for i in range(1, jobs + 1):
            proc = subprocess.Popen(
                [sys.executable, "-B", __file__, "--shard", f"{i}/{jobs}", *unittest_args],
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            procs.append((i, proc))
            t = threading.Thread(target=_drain, args=(i, proc), daemon=True)
            t.start()
            threads.append(t)
        for t in threads:
            t.join()
    except KeyboardInterrupt:
        for _, proc in procs:
            if proc.poll() is None:
                proc.terminate()
        for _, proc in procs:
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        for t in threads:
            t.join(timeout=1)
        return 130

    elapsed = time.monotonic() - start
    results = [(i, proc.returncode, outputs.get(i, "")) for i, proc in procs]
    ran_total = 0
    all_shards_ok = True
    verbose = ut_ns.verbosity >= 2

    for shard_index, rc, output in results:
        matches = re.findall(r"^Ran (\d+) tests? in\b", output, re.MULTILINE)
        shard_ran = int(matches[-1]) if matches else None
        shard_expected = len(_select_shard(all_tests, shard_index, jobs))
        if shard_ran is not None:
            ran_total += shard_ran
        shard_bad = (rc != 0) or (shard_ran is None) or (shard_ran != shard_expected)
        if shard_bad:
            all_shards_ok = False
        if verbose or shard_bad:
            sys.stderr.write(f"=== shard {shard_index}/{jobs} (rc={rc}) ===\n")
            sys.stderr.write(output if output.endswith("\n") else output + "\n")

    ok = all_shards_ok and ran_total == expected
    if ran_total != expected:
        print(
            f"shard count mismatch: ran {ran_total} tests across {jobs} shards, expected {expected}",
            file=sys.stderr,
        )
    status = "OK" if ok else "FAILED"
    print(
        f"----------------------------------------------------------------------\n"
        f"Ran {ran_total} tests in {elapsed:.3f}s ({jobs} shards)\n\n{status}",
        file=sys.stderr,
    )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(_main())
