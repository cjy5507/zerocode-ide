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

const fns = ["watchTour", "startTour", "closeTour", "askForTour"].map((name) =>
  extractFn(shellSrc, name),
);
const stateDecls = shellSrc.match(/^let activeTour = null;.*?^let tourWatch = \[\];(?:\nlet tourAsking = false;)?/ms)?.[0];
assert.ok(stateDecls, "tour state declarations must exist in ui/shell.js");

function makeContext() {
  const listeners = { resize: new Set(), scroll: new Set() };
  const activeTimers = new Set();
  let nextTimerId = 1;
  const pendingDecisions = [];
  const startedIds = [];
  const seenCalls = [];
  const elements = new Map();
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
    },
    el,
    anySurfaceCovers: () => false,
    tourTargetOf: () => ({}),
    markFirstRunSeen: (kind, id) => {
      seenCalls.push({ kind, id });
      return Promise.resolve();
    },
    paintTour() {
      if (context.__getActiveTour()) startedIds.push(context.__getActiveTour().id);
    },
    invoke: (cmd, payload) => {
      assert.equal(cmd, "tour_decision");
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

  return { context, listeners, activeTimers, pendingDecisions, startedIds, seenCalls };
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

test("concurrent askForTour calls issue only one tour_decision IPC and open the tour once", async () => {
  const { context, pendingDecisions, startedIds, seenCalls } = makeContext();

  const p1 = context.askForTour("board");
  const p2 = context.askForTour("board");

  assert.equal(pendingDecisions.length, 1, "in-flight askForTour must suppress duplicate IPC");

  pendingDecisions[0].resolve(null);
  await Promise.all([p1, p2]);

  assert.deepEqual(startedIds, ["board"]);
  assert.equal(seenCalls.length, 1);
});

test("askForTour does not open a tour if tourSpent or activeTour became true while IPC was in flight", async () => {
  const { context, pendingDecisions, startedIds } = makeContext();

  const p1 = context.askForTour("board");
  assert.equal(pendingDecisions.length, 1);

  // Another path spent the session tour while the IPC was pending.
  context.__setTourSpent(true);
  pendingDecisions[0].resolve(null);
  await p1;

  assert.deepEqual(startedIds, [], "stale IPC resolution must not open a tour after tourSpent");

  // Guard resets after settlement so a later call can ask again.
  context.__setTourSpent(false);
  const p2 = context.askForTour("tasks");
  assert.equal(pendingDecisions.length, 2, "tourAsking resets after settlement");
  pendingDecisions[1].resolve("Seen");
  await p2;
  assert.deepEqual(startedIds, []);
});
