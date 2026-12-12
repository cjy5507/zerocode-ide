#!/usr/bin/env python3
"""Exercise the zo-ide/justfile stray-zo recipe in isolated temporary trees."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from posix_shell import BASH, WINDOWS_ENV, posix


def write_program(folder, name, body):
    script = Path(folder) / name
    script.write_bytes(("#!/bin/sh\n" + body).encode("utf-8"))
    script.chmod(0o755)
    if os.name == "nt":
        script.with_suffix(".cmd").write_bytes(
            f'@"{BASH}" "{posix(script)}" %*\r\n@exit /b %errorlevel%\r\n'.encode("utf-8")
        )
    return script


REPO = Path(__file__).resolve().parents[3]
ZO_JUSTFILE = REPO / "zo-ide" / "justfile"
JUST = shutil.which("just")


@unittest.skipUnless(JUST, "requires just on PATH")
class StrayZoRecipeTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="stray-zo-recipe-"))
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.project = self.root / "zo-ide"
        self.project.mkdir()
        (self.project / "justfile").write_text(ZO_JUSTFILE.read_text(encoding="utf-8"), encoding="utf-8")
        (self.project / "crates" / "runtime" / "src").mkdir(parents=True)
        (self.project / "crates" / "runtime" / "src" / "lib.rs").write_text("", encoding="utf-8")
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.calls_file = self.root / "cargo-calls"
        write_program(
            self.bin,
            "cargo",
            'printf "%s\\n" "$*" >> "$STRAY_ZO_CARGO_CALLS"\nexit 0\n',
        )

    def run_stray_zo(self, *, path_prefix=(), isolated_path=None):
        env = dict(WINDOWS_ENV) if os.name == "nt" else {}
        base_path = isolated_path if isolated_path is not None else os.environ.get("PATH", "")
        prefix = [str(p) for p in (*path_prefix, self.bin)]
        env["PATH"] = os.pathsep.join([*prefix, base_path]) if base_path else os.pathsep.join(prefix)
        env["STRAY_ZO_CARGO_CALLS"] = str(self.calls_file)
        return subprocess.run(
            [JUST, "--justfile", str(self.project / "justfile"), "stray-zo"],
            cwd=self.project,
            env=env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=30,
        )

    def cargo_calls(self):
        if not self.calls_file.exists():
            return []
        return self.calls_file.read_text(encoding="utf-8").splitlines()

    def test_clean_tree_passes_without_invoking_cargo(self):
        result = self.run_stray_zo()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.cargo_calls(), [])

    def test_dirty_empty_nested_and_hidden_dot_zo_fail_with_guidance_without_cargo(self):
        (self.project / "crates" / "runtime" / ".zo").mkdir()
        (self.project / "crates" / "tools" / ".hidden" / "nested" / ".zo" / "turns").mkdir(parents=True)
        result = self.run_stray_zo()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("crates/runtime/.zo", result.stdout)
        self.assertIn("crates/tools/.hidden/nested/.zo", result.stdout)
        self.assertNotIn("turns", result.stdout)
        self.assertIn("ZO_ARTIFACT_STORE", result.stdout)
        self.assertIn("ZO_TRACE_ROOT", result.stdout)
        self.assertIn(".gitignore", result.stdout)
        self.assertEqual(self.cargo_calls(), [])

    def test_skipped_directories_are_ignored_without_cargo(self):
        for rel in (
            "crates/zo-ide/target/debug/.zo/turns",
            "crates/ui/node_modules/pkg/.zo",
            "crates/api/.git/hooks/.zo",
        ):
            (self.project / rel).mkdir(parents=True)
        result = self.run_stray_zo()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.cargo_calls(), [])

    def test_whitespace_in_paths_works_clean_and_dirty_without_cargo(self):
        clean_dir = self.project / "crates" / "with space" / "src"
        clean_dir.mkdir(parents=True)
        (clean_dir / "lib.rs").write_text("", encoding="utf-8")
        clean = self.run_stray_zo()
        self.assertEqual(clean.returncode, 0, clean.stdout)
        self.assertEqual(self.cargo_calls(), [])

        dirty = self.project / "crates" / "with space" / "nested dir" / ".zo"
        dirty.mkdir(parents=True)
        failed = self.run_stray_zo()
        self.assertNotEqual(failed.returncode, 0, failed.stdout)
        self.assertIn("crates/with space/nested dir/.zo", failed.stdout)
        self.assertEqual(self.cargo_calls(), [])

    def test_symlinks_are_not_followed_and_dot_zo_symlink_is_ignored(self):
        external = self.root / "external"
        (external / ".zo" / "turns").mkdir(parents=True)
        (external / "target_dir").mkdir()
        try:
            (self.project / "crates" / "runtime" / "linked").symlink_to(external, target_is_directory=True)
            (self.project / "crates" / "runtime" / ".zo").symlink_to(external / "target_dir", target_is_directory=True)
            (self.project / "crates" / "runtime" / "broken").symlink_to(self.root / "missing")
        except OSError as exc:
            self.skipTest(f"symlinks unavailable: {exc}")
        result = self.run_stray_zo()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(self.cargo_calls(), [])

    def test_find_errors_never_pass_and_do_not_call_cargo(self):
        bad_find = self.root / "bad-find"
        bad_find.mkdir()
        write_program(bad_find, "find", 'echo "find: simulated failure" >&2\nexit 2\n')
        failing = self.run_stray_zo(path_prefix=[bad_find])
        self.assertNotEqual(failing.returncode, 0, failing.stdout)
        self.assertEqual(self.cargo_calls(), [])

        if os.name == "posix" and os.geteuid() != 0:
            locked = self.project / "crates" / "locked"
            locked.mkdir()
            locked.chmod(0o000)
            try:
                unreadable = self.run_stray_zo()
            finally:
                locked.chmod(0o755)
            self.assertNotEqual(unreadable.returncode, 0, unreadable.stdout)
            self.assertEqual(self.cargo_calls(), [])

        shutil.rmtree(self.project / "crates")
        missing = self.run_stray_zo()
        self.assertNotEqual(missing.returncode, 0, missing.stdout)
        self.assertEqual(self.cargo_calls(), [])

    def test_fresh_scan_every_run_and_verify_order_preserved(self):
        first = self.run_stray_zo()
        self.assertEqual(first.returncode, 0, first.stdout)

        stray = self.project / "crates" / "runtime" / ".zo"
        stray.mkdir()
        second = self.run_stray_zo()
        self.assertNotEqual(second.returncode, 0, second.stdout)
        self.assertIn("crates/runtime/.zo", second.stdout)

        shutil.rmtree(stray)
        third = self.run_stray_zo()
        self.assertEqual(third.returncode, 0, third.stdout)
        self.assertEqual(self.cargo_calls(), [])

        verify_lines = [line for line in ZO_JUSTFILE.read_text(encoding="utf-8").splitlines() if line.startswith("verify:")]
        self.assertEqual(verify_lines, ["verify: fmt-check doc clippy test stray-zo win-check-if-available"])

    @unittest.skipUnless(os.name == "posix", "uses POSIX sh and PATH isolation")
    def test_missing_finder_falls_back_to_cargo_and_windows_find_exe_is_bypassed(self):
        only_sh = self.root / "only-sh"
        only_sh.mkdir()
        (only_sh / "sh").symlink_to("/bin/sh")
        fallback = self.run_stray_zo(isolated_path=str(only_sh))
        self.assertEqual(fallback.returncode, 0, fallback.stdout)
        self.assertEqual(self.cargo_calls(), ["test --workspace --test stray_dot_zo"])

        self.calls_file.unlink()
        win_sys32 = self.root / "Windows" / "System32"
        win_sys32.mkdir(parents=True)
        write_program(win_sys32, "find", 'echo "FIND: Parameter format not correct" >&2\nexit 2\n')
        write_program(win_sys32, "uname", 'echo "MINGW64_NT-10.0"\n')
        bypass_clean = self.run_stray_zo(isolated_path=str(win_sys32), path_prefix=[only_sh])
        self.assertEqual(bypass_clean.returncode, 0, bypass_clean.stdout)
        self.assertEqual(self.cargo_calls(), [])

        (self.project / "crates" / "runtime" / ".zo").mkdir()
        bypass_dirty = self.run_stray_zo(isolated_path=str(win_sys32), path_prefix=[only_sh])
        self.assertNotEqual(bypass_dirty.returncode, 0, bypass_dirty.stdout)
        self.assertIn("crates/runtime/.zo", bypass_dirty.stdout)
        self.assertEqual(self.cargo_calls(), [])


if __name__ == "__main__":
    unittest.main()
