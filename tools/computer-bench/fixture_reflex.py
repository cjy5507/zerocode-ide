#!/usr/bin/env python3
"""The realtime bench's reflex round (t-6767, brief-realtime-R4): a fixture of
its own in a process and bundle of its own, an exogenous round drawn from a
seed, the helper's hand driven down the window's own reflex road, and an
oracle that reads only the fixture's record of what it drew and what it got.

prepare DIR                 builds ReflexFixture.swift into an app of its own.
rehearse DIR --seed N       plays a round with no hand at all: nothing is pressed.
run DIR --seed N --driver B announces, waits, re-checks that nobody is at the
                            machine and that the pointer rests on the fixture,
                            gives the goal (T0), and runs the window crate's
                            ignored driver test B (by its absolute path) for one
                            run of the table's length; the first input that is
                            not the hand's stops it for good.
    [--autopilot [WORDS]]   gives the driver a goal in place of a plan: the
    [--generator G] [--l1 W] window's reflex autopilot writes its plans (the
                            window's generator, or `stub`: this runner's plan
                            answered down the autopilot's road) and carries its
                            reflex decision out, forced as bench.json's
                            reflex_goal says, on ledgers in the run's own zo home.
judge RUN_DIR               judges a run's folder again from its files.

Every number is bench.json's (reflex_*) or the product's reflex table; the
APM wall starts at the goal and ends at the verdict, and only the fixture's own
hits are actions.
"""
import argparse
import bisect
import collections
import json
import math
import os
import pathlib
import random
import shutil
import signal
import subprocess
import sys
import time

import tally
from bench import Bench, Refused, Signals, Stopped
from fixture_apm import uptime_ns

HERE = pathlib.Path(__file__).resolve().parent
FIXTURES = HERE.parents[1] / "crates/zerocode-core/fixtures"
COLOURS = ("red", "blue")
SCENARIO = "reflex-fixture"
# The round's kinds beyond the plain one (t-26708): a preview before each target arms; a sweeper
# toward the pointer with a pad to move to; a card among decoys for a limited time.
PLAIN = "plain"
KINDS = ("timing", "avoid", "panel")
# The colours a kind adds to the palette and to every detector's classes, in class order.
KIND_COLOURS = ("preview", "sweeper", "pad")
# The road this bench drives: the helper straight over its socket (pre-check (iii)).
CONFIG = "helper-direct"
# The generator that stands in for a model: this runner's plan, counted as its own.
STUB = "stub"
# Where a plan came from when a model wrote it — the autopilot's plans' word.
MODEL = "model"
# The helper's reason for a run it was asked to stop: the autopilot's pause and re-plan.
ON_REQUEST = "request"
# The autopilot's own end when its decision stopped answering usably.
ESCALATED = "escalated"
# The cover seat's word in a zo settings file (`zerocode_core::jev::COVER`).
COVER_SETTING = "jevCover"
# The reflex decision's rows that were questions, and the one road that asks.
ASKED_OUTCOME = "answered"
JEV_ROAD = "jev"
# An answer the wire gave the reading before, held for the reading it decided
# (t-32797): no request of its own, and no wait.
AHEAD_ROAD = "ahead"
DECISION_ROADS = ("memo", "surrogate", JEV_ROAD, AHEAD_ROAD)
# The key every decision row says how long its reading waited for it under.
DECISION_WAIT = "decisionWaitMs"


def limits():
    return json.loads((FIXTURES / "reflex-contract/limits.json").read_text())


def contract():
    return json.loads((FIXTURES / "reflex-contract/capability.json").read_text())["contract"]


def other(colour):
    return COLOURS[1 - COLOURS.index(colour)]


def field(values):
    """The field below the strip, in the window's content points (top-left origin)."""
    canvas, hud = values["reflex_canvas_pt"], values["reflex_hud_pt"]
    return {"x": 0, "y": hud, "width": canvas["width"], "height": canvas["height"] - hud}


def schedule(seed, values, kind=None):
    """The round's stimulus, drawn from `seed` and the table alone: phases of
    one colour, one target at a time inside its phase with a clean gap after
    it, still decoys of the other colour inside a target's life, and curtains
    sweeping across the field. Nothing a run reads or does is an input: what
    a hit changes is the fixture's to record (the target goes), never the
    round."""
    draw = random.Random(seed)
    target, phase, decoy, curtain, rounds = (values[name] for name in (
        "reflex_target", "reflex_phase", "reflex_decoy", "reflex_curtain", "reflex_round"))
    kind = kind or PLAIN
    kinds = values["reflex_kind"]
    length_ms = (values["reflex_safety"]["prep_s"] + rounds["run_s"]) * 1_000
    box = field(values)
    phases = []
    at, colour = 0, draw.choice(COLOURS)
    while at < length_ms:
        span = draw.randint(*phase["length_ms"])
        phases.append({"index": len(phases), "colour": colour, "startMs": at, "endMs": min(at + span, length_ms)})
        at, colour = at + span, other(colour)

    def phase_at(ms):
        return next(row for row in phases if row["startMs"] <= ms < row["endMs"])

    targets, decoys = [], []
    at = rounds["lead_ms"]
    while at < length_ms:
        gap = draw.randint(*target["gap_ms"])
        life = draw.randint(*(kinds["panel"]["life_ms"] if kind == "panel" else target["life_ms"]))
        # A timing round shows the target as a preview this long before it arms; its life runs from the arm.
        preview = draw.randint(*kinds["timing"]["preview_ms"]) if kind == "timing" else 0
        appear = at + gap
        if appear >= length_ms:
            break
        current = phase_at(appear)
        appear = max(appear, current["startMs"] + phase["settle_ms"])
        arm = appear + preview
        expire = arm + life
        if expire > current["endMs"]:
            # A target never outlives its phase's colour: the next phase's first one comes after its settle.
            at = current["endMs"]
            continue
        radius = draw.randint(*target["radius_pt"])
        speed = draw.uniform(*target["speed_pt_s"]) if draw.random() < target["moving_share"] else 0.0
        heading = draw.uniform(0, 2 * math.pi)
        vx, vy = round(speed * math.cos(heading), 2) or 0.0, round(speed * math.sin(heading), 2) or 0.0
        dx, dy = vx * (preview + life) / 1_000, vy * (preview + life) / 1_000
        inset = radius + target["edge_pt"]
        x = draw.uniform(box["x"] + inset - min(0, dx), box["x"] + box["width"] - inset - max(0, dx))
        y = draw.uniform(box["y"] + inset - min(0, dy), box["y"] + box["height"] - inset - max(0, dy))
        row = {"id": f"t{len(targets) + 1}", "phase": current["index"], "colour": current["colour"],
               "appearMs": appear, "expireMs": expire, "x": round(x, 2), "y": round(y, 2), "vx": vx, "vy": vy,
               "radius": radius}
        if kind == "timing":
            row["armMs"] = arm
        targets.append(row)
        if kind == "panel":
            # A panel: the card among the table's decoys, all shown together for the card's life.
            placed_all = []
            for _ in range(kinds["panel"]["cards"] - 1):
                placed = decoy_beside(row, draw, values, taken=placed_all)
                if not placed:
                    break
                placed_all.append(placed)
                decoys.append({"id": f"d{len(decoys) + 1}", "colour": other(current["colour"]),
                               "appearMs": appear, "expireMs": expire, "beside": row["id"], **placed})
        elif draw.random() < decoy["share"]:
            placed = decoy_beside(row, draw, values)
            if placed:
                decoys.append({"id": f"d{len(decoys) + 1}", "colour": other(current["colour"]),
                               "appearMs": appear + draw.randint(0, life // 2), "expireMs": expire, **placed})
        at = expire
    curtains = []
    at = draw.randint(*curtain["every_ms"])
    while at < length_ms:
        sweep, width = draw.randint(*curtain["sweep_ms"]), draw.randint(*curtain["width_pt"])
        rightward = draw.random() < 0.5
        speed = round((box["width"] + width) * 1_000 / sweep, 2)
        start = box["x"] - width if rightward else box["x"] + box["width"]
        curtains.append({"id": f"c{len(curtains) + 1}", "appearMs": at, "expireMs": at + sweep, "x": start,
                         "y": box["y"], "width": width, "height": box["height"], "vx": speed if rightward else -speed})
        at += sweep + draw.randint(*curtain["every_ms"])
    drawn = {"seed": seed, "lengthMs": length_ms, "field": box, "phases": phases, "targets": targets,
             "decoys": decoys, "curtains": curtains}
    if kind != PLAIN:
        drawn["kind"] = kind
    if kind == "avoid":
        drawn["sweeps"] = sweeps(draw, values, box, length_ms)
    return drawn


def sweeps(draw, values, box, length_ms):
    """An avoid round's sweepers, one at a time: each launched from outside the
    field's left or right edge toward where the pointer rests then (the
    fixture reads that at the launch), over its flight, with a pad to move to
    on the far side of the field, inside it."""
    table, lead = values["reflex_kind"]["avoid"], values["reflex_round"]["lead_ms"]
    width, height, radius = table["width_pt"], table["height_pt"], table["pad_radius_pt"]
    middle = box["x"] + box["width"] // 2
    rows = []
    at = lead + draw.randint(*table["every_ms"])
    while True:
        flight = draw.randint(*table["flight_ms"])
        if at + flight >= length_ms:
            break
        from_left = draw.random() < 0.5
        rows.append({"id": f"s{len(rows) + 1}", "appearMs": at, "flightMs": flight,
                     "fromX": box["x"] - width if from_left else box["x"] + box["width"],
                     "fromY": draw.randint(box["y"] + height // 2, box["y"] + box["height"] - height // 2),
                     "width": width, "height": height,
                     "padX": (draw.randint(middle + radius, box["x"] + box["width"] - radius) if from_left
                              else draw.randint(box["x"] + radius, middle - radius)),
                     "padY": draw.randint(box["y"] + radius, box["y"] + box["height"] - radius), "padRadius": radius})
        at += flight + draw.randint(*table["every_ms"])
    return rows


def decoy_beside(target, draw, values, taken=()):
    """A still decoy clear of the target's whole drift: one of the field's
    lattice points a decoy's width apart, drawn among those clear of it — and
    clear of every decoy in `taken` (a panel's other cards)."""
    clearance = values["reflex_decoy"]["clearance_pt"]
    edge = values["reflex_target"]["edge_pt"]
    radius = draw.randint(*values["reflex_target"]["radius_pt"])
    box = field(values)
    life_s = (target["expireMs"] - target["appearMs"]) / 1_000
    start = (target["x"], target["y"])
    end = (target["x"] + target["vx"] * life_s, target["y"] + target["vy"] * life_s)
    pitch = 2 * radius + clearance
    inset = radius + edge
    candidates = [(x, y)
                  for x in range(box["x"] + inset, box["x"] + box["width"] - inset + 1, pitch)
                  for y in range(box["y"] + inset, box["y"] + box["height"] - inset + 1, pitch)
                  if apart((x, y), start, end) >= target["radius"] + radius + clearance
                  and all(math.hypot(x - card["x"], y - card["y"]) >= radius + card["radius"] + clearance for card in taken)]
    if not candidates:
        return None
    x, y = draw.choice(candidates)
    return {"x": x, "y": y, "radius": radius}


def apart(point, start, end):
    """The distance from `point` to the segment start-end."""
    (px, py), (ax, ay), (bx, by) = point, start, end
    dx, dy = bx - ax, by - ay
    span = dx * dx + dy * dy
    share = 0.0 if span == 0 else max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / span))
    return math.hypot(px - (ax + share * dx), py - (ay + share * dy))


def glide(pointer_ms, table_ms):
    """The glide a plan writes: the one a run asked for (`--pointer-ms`), else the table's (t-26708)."""
    return table_ms if pointer_ms is None else pointer_ms


def colour_class(entry, tolerance=True):
    words = ("r", "g", "b", "tolerance") if tolerance else ("r", "g", "b")
    return {word: entry[word] for word in words}


def plan(geometry, values, bundle, contract_version, rules=None, table_limits=None, pointer_ms=None, kind=None):
    """The plan the goal asks for, read off the window the window server named
    (`listWindows`) on the display it sits on (`displays`) and the table —
    never off the round: its reference extent is the display in points, its
    field the window below the strip, each colour's detector gated by anchors
    on the strip showing that colour, a rule per colour firing on exactly one
    blob of it, and a move-then-click macro at it. Unhashed: the driver hashes
    it with the core (`reflex::plan_hash`), so no second hash is written here."""
    display, window = geometry["display"], geometry["window"]
    hud, chosen, palette = values["reflex_hud_pt"], values["reflex_plan"], values["reflex_palette"]
    x, y = window["x"] - int(display["x"]), window["y"] - int(display["y"])
    # The field less its edge on every side: every target and decoy sits
    # inside it (the round insets them by more), and no sample lands on the
    # window's border, which the eye's scaled capture blends with whatever is
    # beside the window.
    edge = values["reflex_target"]["edge_pt"]
    roi = {"height": window["height"] - hud - 2 * edge, "space": "pixel", "width": window["width"] - 2 * edge,
           "x": x + edge, "y": y + hud + edge}
    kind = kind or PLAIN
    added = values["reflex_kind_palette"] if kind != PLAIN else {}
    classes = [colour_class(palette[name]) for name in COLOURS] + [colour_class(added[name]) for name in KIND_COLOURS
                                                                   if name in added]

    def detector(name, number, anchors):
        """One colour detector over the field: its class, the anchors that gate it (none reads always)."""
        spec = {
            "classes": classes,
            "confirm": chosen["confirm"],
            "ground": colour_class(palette["ground"]),
            "layout": {"class": number, "gate": chosen["gate_pt"], "kind": "blobs",
                       "max_blobs": chosen["max_blobs"], "min_samples": chosen["min_samples"],
                       "step": chosen["step_pt"]},
            "reference_height": int(display["height"]),
            "reference_width": int(display["width"]),
            "space": "srgb",
        }
        if anchors:
            spec["anchors"] = anchors
        return {"color": spec, "id": name, "kind": "color", "patches": 1, "roi": roi,
                "scale": {"denominator": 1, "numerator": 1}}

    detectors = [detector(colour, number, [{"class": number, "x": x + int(share * window["width"]), "y": y + hud // 2}
                                           for share in chosen["anchors"]])
                 for number, colour in enumerate(COLOURS, start=1)]
    # One rule a colour, or several: a rule that fired is spent until its
    # colour reads false again, so a rule beside it — armed, lower in priority —
    # tries the same target again while it stands when the first try ended
    # without a press. Every rule's quota keeps the plan inside the table's
    # expanded-action budget (two leaves a fire).
    many = rules or chosen["rules_per_colour"]
    leaves = 2
    # An avoid round's pad: one move leaf a fire, above every colour's rule.
    pad_leaves = 1 if kind == "avoid" else 0
    budget = (table_limits or limits())["max_expanded_actions"]
    quota = min(chosen["quota"], budget // (len(COLOURS) * many * leaves + pad_leaves))
    rules = [{"cooldown_ms": 0, "detector": colour, "id": f"hit_{colour}" + (f"_{try_}" if try_ > 1 else ""),
              "macro_id": f"tap_{colour}", "max_fires": quota, "predicate": {"op": "eq", "value": 1},
              "priority": many - try_ + 1}
             for colour in COLOURS for try_ in range(1, many + 1)]
    macros = [{"actions": [{"id": f"move_{colour}", "kind": "move", "target": colour},
                           {"id": f"click_{colour}", "kind": "click", "target": colour}],
               "id": f"tap_{colour}", "repeat": 1}
              for colour in COLOURS]
    if pad_leaves:
        detectors.append(detector("pad", len(COLOURS) + KIND_COLOURS.index("pad") + 1, []))
        rules.append({"cooldown_ms": 0, "detector": "pad", "id": "to_pad", "macro_id": "go_pad", "max_fires": quota,
                      "predicate": {"op": "eq", "value": 1}, "priority": many + 1})
        macros.append({"actions": [{"id": "move_pad", "kind": "move", "target": "pad"}], "id": "go_pad", "repeat": 1})
    return {"detectors": detectors, "macros": macros, "plan_hash": "",
            "pointer": {"curve": "cosine", "duration_ms": glide(pointer_ms, chosen["pointer_ms"]), "instant": False},
            "rules": rules, "scope": {"surface": "macos_desktop", "target": bundle}, "version": contract_version}


# ------------------------------------------------------------- the oracle --
# Every check below reads the fixture's own record of what it drew and what
# it received, and the round; the driver's receipts and statuses are claims
# the record must confirm, never evidence of their own.

FOREIGN = "person"


def at_ns(record, ms):
    """A round's millisecond as the host clock's nanosecond (the goal is 0)."""
    return record["run"]["t0Ns"] + ms * 1_000_000


def acting(record):
    """The window the run could act in: the helper's acceptance to its deadline."""
    return record["started"]["acceptedNs"], record["started"]["deadlineNs"]


def phase_of(record, when_ns):
    """The round's phase showing at `when_ns`, or None outside the round."""
    ms = (when_ns - record["run"]["t0Ns"]) / 1_000_000
    return next((phase for phase in record["schedule"]["phases"] if phase["startMs"] <= ms < phase["endMs"]), None)


def presses(record):
    return [event for event in record["events"] if event["kind"] == "down"]


def hits(record):
    """Every press the fixture judged a hit, with the target it named."""
    return [event for event in presses(record) if "hit" in (event.get("judged") or {})]


def wrong(record):
    """Every input the round did not ask for, by kind, counted once each: a
    press the fixture judged a miss (by why), a press of another button, a
    release with no press before it, a drag, a scroll, a key press (its
    repeats are that same press). A waypoint is no input to judge."""
    counts = {}
    held = False

    def count(kind):
        counts[kind] = counts.get(kind, 0) + 1

    for event in record["events"]:
        kind = event["kind"]
        if kind == "down":
            judged = event.get("judged") or {}
            if event.get("button", 0) != 0:
                count("button")
            elif "hit" not in judged:
                count(judged.get("miss") or "unjudged")
            held = True
        elif kind == "up":
            if not held:
                count("stray_up")
            held = False
        elif kind == "key":
            if not event.get("repeat"):
                count("key")
        elif kind != "move":
            count(kind)
    return counts


def due(record, values, limits):
    """The round's targets a run is held to — the stimulus's facts alone:
    those whose whole life lies in the acting window (`run`), and those from
    the goal to the deadline (`goal`)."""
    start, deadline = acting(record)
    t0 = record["run"]["t0Ns"]
    in_run, in_goal = [], []
    for target in record["schedule"]["targets"]:
        appear, expire = at_ns(record, target["appearMs"]), at_ns(record, target["expireMs"])
        if appear >= start and expire <= deadline:
            in_run.append(target["id"])
        if appear >= t0 and expire <= deadline:
            in_goal.append(target["id"])
    transitions = [phase["index"] for phase in record["schedule"]["phases"][1:]
                   if start < at_ns(record, phase["startMs"]) <= deadline]
    return {"run": in_run, "goal": in_goal, "transitions": transitions}


def claims(record, limits):
    """Each click the runtime says it finished, held to a press the fixture
    judged a hit within one frame of it (the table's frame rate): one claim, one hit."""
    window = 1_000_000_000 // limits["frames_per_second"]
    free = sorted(event["evNs"] for event in hits(record))
    done = [receipt for receipt in record["receipts"] if receipt["outcome"] == "done" and receipt.get("downHostNs")]
    confirmed = 0
    for receipt in sorted(done, key=lambda receipt: receipt["downHostNs"]):
        match = next((at for at in free if abs(at - receipt["downHostNs"]) <= window), None)
        if match is not None:
            free.remove(match)
            confirmed += 1
    return {"done": len(done), "confirmed": confirmed, "unconfirmed": len(done) - confirmed}


def account(record):
    """The autopilot's account of a run it carried (its runs, plans, roads
    and end), or None for a person's plan."""
    return (record.get("ended") or {}).get("autopilot")


def trace_runs(record):
    """The driver copies the last autopilot run to the top level. A hand
    plan has just that top level and the id in started.json."""
    ended = record.get("ended") or {}
    if "runs" not in ended:
        return [{"runId": (record.get("started") or {}).get("runId"),
                 "status": ended.get("status"), "report": ended.get("report")}]
    runs = ended["runs"]
    return runs if isinstance(runs, list) and all(isinstance(run, dict) for run in runs) else []


def traces(record):
    """Each run's report, terminal status and receipt count on disk."""
    first = (record.get("started") or {}).get("runId")
    kept = collections.Counter(receipt.get("run", first) for receipt in record["receipts"])
    return [(run.get("report") or {}, run.get("status") or {}, kept[run.get("runId")])
            for run in trace_runs(record)]


def is_count(value):
    """The writers' unsigned counts and clock readings never include booleans."""
    return type(value) is int and 0 <= value < 2**64


def trace_errors(record):
    """Verify the watch's sequence in each run, independently of the number
    of fixture hits. A replan can stop its own hand and start again at seq 1."""
    ended = record.get("ended") or {}
    runs = trace_runs(record)
    ids = [run.get("runId") for run in runs]
    pilot = account(record)
    if (not ids or any(not isinstance(name, str) or not name for name in ids) or len(set(ids)) != len(ids)
            or ids[0] != record["started"].get("runId") or ("runs" in ended) != (pilot is not None)
            or any(ended.get(key) != runs[-1].get(key) for key in ("report", "status"))):
        return ["runs"]
    if pilot is not None and [plan.get("run") for plan in pilot.get("plans", [])] != ids:
        return ["runs"]
    errors = set()
    if record.get("archive_errors"):
        errors.add("archive")
    positions = dict.fromkeys(ids, 0)
    outcomes = {name: collections.Counter() for name in ids}
    for row in record["receipts"]:
        name = row.get("run", ids[0] if pilot is None else None)
        if not isinstance(name, str) or name not in positions:
            errors.add("receipts")
            continue
        positions[name] += 1
        if (not is_count(row.get("seq")) or row["seq"] != positions[name]
                or not isinstance(row.get("outcome"), str) or not row["outcome"]):
            errors.add("receipts")
        else:
            outcomes[name][row["outcome"]] += 1
    reasons = ("deadline", ON_REQUEST) if pilot is not None else ("deadline",)
    for run in runs:
        name = run["runId"]
        report, status = run.get("report") or {}, run.get("status") or {}
        if (report.get("verified") is not True or report.get("ended") is not True
                or not is_count(report.get("writeFailures")) or report["writeFailures"] != 0
                or not is_count(report.get("through")) or not is_count(status.get("receiptsIssued"))
                or not report["through"] == status["receiptsIssued"] == positions[name]
                or status.get("outcomes", outcomes[name]) != outcomes[name]):
            errors.add("receipts")
        # The watch persists before acknowledging. A lost acknowledgement
        # can leave receipts pending without losing anything on disk.
        if "receiptsPending" in status or "receiptsAcknowledged" in status:
            pending, acknowledged = status.get("receiptsPending"), status.get("receiptsAcknowledged")
            if not is_count(pending) or not is_count(acknowledged) or pending + acknowledged != positions[name]:
                errors.add("receipts")
        if (status.get("state") != "stopped" or status.get("reason") not in reasons
                or status.get("runId", name) != name or status.get("monitor") != "hearing"
                or not is_count(status.get("othersHeard")) or status["othersHeard"]):
            errors.add("interrupted")
    return sorted(errors)


def driver_interrupted(record):
    """The runner and driver can each observe a stop the other missed."""
    run, ended = record["run"], record.get("ended") or {}
    return (run.get("stoppedBy") is not None or ended.get("stoppedBy") is not None
            or ended.get("stop") is not None or ended.get("refused") is not None
            or ended.get("startedNothing") is not None or run.get("refused") is not None
            or not is_count(run.get("driverExit", 0)) or run.get("driverExit", 0) != 0)


def aborted(record):
    """Why a run says nothing about the reflex, or None: it was stopped by a
    person, a monitor that could not hear, or the runner, or a press or a move
    reached the fixture from anyone but the run's hand. An autopilot that
    stopped its own last run (a pause, an escalation) is judged, not excused."""
    if record["run"].get("stoppedBy"):
        return record["run"]["stoppedBy"]
    if not record.get("started") or not record.get("ended"):
        refused = (record.get("ended") or {}).get("refused") or {}
        return f"never started: {refused.get('code') or 'no answer from the driver'}"
    if driver_interrupted(record):
        return "driver interrupted"
    helper = record["geometry"]["helperPid"]
    if any(event.get("sourcePid") != helper for event in record["events"]):
        return FOREIGN
    reason = (record["ended"].get("status") or {}).get("reason")
    if reason == "deadline" or (account(record) is not None and reason == ON_REQUEST):
        return None
    return f"ended by {reason}"


def verdict(record, values, limits):
    """Whether the run did what a run must, every check exact."""
    why = aborted(record)
    if why:
        return {"verdict": "aborted", "reason": why, "checks": []}
    run, ready, fixture = record["run"], record["ready"], record["fixture"]
    schedule, started, ended = record["schedule"], record["started"], record["ended"]
    start, deadline = acting(record)
    frame_age = limits["max_frame_age_ns"]
    targets = {target["id"]: target for target in schedule["targets"]}
    judged_hits = hits(record)
    mistakes = wrong(record)
    claimed = claims(record, limits)
    runs = traces(record)
    evidence = trace_errors(record)
    ups = sum(1 for event in record["events"] if event["kind"] == "up")

    def the_rounds(event):
        target = targets.get(event["judged"]["hit"])
        if target is None:
            return False
        phase = phase_of(record, event["evNs"])
        return (phase is not None and phase["colour"] == target["colour"]
                and at_ns(record, target["appearMs"]) <= event["evNs"] <= at_ns(record, target["expireMs"]) + frame_age)

    checks = [
        ("starts clean", ready.get("events") == 0 and ready.get("hits") == 0 and ready.get("misses") == 0
         and fixture.get("owner") == run["owner"] == ready.get("owner") and fixture.get("t0Ns") == run["t0Ns"]
         and fixture.get("seed") == run["seed"] == schedule["seed"],
         f"before the goal: {ready.get('events')} events, {ready.get('hits')} hits; owner {fixture.get('owner')}"),
        ("the round played through the run", fixture.get("frames", 0) > 0 and fixture.get("firstFrameNs", start) <= start
         and fixture.get("lastFrameNs", 0) >= deadline,
         f"{fixture.get('frames', 0)} frames drawn"),
        ("the run acted", len(judged_hits) > 0, f"{len(judged_hits)} hits"),
        ("no wrong input", not mistakes, f"wrong inputs {mistakes or 0}"),
        ("every hit is the round's", all(the_rounds(event) for event in judged_hits),
         "each named target shows in its own phase and life"),
        ("buttons balanced", len(presses(record)) == ups == fixture.get("downs") == fixture.get("ups")
         and not fixture.get("held"),
         f"{len(presses(record))} presses, {ups} releases, held {fixture.get('held')}"),
        ("every done click is a fixture hit", claimed["unconfirmed"] == 0,
         f"{claimed['done']} done clicks, {claimed['confirmed']} confirmed"),
        ("the trace is whole", not evidence,
         f"{len(runs)} runs, errors {evidence}: "
         + "; ".join(f"{report.get('through')} of {status.get('receiptsIssued')}, {kept} kept"
                     for report, status, kept in runs)),
        ("the wall starts at the goal", started["requestNs"] >= run["t0Ns"] and start >= run["t0Ns"]
         and run["verdictNs"] > ended["endedNs"]
         and run["verdictNs"] - run["t0Ns"] >= values["reflex_floor"]["wall_s"] * 1_000_000_000,
         f"{(run['verdictNs'] - run['t0Ns']) / 1e9:.3f} s from the goal to the verdict"),
    ]
    piloted = account(record)
    if piloted is not None:
        sources = collections.Counter(plan.get("source") for plan in piloted.get("plans") or [])
        checks.append(("every plan is the model's", bool(sources) and set(sources) == {MODEL},
                       f"{sum(sources.values())} plans by source {dict(sources)}"))
    rendered = [{"check": name, "passed": bool(passed), "detail": detail} for name, passed, detail in checks]
    return {"verdict": "pass" if all(row["passed"] for row in rendered) else "fail", "checks": rendered}


def spread(values_ms):
    """n and nearest-rank p50/p95/p99 of a list of milliseconds."""
    if not values_ms:
        return {"n": 0, "p50": None, "p95": None, "p99": None}
    return {"n": len(values_ms), **{f"p{share}": round(tally.percentile(values_ms, share / 100), 3)
                                    for share in (50, 95, 99)}}


def observation_numbers(record, limits):
    """Counter deltas over each run's sampled interval, not the polling rate
    or the configured capture rate. Re-planned runs keep separate windows."""
    runs = (record.get("ended") or {}).get("runs")
    if runs is None:
        runs = [record["started"]]
    samples = {run["runId"]: [] for run in runs}
    for row in record.get("statuses") or []:
        status = row.get("status") or {}
        run, at, frames = status.get("runId"), row.get("ns"), status.get("framesEvaluated")
        if run in samples and type(at) is int and at > 0 and type(frames) is int and frames >= 0:
            samples[run].append((at, frames))
    measured = []
    for run, rows in samples.items():
        pairs = list(zip(rows, rows[1:]))
        known = bool(pairs) and all(b[0] > a[0] and b[1] >= a[1] for a, b in pairs)
        seconds = (rows[-1][0] - rows[0][0]) / 1e9 if known else None
        frames = rows[-1][1] - rows[0][1] if known else None
        measured.append({"run": run, "samples": len(rows), "sampled_s": seconds,
                         "evaluated_frames": frames, "evaluated_hz": round(frames / seconds, 3) if known else None,
                         "poll_interval_ms": spread([(b[0] - a[0]) / 1e6 for a, b in pairs if b[0] > a[0]])})
    return {"configured_hz": limits["frames_per_second"], "capture_hz": None, "runs": measured}


def first_event_freshness(record, limits):
    """Only each leaf's first posted event carries a frame time. Later events
    and absent times remain unmeasured; a refused leaf with no input is no stale input."""
    receipts = record["receipts"]
    counts_known = bool(receipts) and all(type(receipt.get("events")) is int and receipt["events"] >= 0 for receipt in receipts)
    posted = [receipt for receipt in receipts if type(receipt.get("events")) is int and receipt["events"] > 0]
    ages = []
    for receipt in posted:
        event, frame = receipt.get("firstEventHostNs"), receipt.get("firstEventFrameHostNs")
        if type(event) is int and type(frame) is int and 0 < frame <= event:
            ages.append(event - frame)
    events = sum(receipt["events"] for receipt in posted) if counts_known else None
    return {"input_receipts": len(posted), "timed": len(ages), "unknown": len(posted) - len(ages),
            "stale": sum(age > limits["max_frame_age_ns"] for age in ages) if ages else None,
            "age_ms": spread([age / 1e6 for age in ages]), "max_age_ms": limits["max_frame_age_ns"] / 1e6,
            "input_events": events, "events_without_age": events - len(ages) if events is not None else None}


def effect_numbers(record):
    """First recorded target removal before its expiry: a fixture scene
    update, not proof that a screen capture or the display showed the effect."""
    frames = sorted((frame for frame in record.get("frames") or []
                     if type(frame.get("ns")) is int and frame["ns"] > 0 and isinstance(frame.get("shown"), list)),
                    key=lambda frame: frame["ns"])
    stamps = [frame["ns"] for frame in frames]
    targets = {target["id"]: target for target in record["schedule"]["targets"]}
    judged_hits = hits(record)
    posted_ms, received_ms = [], []
    for event in judged_hits:
        posted, received = event.get("evNs"), event.get("rxNs")
        target = targets.get(event["judged"]["hit"])
        if target is None or type(posted) is not int or type(received) is not int or not 0 < posted <= received:
            continue
        after = bisect.bisect_right(stamps, received)
        if after == 0 or target["id"] not in frames[after - 1]["shown"]:
            continue
        for frame in frames[after:]:
            if frame["ns"] >= at_ns(record, target["expireMs"]) or frame.get("phase") != target["phase"]:
                break
            if target["id"] not in frame["shown"]:
                posted_ms.append((frame["ns"] - posted) / 1e6)
                received_ms.append((frame["ns"] - received) / 1e6)
                break
    return {"basis": "fixture_update_not_screen_capture", "hits": len(judged_hits),
            "confirmed": len(posted_ms), "unconfirmed": len(judged_hits) - len(posted_ms),
            "press_to_fixture_update_ms": spread(posted_ms), "receive_to_fixture_update_ms": spread(received_ms)}


def between_actions(receipts):
    """Gaps between consecutive successful leaves of one run, on the host clock."""
    observation, event, overlapped = [], [], 0
    for before, after in zip(receipts, receipts[1:]):
        seq = before.get("seq")
        if (before.get("outcome") != "done" or after.get("outcome") != "done"
                or before.get("run") != after.get("run") or type(seq) is not int
                or type(after.get("seq")) is not int or after["seq"] != seq + 1):
            continue
        ended, first = before.get("endedHostNs"), after.get("firstEventHostNs")
        if type(ended) is not int or type(first) is not int or not 0 < ended <= first:
            continue
        event.append((first - ended) / 1e6)
        delivered = after.get("decidedDeliveredHostNs")
        if type(delivered) is int and 0 < delivered <= first:
            if delivered >= ended:
                observation.append((delivered - ended) / 1e6)
            else:
                overlapped += 1
    return {"to_observation_ms": spread(observation), "to_input_ms": spread(event),
            "observations_before_end": overlapped}


def received_since(event, start, end):
    """No synthetic zero for an unobserved frame or missing app receipt."""
    posted, received = event.get("evNs"), event.get("rxNs")
    if (type(start) is int and type(posted) is int and type(received) is int
            and 0 < start <= posted <= received <= end):
        return (received - start) / 1e6
    return None


def measure(record, values, limits):
    """The run's numbers, every one from the fixture's record and the round;
    the runtime's receipts give only their own timings and the claims."""
    run = record["run"]
    start, deadline = acting(record)
    judged_hits = hits(record)
    targets = {target["id"]: target for target in record["schedule"]["targets"]}
    facts = due(record, values, limits)
    hit_ids = {event["judged"]["hit"] for event in judged_hits}
    wall_ns = run["verdictNs"] - run["t0Ns"]
    in_run = [event for event in judged_hits if start <= event["evNs"] <= deadline]
    apm = len(judged_hits) / (wall_ns / 60e9) if wall_ns > 0 else None
    apm_steady = len(in_run) / ((deadline - start) / 60e9) if deadline > start else None
    shown, scenes = {}, {}
    for frame in record.get("frames") or []:
        if type(frame.get("phase")) is int:
            scenes.setdefault(frame["phase"], frame.get("ns"))
        for name in frame.get("shown") or []:
            shown.setdefault(name, frame["ns"])
    reaction = [(event["evNs"] - shown.get(event["judged"]["hit"], at_ns(record, targets[event["judged"]["hit"]]["appearMs"])))
                / 1e6 for event in judged_hits if event["judged"]["hit"] in targets]
    delivery, received_reaction = [], []
    for event in judged_hits:
        posted, received = event.get("evNs"), event.get("rxNs")
        if type(posted) is not int or type(received) is not int or not 0 < posted <= received:
            continue
        delivery.append((received - posted) / 1e6)
        appeared = shown.get(event["judged"]["hit"])
        if type(appeared) is int and 0 < appeared <= posted:
            received_reaction.append((received - appeared) / 1e6)
    decided, first_hits = 0, []
    downs = presses(record)
    for index in facts["transitions"]:
        phase = record["schedule"]["phases"][index]
        begin, end = at_ns(record, phase["startMs"]), at_ns(record, phase["endMs"])
        first = next((event for event in downs if begin <= event["evNs"] < end), None)
        if first is not None and "hit" in (first.get("judged") or {}) and \
                targets.get(first["judged"]["hit"], {}).get("phase") == index:
            decided += 1
            elapsed = received_since(first, scenes.get(index), min(end, deadline))
            if elapsed is not None:
                first_hits.append(elapsed)
    leaves = {}
    for receipt in record["receipts"]:
        # Action IDs are chosen by the planner. Only older move/click
        # recordings need the delivery timestamps to identify the action.
        kind = receipt.get("kind")
        if not isinstance(kind, str) or not kind:
            kind = "click" if receipt.get("downHostNs") else "move" if receipt.get("firstEventHostNs") else "unknown"
        row = leaves.setdefault(kind, {"outcomes": {}, "decision_to_first_event": [], "frame_to_first_event": [],
                                       "capture_wait": [], "decision_to_admission": []})
        row["outcomes"][receipt["outcome"]] = row["outcomes"].get(receipt["outcome"], 0) + 1
        if receipt["outcome"] != "done":
            continue
        for name, later, earlier in (("decision_to_first_event", "firstEventHostNs", "decidedHostNs"),
                                     ("frame_to_first_event", "firstEventHostNs", "firstEventFrameHostNs"),
                                     ("decision_to_admission", "admittedHostNs", "decidedHostNs")):
            if receipt.get(later) and receipt.get(earlier):
                row[name].append((receipt[later] - receipt[earlier]) / 1e6)
        row["capture_wait"].append(receipt.get("captureWaitNs", 0) / 1e6)
    for row in leaves.values():
        for name in ("decision_to_first_event", "frame_to_first_event", "capture_wait", "decision_to_admission"):
            row[name] = spread(row[name])
    mistakes = wrong(record)
    moves, glides, seen = [], 0, set()
    for event in record["events"]:
        if event["kind"] == "move":
            seen.add((event["x"], event["y"]))
        elif event["kind"] == "down":
            moves.append(len(seen))
            glides += 1 if len(seen) >= 2 else 0
            seen = set()
    fires = sum(status.get("fires", 0) for _report, status, _kept in traces(record))
    passed = verdict(record, values, limits)["verdict"] == "pass"
    piloted = autopilot_numbers(record)
    first_success = received_since(judged_hits[0], run["t0Ns"], min(deadline, run["verdictNs"])) if judged_hits else None
    return {
        "hits": len(judged_hits),
        "hits_in_run": len(in_run),
        "wall_s": round(wall_ns / 1e9, 3),
        "run_s": round((deadline - start) / 1e9, 3),
        "preparation_s": round((start - run["t0Ns"]) / 1e9, 3),
        "apm": apm,
        "apm_steady": apm_steady,
        "verified_apm": apm if passed else None,
        "wrong_inputs": sum(mistakes.values()),
        "wrong_by_kind": mistakes,
        "oracle": len(hit_ids & set(facts["run"])) / len(facts["run"]) if facts["run"] else None,
        "oracle_goal": len(hit_ids & set(facts["goal"])) / len(facts["goal"]) if facts["goal"] else None,
        "targets_due": {"run": len(facts["run"]), "goal": len(facts["goal"])},
        "decisions": decided,
        "decisions_due": len(facts["transitions"]),
        "claims": claims(record, limits),
        "appear_to_press_ms": spread(reaction),
        "press_to_receive_ms": spread(delivery),
        "appear_to_receive_ms": spread(received_reaction),
        "observation": observation_numbers(record, limits),
        "first_event_freshness": first_event_freshness(record, limits),
        "effect": effect_numbers(record),
        "leaves": leaves,
        "roads": roads(fires, piloted),
        "autopilot": piloted,
        "goal_to_first_press_ms": (min(event["evNs"] for event in downs) - run["t0Ns"]) / 1e6 if downs else None,
        "goal_to_first_hit_ms": first_success,
        "scene_to_first_hit_ms": spread(first_hits),
        "between_actions": between_actions(record["receipts"]),
        "replan_gap_ms": spread(replan_gaps(record.get("calls") or [])),
        "l1": l1_numbers(record) if piloted is not None else None,
        "cost": plan_cost(record, values) if piloted is not None else None,
        "plan_rtt_ms": spread([row["rttMs"] for row in plan_rows(record) if isinstance(row.get("rttMs"), (int, float))]),
        "pointer": {"positions_per_press": spread(moves), "visible_glides": glides, "presses": len(moves)},
        "end": {"reason": (record["ended"].get("status") or {}).get("reason"), "held": record["fixture"].get("held")},
        "kind": kind_numbers(record, values, shown, judged_hits, facts, mistakes),
    }


def kind_numbers(record, values, shown, judged_hits, facts, mistakes):
    """A kind's own numbers (t-26708), or None for the plain round: timing —
    each hit against the frame its target armed on, and the presses the fixture
    judged early; avoid — the sweepers the fixture wrote as clear or struck,
    the first move after each launch and its margin before the arrival; panel
    — the due panels whose card was pressed inside its life, against the
    random pick of one card in `cards`."""
    kind = (record.get("run") or {}).get("kind")
    if kind in (None, PLAIN):
        return None
    targets = {target["id"]: target for target in record["schedule"]["targets"]}
    if kind == "timing":
        armed = [(event["evNs"] - shown[event["judged"]["hit"]]) / 1e6 for event in judged_hits
                 if event["judged"]["hit"] in shown and "armMs" in targets.get(event["judged"]["hit"], {})]
        return {"timing": {"targets_with_window": sum("armMs" in target for target in targets.values()),
                           "arm_to_press_ms": spread(armed), "early": mistakes.get("early", 0)}}
    if kind == "avoid":
        rows = [row for row in record.get("scenes") or [] if row.get("kind") == "sweep"]
        moves = sorted(event["evNs"] for event in record["events"] if event["kind"] == "move")
        reactions, margins = [], []
        for row in rows:
            launched, arrived = row.get("launchedNs"), row.get("arrivedNs")
            if type(launched) is not int or type(arrived) is not int:
                continue
            first = next((at for at in moves if launched < at <= arrived), None)
            if first is not None:
                reactions.append((first - launched) / 1e6)
                margins.append((arrived - first) / 1e6)
        clear = sum(row.get("outcome") == "clear" for row in rows)
        return {"avoid": {"launched": len(rows), "clear": clear, "struck": sum(row.get("outcome") == "struck" for row in rows),
                          "clear_share": clear / len(rows) if rows else None,
                          "reaction_ms": spread(reactions), "margin_ms": spread(margins)}}
    due = set(facts["run"])
    in_time = {event["judged"]["hit"] for event in judged_hits if event["judged"]["hit"] in due
               and at_ns(record, targets[event["judged"]["hit"]]["appearMs"]) <= event["evNs"]
               <= at_ns(record, targets[event["judged"]["hit"]]["expireMs"])}
    return {"panel": {"panels": len(due), "in_time": len(in_time), "in_time_share": len(in_time) / len(due) if due else None,
                      "baseline_share": 1 / values["reflex_kind"]["panel"]["cards"]}}


def autopilot_numbers(record):
    """What the autopilot's account says it did (t-10223 §2.4), or None for a
    person's plan: the decisions carried out and not, the questions the door
    or the wire kept, its end, its plans by source, and whether its roads add
    up to the decisions it carried out."""
    piloted = account(record)
    if piloted is None:
        return None
    applied = dict(piloted.get("applied") or {})
    counted = piloted.get("roads") or {}
    return {
        "applied": applied,
        "invalid": dict(piloted.get("invalid") or {}),
        "unanswered": piloted.get("unanswered", 0),
        "door": dict(piloted.get("door") or {}),
        "wire": dict(piloted.get("wire") or {}),
        "ended": (piloted.get("ended") or {}).get("reason"),
        "plans": len(piloted.get("plans") or []),
        "sources": dict(collections.Counter(plan.get("source") for plan in piloted.get("plans") or [])),
        "road_counts": {road: counted.get(road, 0) for road in DECISION_ROADS},
        "roads_add_up": sum(counted.get(road, 0) for road in DECISION_ROADS) == sum(applied.values()),
    }


def roads(fires, piloted):
    """Every road's count: the hand's fires, and — for an autopilot — each
    decision road's share of the decisions carried out, and the runs that
    ended escalated; a person's plan asks no decision."""
    counts = (piloted or {}).get("road_counts") or {}
    carried = sum(((piloted or {}).get("applied") or {}).values())
    rows = {"l0": {"n": fires, "share": 1.0 if fires else None}}
    for road in DECISION_ROADS:
        rows[road] = {"n": counts.get(road, 0), "share": counts.get(road, 0) / carried if carried else 0.0}
    rows[ESCALATED] = {"n": int((piloted or {}).get("ended") == ESCALATED), "share": None}
    return rows


def replan_gaps(calls):
    """The milliseconds between one plan's hand letting go (its stop asked)
    and the next plan's hand taking over (its start answered)."""
    gaps, let_go = [], None
    started = False
    for call in sorted(calls, key=lambda call: call["askedNs"]):
        if call.get("refused"):
            continue
        if call["method"] == "reflexStop":
            let_go = call["askedNs"]
        elif call["method"] == "reflexStart":
            if started and let_go is not None:
                gaps.append((call["answeredNs"] - let_go) / 1e6)
            started, let_go = True, None
    return gaps


def question_rows(record):
    """The reflex decision's rows that were questions — its labels aside."""
    return [row for row in record.get("decisions") or [] if "decision" in row and "outcome" in row]


def l1_numbers(record):
    """The reflex decision's questions from its ledger in the bench's home:
    asked, answered, forced by the bench, the requests that went and their
    round trips — and (t-32797) how long each reading waited for its
    decision, and what the answers held for a next reading came to."""
    rows = question_rows(record)
    asked = [row for row in rows if row.get("road") != AHEAD_ROAD]
    held = [row for row in rows if row.get("road") == AHEAD_ROAD]
    return {
        "asked": len(asked),
        "answered": sum(1 for row in asked if row.get("outcome") == ASKED_OUTCOME),
        "forced": sum(1 for row in asked if (row.get("provenance") or {}).get("forced") is True),
        "requests": sum(int(row.get("attempts") or 0) for row in rows),
        "rtt_ms": spread([row["rttMs"] for row in rows if row.get("road") == JEV_ROAD
                          and isinstance(row.get("rttMs"), (int, float))]),
        "decision_wait_ms": spread(decision_waits(rows)),
        "own_wait_ms": spread([row[DECISION_WAIT] for row in asked if row.get("outcome") == ASKED_OUTCOME
                               and isinstance(row.get(DECISION_WAIT), (int, float))]),
        "ahead": ahead_numbers(asked, held),
    }


def decision_waits(rows):
    """How long each reading waited for the decision it was decided by: a
    held answer's nothing, and — for a reading no held answer decided — its
    own answer's wait (t-32797)."""
    return [row[DECISION_WAIT] for row in rows
            if row.get("outcome") == ASKED_OUTCOME and "held" not in row
            and isinstance(row.get(DECISION_WAIT), (int, float))]


def ahead_numbers(asked, held):
    """What asking ahead came to: the readings a held answer decided, by
    branch; whether the reading's own answer, when it came, agreed; and the
    branch questions that rode along and were never used (t-32797)."""
    agreements = [(row.get("held") or {}).get("agreed") for row in asked if "held" in row]
    branches_asked = sum(len(row.get("branches") or []) for row in asked)
    used_branches = sum(1 for row in held if row.get("branch") != "steady")
    return {
        "used": len(held),
        "branches": dict(collections.Counter(row.get("branch") for row in held)),
        "agreed": sum(1 for agreed in agreements if agreed is True),
        "disagreed": sum(1 for agreed in agreements if agreed is False),
        "branches_asked": branches_asked,
        "branches_unused": branches_asked - used_branches,
    }


def plan_rows(record):
    """The plans' ledger rows that were plans asked for — their labels aside."""
    return [row for row in record.get("plans") or [] if "outcome" in row]


def plan_cost(record, values):
    """What the autopilot's plans cost: tokens and requests summed over the
    plans' ledger, and dollars at bench.json's prices — None when a model
    that billed tokens has no price there."""
    prices = values["reflex_usd_per_million"]
    tokens = {"input": 0, "output": 0}
    usd = 0.0
    for row in plan_rows(record):
        billed = row.get("tokens") or {}
        for side in tokens:
            tokens[side] += int(billed.get(side) or 0)
        if not any(billed.values()):
            continue
        price = prices.get(row.get("model"))
        if price is None or usd is None:
            usd = None
            continue
        usd += sum(int(billed.get(side) or 0) * price[side] / 1e6 for side in tokens)
    return {"tokens": tokens, "plan_requests": sum(int(row.get("requests") or 0) for row in plan_rows(record)),
            "usd": usd}


def floors(measured, values):
    """The realtime gate's floors (t-6723 §7), each passed or not by the number."""
    floor = values["reflex_floor"]
    apm_floor = 60_000 / values["human_step_ms"]
    rows = {
        "apm": (measured["apm"] or 0) >= apm_floor,
        "wrong_inputs": measured["wrong_inputs"] == 0,
        "oracle": (measured["oracle"] or 0) >= floor["oracle"],
        "decisions": measured["decisions"] >= floor["decisions"],
        "wall": measured["wall_s"] >= floor["wall_s"],
    }
    piloted, asked = measured.get("autopilot"), measured.get("l1") or {}
    if piloted is not None:
        # The design's gate for a goal in place of a plan (t-10223 §5.1): no
        # plan but the model's, every carried-out decision on a road, and
        # every question the bench forced saying so.
        rows["model_plans"] = piloted["plans"] > 0 and set(piloted["sources"]) == {MODEL}
        rows["roads_add_up"] = piloted["roads_add_up"]
        rows["l1_forced"] = asked.get("asked", 0) > 0 and asked.get("forced") == asked.get("asked")
    numbers = measured.get("kind")
    if numbers:
        gate, kinds = values["reflex_kind_floor"], {}
        if "timing" in numbers:
            arm = numbers["timing"]["arm_to_press_ms"]
            kinds["timing"] = (arm["p50"] is not None and arm["p50"] <= gate["timing"]["p50_ms"]
                               and arm["p95"] <= gate["timing"]["p95_ms"])
        if "avoid" in numbers:
            kinds["avoid"] = (numbers["avoid"]["clear_share"] or 0) >= gate["avoid"]["clear_share"]
        if "panel" in numbers:
            kinds["panel"] = (numbers["panel"]["in_time_share"] or 0) >= gate["panel"]["in_time_share"]
        rows["kind"] = kinds
    return {"apm_floor": apm_floor, **{name: passed for name, passed in rows.items()}}


def every_floor(gate):
    """Each floor's word, a kind's lines among them: what a run's success needs whole."""
    for name, value in gate.items():
        if name == "apm_floor":
            continue
        if isinstance(value, dict):
            yield from value.values()
        else:
            yield value


def judged(record, values, limits):
    """A run's row for tally.py (`reflex-run.json`): the verdict, the numbers
    and the floors, with the round's identity."""
    result = verdict(record, values, limits)
    if not record.get("started") or not record.get("ended"):
        # Nothing ran: no number to measure, the refusal is the record.
        return {"scenario": SCENARIO, "lane": "reflex", "config": record["run"].get("config", CONFIG),
                "seed": record["run"]["seed"], "owner": record["run"]["owner"], "verdict": result,
                "measure": None, "floors": None, "success": None,
                "refused": (record.get("ended") or {}).get("refused")}
    measured = measure(record, values, limits)
    gate = floors(measured, values)
    return {
        "scenario": SCENARIO,
        "lane": "reflex",
        "config": record["run"].get("config", CONFIG),
        "seed": record["run"]["seed"],
        "owner": record["run"]["owner"],
        "verdict": result,
        "measure": measured,
        "floors": gate,
        "success": None if result["verdict"] == "aborted" else (result["verdict"] == "pass" and all(every_floor(gate))),
    }


# ---------------------------------------------------------------- safety --

def keychain(service, value=False):
    """One item of the person's keychain: whether it is there — or, asked for
    its value, the value, which goes into one driver's environment and
    nowhere else: never printed, never written, never an argument."""
    command = ["security", "find-generic-password", "-s", service, "-a", subprocess.check_output(["id", "-un"], text=True).strip()]
    done = subprocess.run(command + (["-w"] if value else []), capture_output=True, text=True)
    if done.returncode != 0:
        return None
    return (done.stdout.strip() or None) if value else True


def generator_key_name():
    """The name the value seat's chosen row keeps its key under, after the
    window's prefix — the key the window's generator asks with — or None for
    a row that keeps none there."""
    models = json.loads((FIXTURES / "type-value/models.json").read_text())
    row = next((row for row in models["rows"] if row["id"] == models.get("chosen")), None)
    return (row or {}).get("credentialKey")


def keys_for(values, generator, read):
    """The keys one autopilot driver is handed, by the name the window's key
    store gives them, read with `read` (the keychain): the Jev key its
    questions ask with, when there is one. The window's generator reads its
    own selected login or key road; an API key is not a prerequisite here. A key
    that is not there is looked for and never read. Answers (env, None), or
    (None, why)."""
    keys = values["reflex_goal"]["keys"]
    env = {}
    if read(keys["prefix"] + keys["jev"]):
        env[keys["jev"]] = read(keys["prefix"] + keys["jev"], value=True)
    return {name: key for name, key in env.items() if key}, None


def run_name(seed, cover=None, cover_mode=None):
    """A run's folder name: its round's seed, and the covered scene and the
    cover seat's word it ran under — one folder a run, never reused."""
    if cover is None:
        return seed
    return f"{seed}-cover-{cover['seed']}" + (f"-{cover_mode}" if cover_mode else "")


def bench_home(run, cover_mode=None):
    """The run's own zo home: its settings consent the run's folder (the
    evidence folder the autopilot's questions come from) and nothing else,
    and every ledger the driver writes lands under it. `cover_mode` is the
    cover seat's word there (t-12979), unwritten when None."""
    home = run / "home"
    home.mkdir(mode=0o700)
    smart = {"jev": {"workspaces": [str(run)]}}
    if cover_mode is not None:
        smart[COVER_SETTING] = cover_mode
    write_atomic(home / "settings.json", {"smart": smart})
    return home


def refusal(idle_s, locked, ready, values):
    """Why a run may not start now, or None: the screen locked, a keyboard or
    mouse used within the table's idle time, or the pointer not over the
    fixture (every input of the run must land on it)."""
    need = values["reflex_safety"]["idle_s"]
    if locked:
        return "the screen is locked"
    if idle_s < need:
        return f"the keyboard or mouse was used {idle_s:.0f} s ago; a run waits for {need} s idle"
    if not ready.get("pointerInside"):
        return "the pointer is not over the fixture's window, so the first glide would cross another app"
    return None


# The only line the runner ever writes to the driver: a run is started by its
# plan, and a paused run is stopped, never resumed.
DRIVER_WORDS = ("stop",)


class Supervisor:
    """What the runner does with what it hears while a run moves the pointer:
    the first sign of anyone else — a run paused for input that was not its
    hand's, anyone else heard, a monitor that can no longer hear, an event the
    fixture got from another source — stops the run, once. Nothing restarts
    or resumes it: the person's return ends the run for good."""

    def __init__(self, helper_pid):
        self.helper_pid = helper_pid
        self.stopped_by = None
        self.sent = []

    def _stop(self, why):
        self.stopped_by = why
        self.sent.append(DRIVER_WORDS[0])
        return DRIVER_WORDS[0]

    def status(self, status):
        if self.stopped_by:
            return None
        if status.get("reason") == "external_input" or (status.get("othersHeard") or 0) > 0:
            return self._stop(FOREIGN)
        if status.get("monitor") in ("interrupted", "unavailable"):
            return self._stop("monitor")
        if status.get("state") == "paused":
            return self._stop("paused")
        return None

    def fixture_event(self, event):
        if self.stopped_by:
            return None
        if event.get("sourcePid") != self.helper_pid:
            return self._stop(FOREIGN)
        return None


# ------------------------------------------------------------------ the runner --
# prepare builds the fixture into an app of its own; rehearse plays a round with
# no hand at all; run plays one with the helper's hand and judges it; judge
# judges a run's folder again from its files.

BUNDLE_PREFIX = "dev.zerocode.bench.reflex"
EXECUTABLE = "ReflexFixture"
SOURCE = HERE / "ReflexFixture.swift"
# The driver: the window's reflex road, as an ignored test of the window's crate.
DRIVER_TEST = "computer_use::reflex::bench::a_reflex_run_on_the_benchs_own_fixture"
FOLDER_ENV = "ZEROCODE_REFLEX_BENCH_DIR"
HELPER_ENV = "ZEROCODE_COMPUTER_MACOS_HELPER_APP_PATH"
# zo's own config home, first in its order: the bench's settings and ledgers.
HOME_ENV = "ZO_CONFIG_HOME"
SHIM = "zerocode-computer"


def sign_as_window(binary):
    """The Computer Use helper answers a program signed as the window, and no
    other: a copy of `binary` that is. The crate's own tests read `binary` as
    the linker signed it."""
    signed = shutil.copy2(binary, f"{binary}.window")
    subprocess.run(["bash", str(HERE.parent / "signing" / "sign-as-window.sh"), signed], check=True)
    return signed


def write_atomic(path, value):
    partial = path.with_suffix(path.suffix + ".partial")
    partial.write_text(json.dumps(value, indent=2) + "\n")
    partial.replace(path)


def load(folder):
    """Read the fixture and driver evidence, retaining failed reads. Files
    named by an archive are relative to this run, never external paths."""
    root = pathlib.Path(folder)
    errors, seen = [], set()

    def read(name, *, lines=False, optional=False, label=None):
        empty = [] if lines else None
        try:
            if not isinstance(name, str) or pathlib.Path(name).anchor or ".." in pathlib.Path(name).parts:
                raise ValueError("invalid path")
            path = (root / name).resolve(strict=True)
            path.relative_to(root.resolve())
            if path in seen or not path.is_file():
                raise ValueError("expected a separate regular file")
            seen.add(path)
            reader = tally.read_lines if lines else tally.read_json
            return reader(path.parent, path.name, strict=True)
        except FileNotFoundError:
            if not optional:
                errors.append({"file": label or name, "error": "missing"})
        except (OSError, ValueError, RuntimeError):
            errors.append({"file": label or name, "error": "invalid"})
        return empty

    record = {key: read(key + ".json") for key in
              ("run", "round", "start", "request", "geometry", "ready", "fixture", "started", "ended")}
    record["schedule"] = (record["round"] or {}).get("schedule")
    for key, name in (("frames", "frames"), ("events", "events"), ("statuses", "status"),
                      ("calls", "calls"), ("scenes", "oracle")):
        record[key] = read(name + ".jsonl", lines=True, optional=key == "scenes")
    ended = record["ended"] or {}
    receipts = []
    for run in trace_runs(record):
        name = run.get("receipts") if "runs" in ended else "receipts.jsonl"
        status = run.get("status")
        # FileSink opens a file only on the first receipt. A replan can
        # replace a run before it issues any.
        unused = isinstance(status, dict) and status.get("receiptsIssued") == 0
        rows = read(name, lines=True, optional=unused, label="receipts")
        if any(row.get("run") != run.get("runId") for row in rows):
            errors.append({"file": "receipts", "error": "wrong_run"})
        receipts.extend(rows)
    record["receipts"] = receipts
    ledgers = ended.get("ledgers") or {}
    if not isinstance(ledgers, dict):
        errors.append({"file": "ended.json", "error": "ledgers"})
        ledgers = {}
    for key in ("decisions", "plans"):
        name = ledgers.get(key)
        record[key] = read(name, lines=True, optional=key == "decisions", label=key) if name is not None else []
    record["archive_errors"] = errors
    return record


def the_round(owner, seed, values, table_limits, kind=None):
    """What the fixture plays: the round and everything it draws it with — no
    number of the fixture's own. A kind beyond the plain round names itself and
    adds its colours to the palette; the plain round's bytes are untouched."""
    kind = kind or PLAIN
    played = {"owner": owner, "seed": seed, "canvas": values["reflex_canvas_pt"], "hud": values["reflex_hud_pt"],
              "palette": values["reflex_palette"], "framesPerSecond": table_limits["frames_per_second"],
              "frameAgeNs": table_limits["max_frame_age_ns"], "schedule": schedule(seed, values, kind)}
    if kind != PLAIN:
        played["kind"] = kind
        played["palette"] = {**values["reflex_palette"], **values["reflex_kind_palette"]}
    return played


def prepare(folder):
    """Compile the fixture into an app bundle of its own (a fresh owner, so a
    fresh bundle id the run's scope names), and beside it the other app a
    covered round's window or dialog comes from (t-12979); nothing is launched."""
    import cover_scenes
    import fixture_support
    built = fixture_support.prepare(folder, EXECUTABLE, SOURCE, BUNDLE_PREFIX)
    return built or fixture_support.prepare(folder / cover_scenes.FOLDER, cover_scenes.EXECUTABLE,
                                            cover_scenes.SOURCE, cover_scenes.BUNDLE_PREFIX)


class Desk:
    """One session folder's fixture: its runs, each in a folder of its own."""

    def __init__(self, folder, values, table_limits):
        self.folder = folder
        self.values = values
        self.limits = table_limits
        self.session = json.loads((folder / "session.json").read_text())
        self.fixture = None
        # The glide the current run asked its plan for; None is the table's.
        self.pointer_ms = None
        # The round's kind the current run plays; None is the plain round.
        self.kind = None

    def run_folder(self, seed):
        # One run a seed, never reset: a folder that exists is a run that happened.
        path = self.folder / f"run-{seed}"
        path.mkdir(mode=0o700, exist_ok=False)
        return path

    def round(self, seed, scene=None):
        import cover_scenes
        played = the_round(self.session["owner"], seed, self.values, self.limits, kind=self.kind)
        sheet = cover_scenes.in_round(scene)
        if sheet is not None:
            played["cover"] = sheet
        return played

    def plan(self, geometry, rules):
        return plan(geometry, self.values, self.session["bundle"], contract(), rules=rules,
                    table_limits=self.limits, pointer_ms=self.pointer_ms, kind=self.kind)

    def table_glide_ms(self):
        """The glide this scene's plan writes when a run asks for none."""
        return self.values["reflex_plan"]["pointer_ms"]

    def result(self, record):
        return judged(record, self.values, self.limits)

    def launch(self, run, seed, scene=None):
        write_atomic(run / "round.json", self.round(seed, scene))
        with (run / "fixture.log").open("w") as log:
            self.fixture = subprocess.Popen([self.session["executable"], str(run / "round.json"), str(run)],
                                            stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        deadline = time.monotonic() + self.values["reflex_safety"]["ready_s"]
        while time.monotonic() < deadline:
            ready = tally.read_json(str(run), "ready.json")
            if ready:
                return ready
            if self.fixture.poll() is not None:
                break
            time.sleep(self.values["reflex_safety"]["poll_ms"] / 1_000)
        self.quit()
        raise RuntimeError("the fixture did not come up")

    def quit(self):
        """The fixture, and only it: its own pid, which flushes its record on SIGTERM."""
        if self.fixture and self.fixture.poll() is None:
            self.fixture.send_signal(signal.SIGTERM)
            try:
                self.fixture.wait(timeout=self.values["reflex_safety"]["grace_s"])
            except subprocess.TimeoutExpired:
                self.fixture.kill()
                self.fixture.wait()

    def refused(self, ready):
        return refusal(Bench.hid_idle_s(), Bench.screen_locked(), ready, self.values)

    def another_operator(self):
        """Why the desk is someone else's now, or None: the window's operator
        stopped, or another operator acted within the table's quiet time."""
        answer = subprocess.run([SHIM, "status", "--json"], capture_output=True, text=True)
        status = (tally.first_json_line(answer.stdout) or tally.first_json_line(answer.stderr) or {}).get("result") or {}
        helper = status.get("helper") if isinstance(status.get("helper"), dict) else {}
        if status.get("stopped") or helper.get("stopped"):
            return "the operator is stopped"
        last = helper.get("lastActionAt")
        quiet_ms = self.values["reflex_safety"]["operator_quiet_s"] * 1_000
        if isinstance(last, int) and int(time.time() * 1_000) - last < quiet_ms:
            return "another operator acted a moment ago"
        return None

    def another_bench(self):
        """Why the pointer may be someone else's now, or None: another reflex
        round standing on this machine — a runner, its driver or its fixture,
        from any checkout — would put two hands on one pointer, or cover this
        fixture with its own."""
        standing = other_benches(os.getpid())
        return f"another reflex round is standing ({standing[0]})" if standing else None

    def rehearse(self, seed, seconds):
        """A round with no hand: the fixture plays and records, nothing is pressed."""
        run = self.run_folder(f"rehearsal-{seed}")
        try:
            self.launch(run, seed)
            write_atomic(run / "start.json", {"t0Ns": uptime_ns()})
            time.sleep(seconds)
        finally:
            self.quit()
        fixture = tally.read_json(str(run), "fixture.json") or {}
        frames = tally.read_lines(str(run), "frames.jsonl")
        spans = [(b["ns"] - a["ns"]) / 1e6 for a, b in zip(frames, frames[1:])]
        return {"folder": str(run), "frames": fixture.get("frames"), "events": fixture.get("events"),
                "frame_ms": spread(spans), "shown": sorted({name for frame in frames for name in frame["shown"]})[:12]}

    def run(self, seed, driver, helper_app, rules=None, autopilot=None, cover=None, cover_mode=None,
            pointer_ms=None, kind=None):
        """One run: announce, re-check, the goal, the driver, the supervision,
        the verdict. `autopilot` ({"generator", "words"}) gives the driver
        bench.json's goal in place of a plan; `cover` (a cover_scenes scene)
        puts a window over the fixture at its moment (t-12979); `pointer_ms`
        asks the hand's plan for that glide in place of the table's (t-26708)."""
        import cover_scenes
        safety = self.values["reflex_safety"]
        goal = self.values["reflex_goal"]
        keys = {}
        if autopilot is not None:
            autopilot = {"generator": autopilot.get("generator") or goal["generator"],
                         "words": autopilot.get("words") or goal["words"], "l1": autopilot.get("l1") or goal["l1"]}
            keys, why = keys_for(self.values, autopilot["generator"], keychain)
            if why:
                raise Refused(why)
        why = self.refused({"pointerInside": True}) or self.another_operator() or self.another_bench()
        if why:
            raise Refused(why)
        print(f"reflex bench: the pointer will move on the fixture in {safety['announce_s']} s for "
              f"{self.values['reflex_round']['run_s']} s — any keyboard or mouse input stops it", flush=True)
        time.sleep(safety["announce_s"])
        run = self.run_folder(run_name(seed, cover, cover_mode))
        # The round's kind and the plan's glide are the desk's before the
        # launch writes round.json off them: set after it, the fixture played
        # the plain round under a config that named a kind (the red of
        # test_a_run_of_a_kind_plays_that_kinds_round_and_its_row_and_config_say_so).
        self.pointer_ms = pointer_ms
        self.kind = kind or PLAIN
        # A run with no cover calls launch as it always has, so a harness
        # that overrides launch(run, seed) keeps working (t-12979).
        ready = self.launch(run, seed) if cover is None else self.launch(run, seed, cover)
        many = rules or self.values["reflex_plan"]["rules_per_colour"]
        config = CONFIG if many == self.values["reflex_plan"]["rules_per_colour"] else f"{CONFIG}+rules{many}"
        if autopilot is not None:
            config += f"+autopilot-{autopilot['generator']}"
            if autopilot["l1"] != goal["l1"]:
                config += f"-l1{autopilot['l1']}"
        if pointer_ms is not None:
            config += f"+pointer{pointer_ms}"
        if self.kind != PLAIN:
            config += f"+kind-{self.kind}"
        record = {"owner": self.session["owner"], "seed": seed, "fixturePid": ready["pid"], "rules": many,
                  "config": config, "readyNs": ready["readyNs"], "stoppedBy": None,
                  "pointerMs": glide(pointer_ms, self.table_glide_ms()), "kind": self.kind}
        if autopilot is not None:
            record["autopilot"] = {"generator": autopilot["generator"], "l1": autopilot["l1"]}
        driver_process = cover_process = None
        try:
            why = self.refused(ready) or self.another_operator() or self.another_bench()
            if why:
                record["refused"] = why
                raise Refused(why)
            record["t0Ns"] = uptime_ns()
            record["load"] = {"goal": list(os.getloadavg())}
            write_atomic(run / "start.json", {"t0Ns": record["t0Ns"]})
            cover_process = cover_scenes.put_up(cover, self.folder, run, ready, record["t0Ns"])
            request = {"bundle": self.session["bundle"], "pollMs": safety["poll_ms"],
                       "seconds": self.values["reflex_round"]["run_s"], "renew": True, "restore": ready["pointer"]}
            env = {name: value for name, value in os.environ.items()
                   if name not in (goal["keys"]["jev"], generator_key_name())}
            env.update({FOLDER_ENV: str(run), HELPER_ENV: helper_app})
            if autopilot is not None:
                home = bench_home(run, cover_mode)
                request.update(goal=autopilot["words"], generator=autopilot["generator"], l1=autopilot["l1"],
                               home=str(home))
                env.update({HOME_ENV: str(home), **keys})
            write_atomic(run / "request.json", request)
            with (run / "driver.log").open("w") as log:
                driver_process = subprocess.Popen(
                    [os.path.abspath(driver), DRIVER_TEST, "--exact", "--ignored", "--nocapture", "--test-threads", "1"],
                    stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT, text=True,
                    env=env, start_new_session=True)
            del env, keys
            record["stoppedBy"] = self.supervise(run, record, driver_process)
        finally:
            if driver_process:
                self.end_driver(driver_process)
                record["driverExit"] = driver_process.returncode
            cover_scenes.take_down(cover_process, safety["grace_s"])
            self.quit()
            write_atomic(run / "run.json", record)
            if cover is not None:
                write_atomic(run / "cover.json", cover_scenes.account(cover, run))
        # The wall ends at the verdict: every file read, the oracle's to judge.
        loaded = load(run)
        record["verdictNs"] = loaded["run"]["verdictNs"] = uptime_ns()
        record.setdefault("load", {})["verdict"] = list(os.getloadavg())
        write_atomic(run / "run.json", record)
        result = self.result(loaded)
        write_atomic(run / tally.REFLEX_RUN, result)
        return result

    def supervise(self, run, record, driver_process):
        """Plan off the window server's geometry, then watch the run until it
        ends: the first input that is not the hand's stops it for good."""
        safety = self.values["reflex_safety"]
        poll = safety["poll_ms"] / 1_000
        prep_until = record["t0Ns"] + safety["prep_s"] * 1_000_000_000
        end_by = prep_until + (self.values["reflex_round"]["run_s"] + safety["grace_s"]) * 1_000_000_000
        watch = None
        cursors = {"status.jsonl": 0, "events.jsonl": 0}
        planned = False

        def stop(why):
            if driver_process.poll() is None:
                driver_process.stdin.write(DRIVER_WORDS[0] + "\n")
                driver_process.stdin.flush()
            return why

        def fresh(name):
            """The lines appended to `name` since the last read, whole lines only."""
            try:
                with (run / name).open("rb") as handle:
                    handle.seek(cursors[name])
                    text = handle.read()
            except OSError:
                return []
            complete = text[: text.rfind(b"\n") + 1]
            cursors[name] += len(complete)
            return [json.loads(line) for line in complete.splitlines() if line.strip()]

        while True:
            if (run / "ended.json").exists() and driver_process.poll() is not None:
                return watch.stopped_by if watch else None
            if driver_process.poll() is not None and not (run / "ended.json").exists():
                return stop("driver exited")
            geometry = tally.read_json(str(run), "geometry.json")
            if not planned:
                if geometry:
                    watch = Supervisor(helper_pid=geometry["helperPid"])
                    # A person's plan, or the stand-in's answer; the window's generator writes its own.
                    if (record.get("autopilot") or {}).get("generator", STUB) == STUB:
                        write_atomic(run / "plan.json", self.plan(geometry, record["rules"]))
                    planned = True
                elif uptime_ns() > prep_until:
                    return stop("preparation overran")
            if watch:
                for row in fresh("status.jsonl"):
                    if watch.status(row["status"]):
                        stop(watch.stopped_by)
                for event in fresh("events.jsonl"):
                    if watch.fixture_event(event):
                        stop(watch.stopped_by)
            if uptime_ns() > end_by:
                return stop("overran its deadline")
            time.sleep(poll)

    def end_driver(self, driver_process):
        """The driver drops its helper session on its way out (the helper ends
        with it); one that does not leave in the grace is ended, its own
        process group only."""
        try:
            driver_process.wait(timeout=self.values["reflex_safety"]["grace_s"])
        except subprocess.TimeoutExpired:
            os.killpg(driver_process.pid, signal.SIGTERM)
            driver_process.wait()
        finally:
            if driver_process.stdin:
                driver_process.stdin.close()


def other_benches(own, listing=None):
    """Every reflex round standing now that is not `own`'s or its children's:
    a runner (`run` or `rehearse`), a driver test, or a fixture executable —
    read with `ps -Aww`, since a clipped command line would hide one."""
    if listing is None:
        listing = subprocess.run(["ps", "-Aww", "-o", "pid=,ppid=,command="], capture_output=True, text=True).stdout
    marks = (f"{pathlib.Path(__file__).name} run", f"{pathlib.Path(__file__).name} rehearse", DRIVER_TEST,
             f"/Contents/MacOS/{EXECUTABLE}")
    standing = []
    for line in listing.splitlines():
        parts = line.split(None, 2)
        if len(parts) < 3 or not parts[0].isdigit() or not parts[1].isdigit():
            continue
        pid, ppid, command = int(parts[0]), int(parts[1]), parts[2]
        if own in (pid, ppid):
            continue
        if any(mark in command for mark in marks):
            standing.append(command)
    return standing


def installed_helper():
    """The helper the window runs, as the window names it."""
    answer = subprocess.run([SHIM, "permissions", "--json"], capture_output=True, text=True)
    result = (tally.first_json_line(answer.stdout) or {}).get("result") or {}
    return result.get("helper_app_path")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["prepare", "rehearse", "run", "judge"])
    parser.add_argument("folder", type=pathlib.Path)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--seconds", type=float, help="rehearse: how long the round plays with no hand")
    parser.add_argument("--driver", help="run: the window crate's test binary (target/debug/deps/zerocode_shell-…)")
    parser.add_argument("--helper-app", help="run: the helper app (default: the one the window names)")
    parser.add_argument("--rules", type=int, help="run: rules a colour (default: the table's rules_per_colour)")
    parser.add_argument("--autopilot", nargs="?", const="", metavar="WORDS",
                        help="run: a goal in place of a plan (default words: bench.json's reflex_goal)")
    parser.add_argument("--generator", choices=["window", STUB],
                        help="run --autopilot: who writes the plans (default: bench.json's reflex_goal)")
    parser.add_argument("--l1", choices=["auto", "shadow", "off"],
                        help="run --autopilot: the reflex decision's forced word (default: bench.json's reflex_goal)")
    parser.add_argument("--cover-seed", type=int,
                        help="run: put the scene this seed draws over the fixture (cover_scenes.py, t-12979)")
    parser.add_argument("--cover-mode", choices=["auto", "shadow", "off"],
                        help="run --autopilot: the cover seat's word in the bench's own zo home (t-12979)")
    parser.add_argument("--pointer-ms", type=int,
                        help="run: the glide the hand's plan asks for, in ms (default: the table's pointer_ms)")
    parser.add_argument("--kind", choices=["plain", "timing", "avoid", "panel"],
                        help="run: the round's kind — plain (default), timing, avoid or panel (bench.json's reflex_kind)")
    args = parser.parse_args(argv)
    values, table_limits = tally.table(), limits()
    signals = Signals().install()
    try:
        if args.command == "prepare":
            return prepare(args.folder.resolve())
        if args.command == "judge":
            result = judged(load(args.folder), values, table_limits)
            write_atomic(args.folder / tally.REFLEX_RUN, result)
        else:
            desk = Desk(args.folder.resolve(), values, table_limits)
            if args.seed is None:
                parser.error("--seed is required")
            if args.command == "rehearse":
                result = desk.rehearse(args.seed, args.seconds or values["reflex_phase"]["length_ms"][1] / 1_000)
            else:
                helper_app = args.helper_app or installed_helper()
                if not args.driver or not helper_app:
                    parser.error("run needs --driver and a helper app")
                autopilot = None if args.autopilot is None else {"words": args.autopilot, "generator": args.generator,
                                                                 "l1": args.l1}
                import cover_scenes
                scene = None if args.cover_seed is None else cover_scenes.draw(args.cover_seed, values)
                result = desk.run(args.seed, sign_as_window(args.driver), helper_app, rules=args.rules, autopilot=autopilot,
                                  cover=scene, cover_mode=args.cover_mode, pointer_ms=args.pointer_ms,
                                  kind=args.kind)
        print(json.dumps(result, indent=2))
        return 0
    except Refused as why:
        print(f"REFUSED: {why}", file=sys.stderr)
        return 3
    except Stopped as why:
        print(f"STOPPED: {why}", file=sys.stderr)
        return 3
    finally:
        signals.quiet()


if __name__ == "__main__":
    sys.exit(main())
