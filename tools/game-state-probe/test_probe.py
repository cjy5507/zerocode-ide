"""The probe itself: built from the helper's Core sources as build.py builds it, then run over one
committed scene. A kernel call the probe no longer spells right fails here; the summary's own
tests read made-up rows and cannot tell. No timing is judged, only that every series was measured.
"""
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from build import ROOT, command
from summarize import summarize

FIXTURES = ROOT / "crates/zerocode-core/fixtures/game-state"


class ProbeTests(unittest.TestCase):
    def run_to_the_end(self, *arguments):
        done = subprocess.run([str(argument) for argument in arguments], capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)

    def test_it_builds_with_the_helpers_kernel_and_measures_a_committed_scene(self):
        with tempfile.TemporaryDirectory() as scratch:
            probe, scenes, out = (Path(scratch, name) for name in ("probe", "scenes.json", "out.json"))
            self.run_to_the_end(*command(probe))
            fixture = json.loads((FIXTURES / "scenes.json").read_text())
            fixture["scenes"] = [scene for scene in fixture["scenes"] if scene["id"] == "heldout-01"]
            scenes.write_text(json.dumps(fixture))
            self.run_to_the_end(probe, "measure", scenes, FIXTURES / "scenes", out)
            report = json.loads(out.read_text())
        self.assertEqual({len(row["ns"]) for row in report["rows"]}, {report["timed"]})
        work = {line["series"]: line["work"] for line in summarize(report)["series"]}
        self.assertEqual(set(work), {"cells", "blobs-detector", "blobs-tick", "template-128-step2-stride2",
                                     "template-128-step1-stride1", "motion-256-step4"})
        self.assertEqual(work["blobs-tick"], report["limits"]["max_tick_samples"])


if __name__ == "__main__":
    unittest.main()
