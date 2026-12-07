#!/usr/bin/env python3
"""publish-source.sh: what the public snapshot of a release tag carries, read
from a made-up repository published to a local bare one.

Run with: python3 tools/release/tests/test_publish_source.py
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from posix_shell import BASH, posix
from public_snapshot import MARK, left_out

SCRIPT = Path(__file__).resolve().parents[1] / "publish-source.sh"

FILES = {
    "README.md": "readme\n",
    "zo-ide/src/main.rs": "fn main() {}\n",
    "docs/design/note.md": "a design note\n",
    "zo-ide/docs/note.md": "a design note\n",
    ".github/workflows/verify.yml": "on: push\n",
}


class Snapshot(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        (root / "gitconfig").write_text("")
        # A home of its own and no global or system git config: the person's are never read.
        self.env = {**os.environ, "HOME": str(root), "GIT_CONFIG_GLOBAL": str(root / "gitconfig"), "GIT_CONFIG_NOSYSTEM": "1",
                    "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
                    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid"}
        self.source, self.public = root / "source", root / "public.git"
        for name, text in FILES.items():
            (self.source / name).parent.mkdir(parents=True, exist_ok=True)
            (self.source / name).write_text(text)
        for args in (["init", "-q", str(self.source)], ["-C", str(self.source), "add", "-A"],
                     ["-C", str(self.source), "commit", "-qm", "release"], ["-C", str(self.source), "tag", "v1.0.0"],
                     ["init", "-q", "--bare", str(self.public)]):
            subprocess.run(["git", *args], check=True, env=self.env, capture_output=True)

    def tearDown(self):
        self.tmp.cleanup()

    def test_the_snapshot_leaves_out_the_design_notes_and_the_workflows(self):
        # A workflow in the public repository re-ran this repository's CI on the
        # same tree, on the macOS runners this repository's own runs wait for:
        # 150 runs in 2026-11-13..12-06, one green, 631 runner hours.
        r = subprocess.run([BASH, posix(SCRIPT), "v1.0.0", "--replace-history", "--public-remote", posix(self.public)],
                           cwd=self.source, env=self.env, capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        listed = subprocess.run(["git", "-C", str(self.public), "ls-tree", "-r", "--name-only", "refs/tags/v1.0.0"],
                                check=True, env=self.env, capture_output=True, text=True).stdout.split()
        self.assertEqual(sorted(listed), sorted(["README.md", "zo-ide/src/main.rs", MARK]))
        # It lists what it left out, and a test that reads a file there is skipped by that list (public_snapshot.py).
        # The source has no list: there a workflow that is not there stays red.
        tree = Path(self.tmp.name) / "tree"
        subprocess.run(["git", "clone", "-q", "-b", "v1.0.0", str(self.public), str(tree)],
                       check=True, env=self.env, capture_output=True)
        self.assertEqual([left_out(tree, tree / name) for name in FILES],
                         [None, None, "docs", "zo-ide/docs", ".github/workflows"])
        self.assertIsNone(left_out(self.source, self.source / ".github" / "workflows" / "verify.yml"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
