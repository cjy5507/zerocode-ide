"""Validate reproduction arguments and stop conditions without launching any application."""
import contextlib
import io
import json
import pathlib
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

import input_source as probe


def marks():
    return {"pid": 42, "windowId": 73, "lookId": "test-look",
            "fields": [{"mark": 2, "value": "", "secret": False}],
            "items": [{"mark": 2, "elementIndex": 8}]}


def prepared(folder):
    owner = "0123456789ab"
    executable = folder / f"{probe.NAME}-{owner}.app" / "Contents/MacOS" / probe.NAME
    (folder / "session.json").write_text(json.dumps({
        "owner": owner, "bundle": f"{probe.BUNDLE_PREFIX}.{owner}",
        "swiftc": 0, "executable": str(executable),
    }))
    return executable


class InputSourcePlanTests(unittest.TestCase):
    def test_each_case_can_only_send_the_sample(self):
        target = ["--app", "pid:42", "--window-id", "73", "--no-screenshot"]
        for case in (*probe.CASES, *probe.FULL_SCREEN_CASES):
            with self.subTest(case=case):
                argv = probe.command_for(case, 42, 73, marks())
                if case.startswith("batch-"):
                    steps = json.loads(argv[2])
                    self.assertEqual(len(steps), 1)
                    self.assertEqual(argv[:2], ["batch", "--commands"])
                    argv = steps[0]
                if argv[0] in ("type-text", "press-key"):
                    flag = "--key" if argv[0] == "press-key" else "--text"
                    self.assertEqual(argv, [argv[0], *target, "--foreground", flag, "s"])
                elif case == "paste-text":
                    self.assertEqual(argv, [case, *target, "--background", "--text", "s"])
                elif case == "walk-value":
                    self.assertEqual(argv, ["set-value", "--mark", "2", "--look", "test-look", "--value", "s"])
                elif case == "set-value":
                    self.assertEqual(argv, [case, *target, "--element-index", "8", "--value", "s"])
                elif case == "hold-key":
                    self.assertEqual(argv, [case, "--foreground", "--key", "s", "--ms", "10"])
                else:
                    self.assertIn(case, ("key", "type"))
                    self.assertEqual(argv, [case, "--foreground", "--text" if case == "type" else "--key", "s"])

    def test_paste_never_takes_the_foreground_clipboard(self):
        self.assertNotIn("--foreground", probe.command_for("paste-text", 42, 73, marks()))

    def test_mismatched_marks_and_ambiguous_fields_stop(self):
        for change in ({"pid": 47}, {"windowId": 74}, {"lookId": ""}, {"fields": []},
                       {"fields": marks()["fields"] * 2}, {"items": []},
                       {"fields": [{"mark": 2, "value": "edited", "secret": False}]}):
            with self.subTest(change=change), self.assertRaises(probe.Stopped):
                probe.command_for("walk-value", 42, 73, {**marks(), **change})

    def test_front_source_focus_and_clock_are_checked_before_invocation(self):
        process = Mock(pid=42)
        process.poll.return_value = None
        active = {"pid": 42, "window": 73, "bundle": "fixture", "field": "unicode", "focused": True,
                  "interrupted": False, "source": probe.KOREAN, "updated": 20}
        with tempfile.TemporaryDirectory() as tmp, patch.object(probe.time, "monotonic", return_value=20), \
                patch.object(probe.subprocess, "Popen") as popen:
            state = pathlib.Path(tmp) / "state.json"
            for front, change in [(7, {}), (42, {"source": "other"}), (42, {"focused": False}),
                                  (42, {"interrupted": True}), (42, {"updated": 18}),
                                  (42, {"pid": 73}), (42, {"bundle": "other"}),
                                  (42, {"field": "writable"}), (42, {"window": 74})]:
                with self.subTest(front=front, change=change), patch.object(probe, "front_pid", return_value=front):
                    state.write_text(json.dumps({**active, **change}))
                    with self.assertRaises(probe.Stopped):
                        probe.computer(["type-text", "--text", "s"],
                                       lambda: probe.receiver(state, process, "fixture", "unicode", 73))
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

    def test_full_screen_cases_are_opt_in_and_the_scoped_unicode_case_is_in_the_default_set(self):
        optional = {"type", "key", "hold-key", "batch-type", "batch-key"}
        self.assertTrue(optional.isdisjoint(probe.CASES))
        self.assertEqual(set(probe.FULL_SCREEN_CASES), optional)
        self.assertIn("type-text-unicode", probe.CASES)
        help_text = io.StringIO()
        with patch("sys.argv", ["input_source.py", "run", "--help"]), contextlib.redirect_stdout(help_text), \
                self.assertRaises(SystemExit) as shown:
            probe.main()
        self.assertEqual(shown.exception.code, 0)
        flag_help = " ".join(help_text.getvalue().split()).rsplit("--allow-full-screen-frame", 1)[1]
        for detail in ("one full-screen PNG", "evidence folder", "seven days", "permission"):
            self.assertIn(detail, flag_help)
        for case in optional:
            args = ["input_source.py", "run", "fixture", case, "--approved-away"]
            with self.subTest(case=case), patch.object(probe, "run_case", return_value=0) as run:
                with patch("sys.argv", args), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                    probe.main()
                run.assert_not_called()
                with patch("sys.argv", [*args, "--allow-full-screen-frame"]):
                    self.assertEqual(probe.main(), 0)
                run.assert_called_once()

    def test_blocked_or_unknown_policy_stops_before_the_idle_wait(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = pathlib.Path(tmp)
            prepared(folder)
            for policy in ("background", None, "unknown"):
                payload = json.dumps({"ok": True, "result": {"inputPolicy": policy}})
                answer = subprocess.CompletedProcess([], 0, stdout=payload, stderr="")
                with self.subTest(policy=policy), patch.object(probe.subprocess, "run", return_value=answer) as control, \
                        patch.object(probe.time, "sleep", side_effect=AssertionError("slept before checking policy")), \
                        patch.object(probe.subprocess, "Popen") as launch:
                    with self.assertRaisesRegex(probe.Stopped, "foreground"):
                        probe.run_case(folder, "type-text")
                    self.assertEqual(control.call_args.args[0], ["zerocode-computer", "status", "--json"])
                    launch.assert_not_called()

    def test_stop_reply_precedes_fixture_shutdown_on_an_aborted_run(self):
        status = {"ok": True, "result": {"inputPolicy": "shared-desktop"}}
        stopped = {"ok": True, "result": {"stopped": True}}
        for outcome, must_stop in [(probe.Stopped("focus changed"), True), ("accessibility", True), ("synthetic", False)]:
            with self.subTest(outcome=outcome), tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
                folder = pathlib.Path(tmp)
                executable = prepared(folder)
                calls = []

                def control(verb):
                    calls.append(verb)
                    return 0, status if verb == "status" else stopped

                stack.enter_context(patch.object(probe, "control", side_effect=control))
                stack.enter_context(patch.object(probe, "require_idle"))
                stack.enter_context(patch.object(probe.time, "sleep"))
                stack.enter_context(patch.object(probe, "signal"))
                stack.enter_context(patch.object(probe, "Signals"))
                stack.enter_context(patch.object(probe.subprocess, "check_output", return_value=probe.KOREAN))
                launch = stack.enter_context(patch.object(probe.subprocess, "Popen"))
                launch.return_value.poll.return_value = None
                launch.return_value.kill.side_effect = lambda: calls.append("close")
                measure = stack.enter_context(patch.object(probe, "measure"))
                if isinstance(outcome, Exception):
                    measure.side_effect = outcome
                else:
                    measure.return_value = {"cu_rc": 0, "ok": True, "path": outcome, "received": "s"}
                output = stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
                rc = probe.run_case(folder, "type-text-unicode")
                row = json.loads(output.getvalue())
                self.assertEqual(launch.call_args.args[0][0], executable)
                self.assertEqual(launch.call_args.args[0][-1], "unicode")
                if must_stop:
                    self.assertNotEqual(rc, 0)
                    self.assertEqual(calls, ["status", "stop", "close"])
                    self.assertEqual(row["stop"], {"rc": 0, "answer": stopped})
                else:
                    self.assertEqual(rc, 0)
                    self.assertEqual(calls, ["status", "close"])
                    self.assertEqual(row["path"], "synthetic")


if __name__ == "__main__":
    unittest.main()
