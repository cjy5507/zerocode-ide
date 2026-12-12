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
RUST_GUARD = REPO / "zo-ide" / "crates" / "zo-ide" / "tests" / "stray_dot_zo.rs"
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
        write_program(self.bin, "cargo", 'printf "%s\\n" "$*" >> "$STRAY_ZO_CARGO_CALLS"\nexit 0\n')

    def run_stray_zo(self, *, isolated_path=None, cwd=None, working_dir=None):
        env = dict(WINDOWS_ENV) if os.name == "nt" else {}
        base_path = isolated_path if isolated_path is not None else os.environ.get("PATH", "")
        env["PATH"] = os.pathsep.join([str(self.bin), base_path]) if base_path else str(self.bin)
        env["STRAY_ZO_CARGO_CALLS"] = str(self.calls_file)
        cmd = [JUST, "--justfile", str(self.project / "justfile")]
        if working_dir is not None:
            cmd.extend(["--working-directory", str(working_dir)])
        cmd.append("stray-zo")
        return subprocess.run(
            cmd,
            cwd=cwd or self.project,
            env=env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=30,
        )

    def cargo_calls(self):
        return self.calls_file.read_text(encoding="utf-8").splitlines() if self.calls_file.exists() else []

    def test_clean_and_skipped_directories_pass_without_cargo(self):
        for rel in (
            "crates/with space/src",
            "crates/zo-ide/target/debug/.zo/turns",
            "crates/ui/node_modules/pkg/.zo",
            "crates/api/.git/hooks/.zo",
        ):
            (self.project / rel).mkdir(parents=True)
        result = self.run_stray_zo()
        self.assertEqual(result.returncode, 0, result.stdout)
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

    def test_dirty_dot_zo_variants_fail_with_guidance_without_cargo(self):
        (self.project / "crates" / "runtime" / ".zo").mkdir()
        (self.project / "crates" / "tools" / ".hidden" / "nested" / ".zo" / "turns").mkdir(parents=True)
        (self.project / "crates" / "with space" / "nested dir" / ".zo").mkdir(parents=True)
        result = self.run_stray_zo()
        self.assertNotEqual(result.returncode, 0, result.stdout)
        for expected in (
            "crates/runtime/.zo",
            "crates/tools/.hidden/nested/.zo",
            "crates/with space/nested dir/.zo",
            "ZO_ARTIFACT_STORE",
            "ZO_TRACE_ROOT",
            ".gitignore",
        ):
            self.assertIn(expected, result.stdout)
        self.assertNotIn("turns", result.stdout)
        self.assertEqual(self.cargo_calls(), [])

    def test_scan_errors_fail_without_cargo(self):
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

    def test_fresh_scan_standalone_cwd_and_verify_order_preserved(self):
        outside = self.run_stray_zo(cwd=self.root, working_dir=self.root)
        self.assertEqual(outside.returncode, 0, outside.stdout)

        stray = self.project / "crates" / "runtime" / ".zo"
        stray.mkdir()
        dirty = self.run_stray_zo(cwd=self.root)
        self.assertNotEqual(dirty.returncode, 0, dirty.stdout)
        self.assertIn("crates/runtime/.zo", dirty.stdout)

        shutil.rmtree(stray)
        cleaned = self.run_stray_zo()
        self.assertEqual(cleaned.returncode, 0, cleaned.stdout)
        self.assertEqual(self.cargo_calls(), [])

        verify_lines = [l for l in ZO_JUSTFILE.read_text(encoding="utf-8").splitlines() if l.startswith("verify:")]
        self.assertEqual(verify_lines, ["verify: fmt-check doc clippy test stray-zo win-check-if-available"])
        self.assertTrue(RUST_GUARD.is_file())

    @unittest.skipUnless(os.name == "posix", "uses POSIX sh and PATH isolation")
    def test_missing_python3_falls_back_to_cargo(self):
        only_sh = self.root / "only-sh"
        only_sh.mkdir()
        (only_sh / "sh").symlink_to("/bin/sh")
        fallback = self.run_stray_zo(isolated_path=str(only_sh))
        self.assertEqual(fallback.returncode, 0, fallback.stdout)
        self.assertEqual(self.cargo_calls(), ["test --workspace --test stray_dot_zo"])


if __name__ == "__main__":
    unittest.main()
