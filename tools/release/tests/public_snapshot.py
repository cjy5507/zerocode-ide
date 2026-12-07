"""What a public source snapshot left out. tools/release/publish-source.sh lists the folders it leaves out of the
public tree, one a line, in MARK at the snapshot's top. A test that reads a file in one of them is skipped there and
says why on one line; the development repository never has MARK, so there a file that is not there stays red."""

import sys
import unittest

MARK = ".public-snapshot"


def left_out(repo, path):
    """The folder holding PATH (a path under REPO) that REPO, a public source snapshot, left out; None anywhere else."""
    try:
        folders = (repo / MARK).read_text().split()
    except FileNotFoundError:
        return None
    name = path.relative_to(repo).as_posix()
    return next((folder for folder in folders if name.startswith(folder + "/")), None)


def unless_left_out(repo, path):
    """A test decorator: the test runs, unless REPO is a public source snapshot that left PATH out; then it is skipped
    and one line says why."""
    folder = left_out(repo, path)
    if folder is None:
        return lambda test: test
    why = f"this public source snapshot leaves {folder} out ({MARK}, written by tools/release/publish-source.sh)"

    def skipped(test):
        print(f"SKIPPED {test.__qualname__} — {why}", file=sys.stderr)
        return unittest.skip(why)(test)
    return skipped
