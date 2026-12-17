"""Deterministic regression tests for real computer-bench run evidence.

Covers failed first attempts, observed act-to-act gaps without bridging absent
intermediate timestamps, missing/invalid durations, aborted/invalid sample
accounting, lane separation against oracle timing, and mixed wire-model groups.
"""

from __future__ import annotations

import json
import os
import tempfile
import unittest

import tally


def _write_run(
    root: str,
    name: str,
    *,
    bench: dict,
    steps: list[dict],
) -> str:
    folder = os.path.join(root, name)
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, tally.BENCH_RUN), "w", encoding="utf-8") as handle:
        json.dump(bench, handle)
    with open(os.path.join(folder, tally.STEPS), "w", encoding="utf-8") as handle:
        for row in steps:
            handle.write(json.dumps(row) + "\n")
    return folder


def _bench_run(**overrides) -> dict:
    body = {
        "schema": 1,
        "scenario": "search-submit",
        "lane": "live",
        "hands_proved": True,
        "started_at_ms": 1000,
        "run_wall_ms": 4000,
        "tokens_total": 1200,
        "tool_calls": {"Computer": 3},
        "setup": {"ok": True},
        "exit": {"code": 0, "timed_out": False},
        "oracle": {"pass": True},
        "config": {"id": "drive", "wire_model": "m1", "effort": None},
    }
    body.update(overrides)
    return body


class RealEvidenceRegressionTest(unittest.TestCase):
    def test_failed_first_attempt_and_failed_run_kept_in_distributions(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            # Passed run whose first acting step failed, followed by a look and two retries/acts.
            passed_dir = _write_run(
                root,
                "run-1",
                bench=_bench_run(started_at_ms=1000, run_wall_ms=3200, oracle={"pass": True, "ms": 900}),
                steps=[
                    {"n": 1, "at_epoch_ms": 1350, "tool": "computer", "verb": "click", "argv": ["click"], "ok": False, "acts": True},
                    {"n": 2, "at_epoch_ms": 1500, "tool": "computer", "verb": "screenshot", "argv": ["screenshot"], "ok": True},
                    {"n": 3, "at_epoch_ms": 1950, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                    {"n": 4, "at_epoch_ms": 2350, "tool": "computer", "verb": "type-text", "argv": ["type-text"], "ok": True, "acts": True},
                ],
            )
            # Failed run with a higher wall and slower retry gap; must not be discarded.
            failed_dir = _write_run(
                root,
                "run-2",
                bench=_bench_run(started_at_ms=5000, run_wall_ms=7800, oracle={"pass": False}),
                steps=[
                    {"n": 1, "at_epoch_ms": 5900, "tool": "computer", "verb": "click", "argv": ["click"], "ok": False, "acts": True},
                    {"n": 2, "at_epoch_ms": 7100, "tool": "computer", "verb": "press-key", "argv": ["press-key"], "ok": True, "acts": True},
                ],
            )
            rows = [tally.measure(passed_dir), tally.measure(failed_dir)]
            self.assertEqual(rows[0]["first_act_ms"], 350)
            self.assertEqual(rows[0]["act_gaps_ms"], [600, 400])
            self.assertEqual(rows[0]["failed_steps"], 1)
            self.assertEqual(rows[0]["run_wall_ms"], 3200, "agent wall must exclude oracle stage")
            self.assertEqual(rows[0]["oracle_ms"], 900)
            self.assertEqual((rows[1]["success"], rows[1]["first_act_ms"], rows[1]["act_gaps_ms"]), (False, 900, [1200]))

            summary = tally.summarize(rows)["search-submit|live|drive"]
            self.assertEqual((summary["runs"], summary["judged"], summary["passed"]), (2, 2, 1))
            self.assertEqual((summary["median_first_act_ms"], summary["n_first_act_ms"]), (625.0, 2))
            self.assertEqual((summary["median_run_wall_ms"], summary["n_run_wall_ms"]), (5500.0, 2))
            self.assertEqual(summary["distributions"]["first_act_ms"], {"n": 2, "p50": 625.0, "p95": 900})
            self.assertEqual(summary["distributions"]["run_wall_ms"], {"n": 2, "p50": 5500.0, "p95": 7800})
            self.assertEqual(summary["distributions"]["act_gap_ms"], {"n": 3, "p50": 600, "p95": 1200})

    def test_missing_and_invalid_timestamps_never_bridge_or_fabricate_zeroes(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            # First acting step lacks timestamp -> first_act_ms is missing; absent middle timestamp is not bridged.
            gap_dir = _write_run(
                root,
                "gap-run",
                bench=_bench_run(started_at_ms=1000, run_wall_ms=None, oracle={"pass": True, "ms": 750}),
                steps=[
                    {"n": 1, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                    {"n": 2, "at_epoch_ms": 2000, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                    {"n": 3, "at_epoch_ms": None, "tool": "computer", "verb": "type-text", "argv": ["type-text"], "ok": True, "acts": True},
                    {"n": 4, "at_epoch_ms": 3500, "tool": "computer", "verb": "press-key", "argv": ["press-key"], "ok": True, "acts": True},
                    {"n": 5, "at_epoch_ms": 3950, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                ],
            )
            # Negative / boolean / reversed timestamps must be dropped as missing, never clamped to 0.
            bad_dir = _write_run(
                root,
                "bad-run",
                bench=_bench_run(started_at_ms=5000, run_wall_ms=-25),
                steps=[
                    {"n": 1, "at_epoch_ms": 4800, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                    {"n": 2, "at_epoch_ms": 4700, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                ],
            )
            gap_row = tally.measure(gap_dir)
            bad_row = tally.measure(bad_dir)
            self.assertIsNone(gap_row["first_act_ms"])
            self.assertIsNone(gap_row["run_wall_ms"], "missing agent wall must not fall back to oracle_ms")
            self.assertEqual(gap_row["act_gaps_ms"], [450], "absent middle acting timestamp must not be bridged")
            self.assertIsNone(bad_row["first_act_ms"])
            self.assertIsNone(bad_row["run_wall_ms"])
            self.assertEqual(bad_row["act_gaps_ms"], [])

            all_missing = tally.summarize([bad_row])["search-submit|live|drive"]
            self.assertEqual(all_missing["distributions"]["first_act_ms"], {"n": 0, "p50": None, "p95": None})
            self.assertEqual(all_missing["distributions"]["run_wall_ms"], {"n": 0, "p50": None, "p95": None})
            self.assertEqual(all_missing["distributions"]["act_gap_ms"], {"n": 0, "p50": None, "p95": None})
            self.assertIn("— | — | —", tally.render({"search-submit|live|drive": all_missing}))

    def test_mixed_wire_models_unknown_runs_aborts_and_lanes_stay_identifiable(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            d1 = _write_run(
                root,
                "live-m1",
                bench=_bench_run(config={"id": "drive", "wire_model": "m1"}, started_at_ms=1000, run_wall_ms=3000),
                steps=[{"n": 1, "at_epoch_ms": 1400, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True}],
            )
            d2 = _write_run(
                root,
                "live-m2",
                bench=_bench_run(config={"id": "drive", "wire_model": "m2"}, started_at_ms=2000, run_wall_ms=5000),
                steps=[{"n": 1, "at_epoch_ms": 2800, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True}],
            )
            aborted = _write_run(
                root,
                "live-aborted",
                bench=_bench_run(
                    config={"id": "drive", "wire_model": None},
                    stopped_by="hotkey",
                    started_at_ms=3000,
                    run_wall_ms=3,
                    tokens_total=None,
                ),
                steps=[
                    {"n": 1, "at_epoch_ms": 3003, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                    {"n": 2, "at_epoch_ms": 3006, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                ],
            )
            invalid = _write_run(
                root,
                "live-invalid",
                bench=_bench_run(
                    config={"id": "drive", "wire_model": None},
                    started_at_ms=4000,
                    run_wall_ms=3,
                    tokens_total=None,
                ),
                steps=[
                    {"n": 1, "at_epoch_ms": 4003, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                    {"n": 2, "at_epoch_ms": 4006, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                ],
            )
            setup_failed = _write_run(
                root,
                "live-setup-failed",
                bench=_bench_run(
                    config={"id": "drive", "wire_model": None},
                    setup={"ok": False, "why": "window missing"},
                    started_at_ms=4500,
                    run_wall_ms=3,
                    tokens_total=None,
                ),
                steps=[
                    {"n": 1, "at_epoch_ms": 4503, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True},
                ],
            )
            hands = _write_run(
                root,
                "hands-ref",
                bench=_bench_run(lane="hands", config={"id": "hands", "wire_model": None}, started_at_ms=5000, run_wall_ms=1500),
                steps=[{"n": 1, "at_epoch_ms": 5100, "tool": "computer", "verb": "click", "argv": ["click"], "ok": True, "acts": True}],
            )

            summary = tally.summarize(tally.collect(root, bench_only=True))
            self.assertIn("search-submit|live|drive", summary)
            self.assertIn("search-submit|hands|hands", summary, "lanes must remain separate")
            self.assertEqual(summary["search-submit|hands|hands"]["distributions"]["run_wall_ms"], {"n": 1, "p50": 1500, "p95": 1500})

            live = summary["search-submit|live|drive"]
            self.assertEqual((live["runs"], live["judged"], live["passed"], live["aborted"], live["setup_failed"], live["invalid"]), (5, 2, 2, 1, 1, 1))
            self.assertEqual((live["median_first_act_ms"], live["n_first_act_ms"]), (600.0, 2))
            self.assertEqual((live["median_run_wall_ms"], live["n_run_wall_ms"]), (4000.0, 2))
            self.assertEqual(live["distributions"]["first_act_ms"], {"n": 2, "p50": 600.0, "p95": 800})
            self.assertEqual(live["distributions"]["run_wall_ms"], {"n": 2, "p50": 4000.0, "p95": 5000})
            self.assertEqual(live["distributions"]["act_gap_ms"], {"n": 0, "p50": None, "p95": None})
            self.assertEqual(live["wire_models"], ["m1", "m2"])
            self.assertEqual(sorted(live["by_wire_model"]), ["(missing)", "m1", "m2"])
            self.assertIsNone(live["by_wire_model"]["(missing)"]["wire_model"])
            self.assertEqual(
                (live["by_wire_model"]["(missing)"]["aborted"], live["by_wire_model"]["(missing)"]["setup_failed"], live["by_wire_model"]["(missing)"]["invalid"]),
                (1, 1, 1),
            )
            self.assertEqual(live["by_wire_model"]["(missing)"]["distributions"]["run_wall_ms"], {"n": 0, "p50": None, "p95": None})

            baseline = tally.summarize([tally.measure(d1)])
            self.assertEqual(tally.compare({"search-submit|live|drive": live}, baseline)["search-submit|live|drive"]["rate"], "mixed models")


if __name__ == "__main__":
    unittest.main()
