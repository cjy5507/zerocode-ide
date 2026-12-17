"""End-to-end integration benchmark for Skydive-speed Drive mode.

Drives a local loopback JSON-RPC mock helper server to compare legacy multi-turn
automation against Skydive Drive across:
1. KREAM-shaped browser search (`batch --drive` + `watch --until quiet` and
   `walk --drive` with search-field Return chaining)
2. Multi-field reservation form entry
3. High-APM (`--speed fast`) RTS pointer sequence
4. Human-like minimum-jerk asymmetric cubic-Bezier trajectory with zero snap-back
   and immediate `person_pointing` physical takeover abort.
"""

from __future__ import annotations

import json
import math
import socket
import threading
import time
import unittest

# Mirrors `zerocode_core::computer_use_protocol::pointer` and `SmoothPointerPath.swift`.
GLIDE_MIN_MS = 90.0
GLIDE_MAX_MS = 320.0
FAST_GLIDE_MIN_MS = 24.0
FAST_GLIDE_MAX_MS = 110.0
GLIDE_REFERENCE_DISTANCE_PT = 1200.0
HAND_ARC_SHARE = 0.08
FAST_HAND_ARC_SHARE = 0.04
HAND_ARC_MAX_PT = 48.0
BEZIER_FIRST_CHORD_SHARE = 0.30
BEZIER_SECOND_CHORD_SHARE = 0.70
BEZIER_FIRST_ARC_MULTIPLIER = 1.6
BEZIER_SECOND_ARC_MULTIPLIER = 8.0 / 3.0 - BEZIER_FIRST_ARC_MULTIPLIER


def minimum_jerk(u: float) -> float:
    t = max(0.0, min(1.0, u))
    return t * t * t * (10.0 + t * (-15.0 + 6.0 * t))


def glide_duration_ms(start: tuple[float, float], end: tuple[float, float], fast: bool = False) -> int:
    dist = math.hypot(end[0] - start[0], end[1] - start[1])
    if dist < 0.5:
        return 0
    low = FAST_GLIDE_MIN_MS if fast else GLIDE_MIN_MS
    high = FAST_GLIDE_MAX_MS if fast else GLIDE_MAX_MS
    share = max(0.0, min(1.0, dist / GLIDE_REFERENCE_DISTANCE_PT))
    return int(round(low + (high - low) * share))


def hand_points(
    start: tuple[float, float],
    end: tuple[float, float],
    count: int,
    fast: bool = False,
) -> list[tuple[float, float]]:
    if count <= 0:
        return []
    dx = end[0] - start[0]
    dy = end[1] - start[1]
    dist = math.hypot(dx, dy)
    if count == 1 or dist < 1.0:
        return [end]
    arc_share = FAST_HAND_ARC_SHARE if fast else HAND_ARC_SHARE
    arc = min(dist * arc_share, HAND_ARC_MAX_PT)
    nx = -dy / dist
    ny = dx / dist
    c1 = (
        start[0] + dx * BEZIER_FIRST_CHORD_SHARE + nx * arc * BEZIER_FIRST_ARC_MULTIPLIER,
        start[1] + dy * BEZIER_FIRST_CHORD_SHARE + ny * arc * BEZIER_FIRST_ARC_MULTIPLIER,
    )
    c2 = (
        start[0] + dx * BEZIER_SECOND_CHORD_SHARE + nx * arc * BEZIER_SECOND_ARC_MULTIPLIER,
        start[1] + dy * BEZIER_SECOND_CHORD_SHARE + ny * arc * BEZIER_SECOND_ARC_MULTIPLIER,
    )
    points: list[tuple[float, float]] = []
    for step in range(1, count + 1):
        if step == count:
            points.append(end)
            continue
        s = minimum_jerk(step / count)
        inv = 1.0 - s
        inv2 = inv * inv
        s2 = s * s
        points.append(
            (
                inv2 * inv * start[0]
                + 3.0 * inv2 * s * c1[0]
                + 3.0 * inv * s2 * c2[0]
                + s2 * s * end[0],
                inv2 * inv * start[1]
                + 3.0 * inv2 * s * c1[1]
                + 3.0 * inv * s2 * c2[1]
                + s2 * s * end[1],
            )
        )
    return points


class MockDriveHelperServer:
    """Loopback JSON-RPC server modeling legacy vs Skydive Drive helper semantics."""

    # Scaled timing constants (10x faster than real wall clock so unit tests finish
    # quickly while preserving exact relative latency ratios across IPC, settle,
    # observe/read, and pointer glides).
    IPC_OVERHEAD_S = 0.012
    OBSERVE_COST_S = 0.028
    READ_COST_S = 0.022
    JUDGE_COST_S = 0.030
    LEGACY_FIXED_WAIT_S = 0.250  # 2,500 ms scaled 10x
    WATCH_QUIET_S = 0.018        # ~180 ms repaint settle scaled 10x
    WAYPOINT_CADENCE_S = 0.0008  # 8 ms cadence scaled 10x

    def __init__(self) -> None:
        self.cursor: tuple[float, float] = (40.0, 40.0)
        self.trajectory: list[tuple[float, float]] = []
        self.clicks: list[tuple[float, float]] = []
        self.typed: list[str] = []
        self.keys: list[str] = []
        self.snap_back_count = 0
        self.round_trips = 0
        self.takeover_at_waypoint: int | None = None
        self.waypoints_emitted = 0
        self._stop = threading.Event()
        self._sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._sock.bind(("127.0.0.1", 0))
        self.port = self._sock.getsockname()[1]
        self._sock.listen(8)
        self._sock.settimeout(0.05)
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def reset_metrics(self, start: tuple[float, float] = (40.0, 40.0)) -> None:
        self.cursor = start
        self.trajectory.clear()
        self.clicks.clear()
        self.typed.clear()
        self.keys.clear()
        self.snap_back_count = 0
        self.round_trips = 0
        self.takeover_at_waypoint = None
        self.waypoints_emitted = 0

    def close(self) -> None:
        self._stop.set()
        self._thread.join(timeout=2.0)
        self._sock.close()

    def _serve(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                data = b""
                while not data.endswith(b"\n"):
                    chunk = conn.recv(65536)
                    if not chunk:
                        break
                    data += chunk
                if not data:
                    continue
                req = json.loads(data.decode("utf-8"))
                resp = self._handle(req)
                conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))

    def call(self, method: str, params: dict) -> dict:
        self.round_trips += 1
        with socket.create_connection(("127.0.0.1", self.port), timeout=5.0) as sock:
            payload = (json.dumps({"method": method, "params": params}) + "\n").encode("utf-8")
            sock.sendall(payload)
            buf = b""
            while not buf.endswith(b"\n"):
                chunk = sock.recv(65536)
                if not chunk:
                    break
                buf += chunk
            return json.loads(buf.decode("utf-8"))

    def _glide(self, target: tuple[float, float], drive: bool, fast: bool) -> dict | None:
        if not drive:
            # Legacy 1-step jump + snap-back after click.
            self.trajectory.append(target)
            self.cursor = target
            return None
        duration_ms = glide_duration_ms(self.cursor, target, fast=fast)
        steps = max(4, int(math.ceil(duration_ms / 8.0)))
        points = hand_points(self.cursor, target, steps, fast=fast)
        for pt in points:
            if (
                self.takeover_at_waypoint is not None
                and self.waypoints_emitted >= self.takeover_at_waypoint
            ):
                return {"ok": False, "error": {"code": "person_pointing", "message": "physical pointer moved"}}
            self.waypoints_emitted += 1
            self.trajectory.append(pt)
            self.cursor = pt
            time.sleep(self.WAYPOINT_CADENCE_S)
        return None

    def _run_step(self, method: str, params: dict) -> dict:
        if method == "observe":
            time.sleep(self.OBSERVE_COST_S)
            return {
                "ok": True,
                "result": {
                    "marks": {"lookId": "look-1", "items": [{"mark": 1, "role": "AXSearchField", "label": "검색"}]},
                    "tree": {"text": "검색"},
                },
            }
        if method == "read":
            time.sleep(self.READ_COST_S)
            return {"ok": True, "result": {"text": "검색 결과"}}
        if method == "click":
            target = (float(params["x"]), float(params["y"]))
            drive = bool(params.get("drive"))
            fast = params.get("speed") == "fast"
            saved = self.cursor
            err = self._glide(target, drive=drive, fast=fast)
            if err is not None:
                return err
            self.clicks.append(target)
            if not drive and saved != target:
                self.cursor = saved
                self.snap_back_count += 1
            return {"ok": True, "result": {"clicked": target, "drive": drive}}
        if method == "setValue":
            target = (float(params.get("x", self.cursor[0])), float(params.get("y", self.cursor[1])))
            drive = bool(params.get("drive"))
            fast = params.get("speed") == "fast"
            err = self._glide(target, drive=drive, fast=fast)
            if err is not None:
                return err
            value = str(params["value"])
            self.typed.append(value)
            if params.get("autoSubmitSearch"):
                self.keys.append("Return")
            return {"ok": True, "result": {"value": value, "verified": True}}
        if method == "typeText":
            self.typed.append(str(params["text"]))
            return {"ok": True, "result": {"typed": params["text"]}}
        if method == "pressKey":
            self.keys.append(str(params["key"]))
            return {"ok": True, "result": {"key": params["key"]}}
        if method == "wait":
            time.sleep(float(params["seconds"]))
            return {"ok": True, "result": {"waited": params["seconds"]}}
        if method == "watch":
            time.sleep(self.WATCH_QUIET_S)
            return {"ok": True, "result": {"until": params.get("until", "quiet"), "settled": True}}
        return {"ok": False, "error": {"code": "unknown_method", "message": method}}

    def _handle(self, req: dict) -> dict:
        time.sleep(self.IPC_OVERHEAD_S)
        method = req["method"]
        params = req.get("params", {})
        if method == "batch":
            results = []
            for step in params["steps"]:
                out = self._run_step(step["method"], step.get("params", {}))
                results.append(out)
                if not out.get("ok"):
                    return {"ok": False, "error": out["error"], "steps": results}
            return {"ok": True, "result": {"ran": len(results), "steps": results}}
        return self._run_step(method, params)


class SkydiveDriveIntegrationBench(unittest.TestCase):
    def setUp(self) -> None:
        self.server = MockDriveHelperServer()

    def tearDown(self) -> None:
        self.server.close()

    def test_kream_browser_search_batch_and_walk_drive_beat_legacy_over_4x(self) -> None:
        # Baseline: legacy 4+ turns, 2x observe/read, unchained submit, 2.5s fixed wait,
        # 1-step jump with cursor snap-back.
        self.server.reset_metrics()
        t0 = time.perf_counter()
        self.server.call("observe", {"app": "Google Chrome"})
        self.server.call("read", {"app": "Google Chrome"})
        self.server.call("click", {"app": "Google Chrome", "x": 520, "y": 140, "drive": False})
        self.server.call("typeText", {"app": "Google Chrome", "text": "여성 반지갑"})
        self.server.call("pressKey", {"app": "Google Chrome", "key": "Return"})
        self.server.call("wait", {"seconds": self.server.LEGACY_FIXED_WAIT_S})
        self.server.call("observe", {"app": "Google Chrome"})
        self.server.call("read", {"app": "Google Chrome"})
        legacy_elapsed = time.perf_counter() - t0
        legacy_trips = self.server.round_trips
        legacy_snap_backs = self.server.snap_back_count

        self.assertGreaterEqual(legacy_trips, 4)
        self.assertEqual(legacy_snap_backs, 1)

        # Skydive Drive Batch: single round-trip with drive=true + watch {until: "quiet"}.
        self.server.reset_metrics()
        t1 = time.perf_counter()
        batch_resp = self.server.call(
            "batch",
            {
                "drive": True,
                "steps": [
                    {"method": "click", "params": {"app": "Google Chrome", "x": 520, "y": 140, "drive": True, "speed": "fast"}},
                    {"method": "typeText", "params": {"app": "Google Chrome", "text": "여성 반지갑", "drive": True}},
                    {"method": "pressKey", "params": {"app": "Google Chrome", "key": "Return", "drive": True}},
                    {"method": "watch", "params": {"until": "quiet", "timeoutMs": 1500}},
                ],
            },
        )
        batch_elapsed = time.perf_counter() - t1
        batch_trips = self.server.round_trips

        self.assertTrue(batch_resp["ok"])
        self.assertEqual(batch_trips, 1)
        self.assertEqual(self.server.snap_back_count, 0)
        self.assertEqual(self.server.cursor, (520.0, 140.0))
        self.assertGreater(legacy_elapsed / batch_elapsed, 4.0)

        # Skydive Drive Walk: single observe (no extra read) + chained setValue+Return (2 trips total).
        self.server.reset_metrics()
        t2 = time.perf_counter()
        obs = self.server.call("observe", {"app": "Google Chrome", "marks": True})
        self.assertTrue(obs["ok"])
        typed = self.server.call(
            "setValue",
            {
                "app": "Google Chrome",
                "x": 520,
                "y": 140,
                "value": "여성 반지갑",
                "drive": True,
                "speed": "fast",
                "autoSubmitSearch": True,
            },
        )
        walk_elapsed = time.perf_counter() - t2
        walk_trips = self.server.round_trips

        self.assertTrue(typed["ok"])
        self.assertEqual(walk_trips, 2)
        self.assertEqual(self.server.keys, ["Return"])
        self.assertEqual(self.server.snap_back_count, 0)
        self.assertEqual(self.server.cursor, (520.0, 140.0))
        self.assertGreater(legacy_elapsed / walk_elapsed, 4.0)

    def test_multi_field_reservation_form_batch_drive_eliminates_per_field_round_trips(self) -> None:
        fields = [
            ("guest", "Guest One", (320, 220)),
            ("date", "2026-12-20", (320, 290)),
            ("party", "4", (320, 360)),
            ("notes", "window seat", (320, 430)),
        ]

        # Legacy: observe + click + type per field + submit click + fixed wait.
        self.server.reset_metrics()
        t0 = time.perf_counter()
        for _, value, (x, y) in fields:
            self.server.call("observe", {"app": "Safari"})
            self.server.call("click", {"app": "Safari", "x": x, "y": y, "drive": False})
            self.server.call("typeText", {"app": "Safari", "text": value})
        self.server.call("click", {"app": "Safari", "x": 420, "y": 510, "drive": False})
        self.server.call("wait", {"seconds": self.server.LEGACY_FIXED_WAIT_S})
        legacy_elapsed = time.perf_counter() - t0
        legacy_trips = self.server.round_trips

        # Skydive Drive Batch: one round-trip for all 4 fields + submit + quiet watch.
        self.server.reset_metrics()
        steps = []
        for _, value, (x, y) in fields:
            steps.append({"method": "setValue", "params": {"app": "Safari", "x": x, "y": y, "value": value, "drive": True, "speed": "fast"}})
        steps.append({"method": "click", "params": {"app": "Safari", "x": 420, "y": 510, "drive": True, "speed": "fast"}})
        steps.append({"method": "watch", "params": {"until": "quiet", "timeoutMs": 1500}})
        t1 = time.perf_counter()
        resp = self.server.call("batch", {"drive": True, "steps": steps})
        drive_elapsed = time.perf_counter() - t1

        self.assertTrue(resp["ok"])
        self.assertGreaterEqual(legacy_trips, 14)
        self.assertEqual(self.server.round_trips, 1)
        self.assertEqual(self.server.snap_back_count, 0)
        self.assertEqual(self.server.cursor, (420.0, 510.0))
        self.assertEqual(len(self.server.typed), 4)
        self.assertGreater(legacy_elapsed / drive_elapsed, 4.0)

    def test_smooth_minimum_jerk_curve_and_300_apm_fast_rts_sequence(self) -> None:
        # Verify smooth human-mode trajectory bell-shaped velocity curve & zero snap-back.
        start = (40.0, 40.0)
        target = (640.0, 340.0)
        self.server.reset_metrics(start=start)
        resp = self.server.call("click", {"x": target[0], "y": target[1], "drive": True, "speed": "human"})
        self.assertTrue(resp["ok"])
        self.assertEqual(self.server.snap_back_count, 0)
        self.assertEqual(self.server.cursor, target)
        pts = [start, *self.server.trajectory]
        self.assertGreater(len(pts), 10)
        step_speeds = [
            math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1])
            for i in range(1, len(pts))
        ]
        mid_speed = step_speeds[len(step_speeds) // 2]
        self.assertGreater(mid_speed, step_speeds[0])
        self.assertGreater(mid_speed, step_speeds[-1])

        # Verify 300-APM RTS sequence (10 rapid clicks in one fast-speed drive batch).
        targets = [
            (200, 180), (480, 220), (310, 410), (720, 190), (600, 520),
            (180, 480), (540, 300), (820, 360), (260, 260), (680, 440),
        ]
        self.server.reset_metrics(start=(100.0, 100.0))
        steps = [
            {"method": "click", "params": {"x": x, "y": y, "drive": True, "speed": "fast"}}
            for x, y in targets
        ]
        t0 = time.perf_counter()
        rts_resp = self.server.call("batch", {"drive": True, "steps": steps})
        elapsed_s = time.perf_counter() - t0
        self.assertTrue(rts_resp["ok"])
        self.assertEqual(self.server.round_trips, 1)
        self.assertEqual(len(self.server.clicks), 10)
        self.assertEqual(self.server.snap_back_count, 0)
        self.assertEqual(self.server.cursor, (680.0, 440.0))
        # At 10x scaled cadence, 10 fast glides represent >= 300 APM (<= 200ms/action unscaled).
        unscaled_s = elapsed_s * 10.0
        apm = (len(targets) / unscaled_s) * 60.0
        self.assertGreater(apm, 300.0, f"expected >300 APM in fast mode, got {apm:.1f}")

    def test_person_pointing_aborts_within_one_waypoint_and_never_clicks(self) -> None:
        self.server.reset_metrics(start=(40.0, 40.0))
        self.server.takeover_at_waypoint = 1
        resp = self.server.call(
            "batch",
            {
                "drive": True,
                "steps": [
                    {"method": "click", "params": {"x": 640, "y": 420, "drive": True, "speed": "human"}},
                    {"method": "click", "params": {"x": 820, "y": 500, "drive": True, "speed": "human"}},
                ],
            },
        )
        self.assertFalse(resp["ok"])
        self.assertEqual(resp["error"]["code"], "person_pointing")
        self.assertLessEqual(self.server.waypoints_emitted, 1)
        self.assertEqual(self.server.clicks, [], "no click may fire after physical pointer takeover")


if __name__ == "__main__":
    unittest.main()
