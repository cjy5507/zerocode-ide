import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const shellSrc = readFileSync(new URL("../shell.js", import.meta.url), "utf8");

function extractFn(src, name) {
  const match = src.match(new RegExp(`^function ${name}\\(.*?^\\}`, "ms"));
  assert.ok(match, `${name} must exist in ui/shell.js`);
  return match[0];
}

const fns = ["watchTour", "startTour", "closeTour", "tourSurfaceReady", "askForTour"].map((name) =>
  extractFn(shellSrc, name),
);
const settingsSrc = readFileSync(new URL("../shell-settings.js", import.meta.url), "utf8");
const stateDecls = shellSrc.match(
  /^let activeTour = null;.*?^let pendingTourId = null;/ms,
)?.[0];
assert.ok(stateDecls, "tour state declarations must exist in ui/shell.js");

function makeContext({ visibleTargets = new Set(["board-columns", "tasks-list"]), modalOpen = false, throwOnInvoke = false } = {}) {
  const listeners = { resize: new Set(), scroll: new Set() };
  const activeTimers = new Set();
  let nextTimerId = 1;
  const pendingDecisions = [];
  const startedIds = [];
  const seenCalls = [];
  const elements = new Map();
  let modal = modalOpen;
  let shouldThrow = throwOnInvoke;
  const el = (id) => {
    if (!elements.has(id)) {
      elements.set(id, { hidden: true, focus() {} });
    }
    return elements.get(id);
  };

  const windowObj = {
    addEventListener(type, fn) {
      listeners[type].add(fn);
    },
    removeEventListener(type, fn) {
      listeners[type].delete(fn);
    },
    setInterval(fn, ms) {
      const id = nextTimerId++;
      activeTimers.add({ id, fn, ms });
      return id;
    },
    clearInterval(id) {
      for (const entry of activeTimers) {
        if (entry.id === id) activeTimers.delete(entry);
      }
    },
  };

  const context = vm.createContext({
    Promise,
    window: windowObj,
    document: { hidden: false },
    isPopout: false,
    projectsRead: true,
    TOURS: {
      board: [{ target: "board-columns", place: "bottom" }],
      tasks: [{ target: "tasks-list", place: "bottom" }],
      automations: [{ target: "automations-create", place: "bottom" }],
    },
    el,
    anySurfaceCovers: () => modal,
    tourTargetOf: (step) => (visibleTargets.has(step.target) ? { target: step.target } : null),
    markFirstRunSeen: (kind, id) => {
      seenCalls.push({ kind, id });
      return Promise.resolve();
    },
    paintTour() {
      if (context.__getActiveTour()) startedIds.push(context.__getActiveTour().id);
    },
    invoke: (cmd, payload) => {
      assert.equal(cmd, "tour_decision");
      if (shouldThrow) {
        shouldThrow = false;
        throw new Error("sync invoke failure");
      }
      return new Promise((resolve, reject) => {
        pendingDecisions.push({ payload, resolve, reject });
      });
    },
  });

  vm.runInContext(stateDecls, context);
  for (const fn of fns) vm.runInContext(fn, context);
  vm.runInContext(
    `
    function __getActiveTour() { return activeTour; }
    function __setTourSpent(v) { tourSpent = v; }
    function __setActiveTour(v) { activeTour = v; }
    `,
    context,
  );

  return {
    context,
    listeners,
    activeTimers,
    pendingDecisions,
    startedIds,
    seenCalls,
    visibleTargets,
    setModal(v) { modal = v; },
  };
}

test("watchTour tears down previous listeners and timer before registering new ones", () => {
  const { context, listeners, activeTimers } = makeContext();

  context.watchTour();
  assert.equal(listeners.resize.size, 1);
  assert.equal(listeners.scroll.size, 1);
  assert.equal(activeTimers.size, 1);

  context.watchTour();
  assert.equal(listeners.resize.size, 1, "second watchTour must not leak resize listener");
  assert.equal(listeners.scroll.size, 1, "second watchTour must not leak scroll listener");
  assert.equal(activeTimers.size, 1, "second watchTour must not leak remeasure interval");

  context.closeTour();
  assert.equal(listeners.resize.size, 0);
  assert.equal(listeners.scroll.size, 0);
  assert.equal(activeTimers.size, 0);
});

test("concurrent askForTour calls for the same screen issue only one IPC and open once", async () => {
  const { context, pendingDecisions, startedIds, seenCalls } = makeContext();

  const p1 = context.askForTour("board");
  const p2 = context.askForTour("board");

  assert.equal(pendingDecisions.length, 1, "in-flight askForTour must suppress duplicate IPC");

  pendingDecisions[0].resolve(null);
  await Promise.all([p1, p2]);
  await Promise.resolve();

  assert.equal(pendingDecisions.length, 1, "same screen pending id must not replay");
  assert.deepEqual(startedIds, ["board"]);
  assert.equal(seenCalls.length, 1);
});

test("switching screens while askForTour is in flight preserves the newer screen request and rechecks visibility", async () => {
  const { context, pendingDecisions, startedIds, visibleTargets } = makeContext();

  // User opens board -> askForTour("board") is in flight.
  const p1 = context.askForTour("board");
  assert.equal(pendingDecisions.length, 1);
  assert.equal(pendingDecisions[0].payload.ask.id, "board");

  // User switches to tasks before board decision returns; board target is no longer visible.
  visibleTargets.delete("board-columns");
  const p2 = context.askForTour("tasks");
  assert.equal(pendingDecisions.length, 1, "tasks request queues behind in-flight board IPC");

  // Even if board is allowed, its anchor is gone so it must not open or burn tourSpent;
  // finally must then dispatch the queued tasks request.
  pendingDecisions[0].resolve(null);
  await Promise.all([p1, p2]);
  await Promise.resolve();

  assert.deepEqual(startedIds, [], "board tour must not open once its target left the screen");
  assert.equal(pendingDecisions.length, 2, "queued tasks tour request must run after board settles");
  assert.equal(pendingDecisions[1].payload.ask.id, "tasks");

  pendingDecisions[1].resolve(null);
  await Promise.resolve();
  await Promise.resolve();
  assert.deepEqual(startedIds, ["tasks"], "tasks tour opens once its own decision resolves");
});

test("askForTour recovers from synchronous throw and async rejection without wedging tourAsking", async () => {
  const { context, pendingDecisions, startedIds } = makeContext({ throwOnInvoke: true });

  // Sync throw inside invoke must not leave tourAsking stuck true.
  await context.askForTour("board");
  assert.equal(pendingDecisions.length, 0);

  // Subsequent call works and rejects asynchronously -> still resets guard.
  const p2 = context.askForTour("board");
  assert.equal(pendingDecisions.length, 1);
  pendingDecisions[0].reject(new Error("ipc down"));
  await p2;

  // Next call after async rejection still runs cleanly.
  const p3 = context.askForTour("tasks");
  assert.equal(pendingDecisions.length, 2);
  pendingDecisions[1].resolve(null);
  await p3;
  assert.deepEqual(startedIds, ["tasks"]);
});

test("askForTour skips opening if a modal opened while IPC was in flight", async () => {
  const { context, pendingDecisions, startedIds, setModal } = makeContext();

  const p1 = context.askForTour("board");
  setModal(true);
  pendingDecisions[0].resolve(null);
  await p1;

  assert.deepEqual(startedIds, [], "tour must not open over a modal that appeared during IPC");
});

test("opening automations overlay blocks stale tasks tour behind it and dispatches queued automations tour", async () => {
  const visibleTargets = new Set(["tasks-list", "automations-create"]);
  const { context, pendingDecisions, startedIds } = makeContext({ visibleTargets });
  // Underlying tasks anchor remains measurable even while auto-view covers it.
  context.el("auto-view").hidden = true;
  context.el("space-view").hidden = true;

  const pTasks = context.askForTour("tasks");
  assert.equal(pendingDecisions.length, 1);
  assert.equal(pendingDecisions[0].payload.ask.id, "tasks");

  // User opens Automations overlay before tasks decision returns.
  context.el("auto-view").hidden = false;
  const pAuto = context.askForTour("automations");

  pendingDecisions[0].resolve(null);
  await Promise.all([pTasks, pAuto]);
  await Promise.resolve();

  assert.deepEqual(
    startedIds,
    [],
    "stale tasks decision must not consume session tour while auto-view covers it",
  );
  assert.equal(pendingDecisions.length, 2, "queued automations tour must dispatch next");
  assert.equal(pendingDecisions[1].payload.ask.id, "automations");
  assert.equal(pendingDecisions[1].payload.ask.hasTarget, true);

  pendingDecisions[1].resolve(null);
  await Promise.resolve();
  await Promise.resolve();
  assert.deepEqual(startedIds, ["automations"]);
});

test("setAutoOpen reveals autoView before calling askForTour('automations')", () => {
  const fn = settingsSrc.match(/^function setAutoOpen\(on\) \{.*?^\}/ms)?.[0];
  assert.ok(fn, "setAutoOpen must exist in ui/shell-settings.js");
  const revealIdx = fn.indexOf("autoView.hidden = !on;");
  const askIdx = fn.indexOf('askForTour("automations")');
  assert.ok(revealIdx >= 0 && askIdx > revealIdx, "autoView.hidden = !on must run before askForTour('automations')");
});
