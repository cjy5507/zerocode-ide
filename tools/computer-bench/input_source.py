"""Build without launching, or run ONE approved macOS input case in a fresh fixture."""
import argparse
import json
import pathlib
import re
import signal
import subprocess
import tempfile
import time

from bench import Bench, Signals, Stopped
import fixture_support

NAME = "InputSourceFixture"
BUNDLE_PREFIX = "dev.zerocode.bench.input-source"
KOREAN = "com.apple.inputmethod.Korean.2SetKorean"
IDLE_SECONDS = 120
LIVE_SECONDS = 55  # the receiver also closes itself at this deadline
CONTROL_TIMEOUT = 2
CASES = ("type-text", "type-text-unicode", "press-key", "set-value", "paste-text", "walk-value")
# Batch steps run with --no-state, so even these app-targeted foreground steps omit the window bounds.
FULL_SCREEN_CASES = ("type", "key", "hold-key", "batch-type", "batch-key")
SAMPLE = "s"


def front_pid():
    asn = subprocess.check_output(["lsappinfo", "front"], text=True, timeout=1).strip()
    if not asn:
        raise Stopped("no front application")
    info = subprocess.check_output(["lsappinfo", "info", "-only", "pid", asn], text=True, timeout=1)
    match = re.search(r'"pid"\s*=\s*(\d+)', info)
    if not match:
        raise Stopped("unknown front PID")
    return int(match[1])


def require_idle():
    if Bench.hid_idle_s() < IDLE_SECONDS or Bench.screen_locked():
        raise Stopped("the Mac must be unlocked and idle for at least 120 seconds")


def receiver(state_file, process, bundle, field, window=None):
    if process.poll() is not None:
        raise Stopped("the receiver exited")
    state = json.loads(state_file.read_text())
    age = time.monotonic() - state["updated"]
    if (state["pid"] != process.pid or state["bundle"] != bundle or state["window"] <= 0
            or (window is not None and state["window"] != window) or state["field"] != field
            or not state["focused"] or state["interrupted"] or state["source"] != KOREAN
            or not 0 <= age <= 1 or front_pid() != process.pid):
        raise Stopped("receiver, focus, input source or front PID changed")
    return state


def command_for(case, pid, window, marks):
    if marks["pid"] != pid or marks["windowId"] != window or not marks.get("lookId"):
        raise Stopped("the look belongs to a different receiver")
    fields = marks["fields"]
    if len(fields) != 1 or fields[0].get("value") != "" or fields[0].get("secret") is not False:
        raise Stopped("expected exactly one empty, readable fixture field")
    field = fields[0]["mark"]
    items = [item for item in marks["items"] if item["mark"] == field]
    if len(items) != 1 or "elementIndex" not in items[0]:
        raise Stopped("the fixture field has no AX element")
    target = ["--app", f"pid:{pid}", "--window-id", str(window), "--no-screenshot"]
    if case == "walk-value":
        # The desktop value entry chosen by GoalWorld::type_into. No model/credentials.
        return ["set-value", "--mark", str(field), "--look", marks["lookId"], "--value", SAMPLE]
    if case == "set-value":
        return [case, *target, "--element-index", str(items[0]["elementIndex"]), "--value", SAMPLE]
    if case in ("type-text", "type-text-unicode"):
        return ["type-text", *target, "--foreground", "--text", SAMPLE]
    if case == "paste-text":
        return [case, *target, "--background", "--text", SAMPLE]
    if case == "press-key":
        return [case, *target, "--foreground", "--key", SAMPLE]
    if case == "type":
        return [case, "--foreground", "--text", SAMPLE]
    if case in ("key", "hold-key"):
        return [case, "--foreground", "--key", SAMPLE] + (["--ms", "10"] if case == "hold-key" else [])
    if case in ("batch-type", "batch-key"):
        step = command_for("type-text" if case == "batch-type" else "press-key", pid, window, marks)
        return ["batch", "--commands", json.dumps([step])]
    raise Stopped("unknown case")


def cu_reply(rc, stdout, stderr):
    for raw in (stdout, stderr):
        try:
            answer = json.loads(raw)
            if isinstance(answer, dict):
                return rc, answer
        except ValueError:
            pass
    raise Stopped(f"no structured CU answer (rc={rc}); delivery unknown")


def control(verb):
    reply = subprocess.run(["zerocode-computer", verb, "--json"], capture_output=True,
                           text=True, timeout=CONTROL_TIMEOUT)
    return cu_reply(reply.returncode, reply.stdout, reply.stderr)


def computer(argv, check):
    # Recheck the receiver immediately before each invocation and while it runs.
    # A one-step batch cannot start a second action after a change of focus.
    check()
    with subprocess.Popen(["zerocode-computer", *argv, "--json"], stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as client:
        try:
            while True:
                try:
                    out, err = client.communicate(timeout=0.1)
                    break
                except subprocess.TimeoutExpired:
                    check()
        finally:
            if client.poll() is None:
                client.kill()
                client.wait(timeout=1)
    return cu_reply(client.returncode, out, err)


def measure(case, state_file, process, bundle, field):
    ready_by = time.monotonic() + 4
    while not state_file.exists() or not json.loads(state_file.read_text())["focused"]:
        if process.poll() is not None or time.monotonic() >= ready_by:
            raise Stopped("the fixture did not become the active receiver")
        time.sleep(0.05)

    pid = process.pid
    window = receiver(state_file, process, bundle, field)["window"]

    def check():
        return receiver(state_file, process, bundle, field, window)

    rc, look = computer(["observe", "--app", f"pid:{pid}", "--window-id", str(window),
                         "--marks", "--no-screenshot"], check)
    if rc or not look.get("ok"):
        raise Stopped("could not identify the fixture field")
    argv = command_for(case, pid, window, look["result"]["marks"])
    require_idle()
    rc, answer = computer(argv, check)
    # Read live composition without a commit key. A refusal or empty field is also a result.
    until = time.monotonic() + 1
    while time.monotonic() < until:
        check()
        time.sleep(0.05)
    state = check()
    result = answer.get("result") or {}
    if case.startswith("batch-") and result.get("steps"):
        result = result["steps"][0].get("result") or {}
    action = result.get("action") or result
    return {"received": state["value"], "marked": state["marked"], "source": state["source"],
            "cu_rc": rc, "ok": answer.get("ok"), "path": action.get("path"),
            "error": (answer.get("error") or {}).get("code")}


def run_case(folder, case):
    session = json.loads((folder / "session.json").read_text())
    owner = session["owner"]
    executable = folder / f"{NAME}-{owner}.app" / "Contents/MacOS" / NAME
    bundle = f"{BUNDLE_PREFIX}.{owner}"
    if (not re.fullmatch(r"[0-9a-f]{12}", owner) or session["swiftc"] != 0
            or session["bundle"] != bundle or session["executable"] != str(executable)):
        raise Stopped("use a successfully prepared input-source fixture")

    rc, status = control("status")
    if rc or status.get("ok") is not True:
        raise Stopped("could not read the foreground input policy")
    policy = (status.get("result") or {}).get("inputPolicy")
    if policy != "shared-desktop":
        raise Stopped(f"foreground blocked (inputPolicy={policy})")
    if status["result"].get("stopped"):
        raise Stopped("Computer Use is stopped")
    time.sleep(IDLE_SECONDS)
    require_idle()
    source = subprocess.check_output([executable, "--source-id"], text=True, timeout=2).strip()
    if source != KOREAN:
        raise Stopped("two-set Korean is not selected")

    def expired(*_):
        raise Stopped("live time limit reached; delivery unknown")

    field = "unicode" if case == "type-text-unicode" else "writable"
    row = {"case": case, "requested": SAMPLE, "field": field}
    exit_code = 2
    with tempfile.TemporaryDirectory(prefix="cu-input-source-") as tmp:
        state_file = pathlib.Path(tmp) / "state.json"
        signals = Signals()
        handlers = {sig: signal.getsignal(sig) for sig in (*signals.SIGNALS, signal.SIGALRM)}
        process = None
        try:
            # Reserve time to reap the CLI and stop the helper while the receiver is still open.
            signals.install()
            signal.signal(signal.SIGALRM, expired)
            signal.setitimer(signal.ITIMER_REAL, LIVE_SECONDS - 1 - CONTROL_TIMEOUT)
            require_idle()
            process = subprocess.Popen([executable, state_file, field])
            row.update(measure(case, state_file, process, bundle, field))
            if field == "unicode" and row["ok"] and row["path"] != "synthetic":
                raise Stopped("type-text did not take the Unicode key path")
            exit_code = row["cu_rc"] or int(row["ok"] is not True)
        except (Stopped, OSError, ValueError, KeyError, subprocess.SubprocessError, KeyboardInterrupt) as error:
            row["stopped"] = str(error) or "interrupted"
        finally:
            signals.quiet()
            signal.setitimer(signal.ITIMER_REAL, 0)
            if process is not None and exit_code:
                try:
                    rc, answer = control("stop")
                    row["stop"] = {"rc": rc, "answer": answer}
                except (Stopped, OSError, subprocess.SubprocessError) as error:
                    row["stop"] = {"error": str(error)}
            if process is not None and process.poll() is None:
                try:
                    process.kill()
                    process.wait(timeout=1)
                except (OSError, subprocess.SubprocessError) as error:
                    row["closeError"] = str(error)
                    exit_code = 2
            for sig, handler in handlers.items():
                signal.signal(sig, handler)
    print(json.dumps(row, ensure_ascii=False))
    return exit_code


def main():
    frames = ("Foreground app actions normally frame the window region. Missing bounds can leave a full-screen frame. "
              "App-less type, key and hold-key and foreground batch-type and batch-key omit the bounds.")
    full_screen_help = ("Each of these five cases leaves one full-screen PNG in the window's evidence folder "
                        "for seven days. Use only with the person's permission.")
    parser = argparse.ArgumentParser(description=__doc__, epilog=f"{frames} {full_screen_help}")
    sub = parser.add_subparsers(dest="command", required=True)
    build = sub.add_parser("prepare", help="build the receiver without launching it")
    build.add_argument("folder", type=pathlib.Path)
    run = sub.add_parser("run", help="one case per approved absence", epilog=frames)
    run.add_argument("folder", type=pathlib.Path)
    run.add_argument("case", choices=(*CASES, *FULL_SCREEN_CASES),
                     help="default set: " + ", ".join(CASES))
    run.add_argument("--allow-full-screen-frame", action="store_true", help=full_screen_help)
    run.add_argument("--approved-away", action="store_true", required=True,
                     help="the coordinator confirmed the person's absence and this run")
    args = parser.parse_args()
    folder = args.folder.resolve()
    if args.command == "prepare":
        return fixture_support.prepare(folder, NAME, pathlib.Path(__file__).with_name(NAME + ".swift"), BUNDLE_PREFIX)
    if args.case in FULL_SCREEN_CASES and not args.allow_full_screen_frame:
        run.error("this case leaves a full-screen evidence frame; add --allow-full-screen-frame")
    try:
        return run_case(folder, args.case)
    except (Stopped, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        parser.exit(2, f"stopped: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
