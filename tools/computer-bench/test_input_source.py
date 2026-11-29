"""Validate reproduction arguments and stop conditions without launching any application."""
import contextlib
import io
import json
import pathlib
import tempfile
import unittest
from unittest.mock import Mock, patch

import input_source as probe


def marks():
    return {"pid": 42, "windowId": 73, "lookId": "test-look",
            "fields": [{"mark": 2, "value": "", "secret": False}],
            "items": [{"mark": 2, "elementIndex": 8}]}


class InputSourcePlanTests(unittest.TestCase):
    def test_each_case_can_only_send_the_sample(self):
        target = ["--app", "pid:42", "--window-id", "73", "--no-screenshot"]
        for case in probe.CASES:
            with self.subTest(case=case):
                argv = probe.command_for(case, 42, 73, marks())
                if case.startswith("batch-"):
                    steps = json.loads(argv[2])
                    self.assertEqual(len(steps), 1)
                    self.assertEqual(argv[:2], ["batch", "--commands"])
                    argv = steps[0]
                if argv[0] in ("type-text", "paste-text", "press-key"):
                    flag = "--key" if argv[0] == "press-key" else "--text"
                    self.assertEqual(argv, [argv[0], *target, "--foreground", flag, "s"])
                elif case == "walk-value":
                    self.assertEqual(argv, ["set-value", "--mark", "2", "--look", "test-look", "--value", "s"])
                elif case == "set-value":
                    self.assertEqual(argv, [case, *target, "--element-index", "8", "--value", "s"])
                elif case == "hold-key":
                    self.assertEqual(argv, [case, "--foreground", "--key", "s", "--ms", "10"])
                else:
                    self.assertIn(case, ("key", "type"))
                    self.assertEqual(argv, [case, "--foreground", "--text" if case == "type" else "--key", "s"])

    def test_mismatched_marks_and_ambiguous_fields_stop(self):
        for change in ({"pid": 47}, {"windowId": 74}, {"lookId": ""}, {"fields": []},
                       {"fields": marks()["fields"] * 2}, {"items": []},
                       {"fields": [{"mark": 2, "value": "edited", "secret": False}]}):
            with self.subTest(change=change), self.assertRaises(probe.Stopped):
                probe.command_for("walk-value", 42, 73, {**marks(), **change})

    def test_front_source_focus_and_clock_are_checked_before_invocation(self):
        process = Mock(pid=42)
        process.poll.return_value = None
        active = {"pid": 42, "window": 73, "bundle": "fixture", "focused": True,
                  "interrupted": False, "source": probe.KOREAN, "updated": 20}
        with tempfile.TemporaryDirectory() as tmp, patch.object(probe.time, "monotonic", return_value=20), \
                patch.object(probe.subprocess, "Popen") as popen:
            state = pathlib.Path(tmp) / "state.json"
            for front, change in [(7, {}), (42, {"source": "other"}), (42, {"focused": False}),
                                  (42, {"interrupted": True}), (42, {"updated": 18}),
                                  (42, {"pid": 73}), (42, {"bundle": "other"})]:
                with self.subTest(front=front, change=change), patch.object(probe, "front_pid", return_value=front):
                    state.write_text(json.dumps({**active, **change}))
                    with self.assertRaises(probe.Stopped):
                        probe.computer(["key", "--key", "s"], lambda: probe.receiver(state, process, "fixture"))
            popen.assert_not_called()

    def test_idle_floor_and_live_deadline(self):
        self.assertGreaterEqual(probe.IDLE_SECONDS, 120)
        self.assertLessEqual(probe.LIVE_SECONDS + 1, 60)
        for idle, locked in [(119.9, False), (0, False), (150, True)]:
            with patch.object(probe.Bench, "hid_idle_s", return_value=idle), \
                    patch.object(probe.Bench, "screen_locked", return_value=locked), self.assertRaises(probe.Stopped):
                probe.require_idle()

    def test_run_requires_an_explicit_approved_absence(self):
        with patch("sys.argv", ["input_source.py", "run", "fixture", "type"]), \
                patch.object(probe, "run_case") as run, contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaises(SystemExit) as stopped:
            probe.main()
        self.assertEqual(stopped.exception.code, 2)
        run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
