import { writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { createWindowServer, launchWindowBrowser, openWindowTestPage } from "./window-boot.mjs";
import { median, quantile, webkitType } from "./coordinator-desk-perf.mjs";

/* The sidebar holds its rows while the person scrolls it (t-63568).
 *
 * Reported 2026-10-18 17:3x on v1.1.76: 「한번에 안올라가고 내려갓다 버벅거림」 — a wheel scroll up the sidebar
 * went down first, then caught up. The list is virtualized (`ui/shell-workspace.js`): rows outside the viewport
 * ± 10 stand as two spacers per section, and a row's height is known only once it is built.
 *
 * The scene is synthetic: two repositories, /sa with 200 workspaces and /sb with 40, each workspace with one or
 * two agent panes (`tabs`, `paneAgents`, `hook:agent`), working and resting in turn, so the rows stand at several
 * heights. No coordinator sits, so the sidebar draws the branch list. The viewport is 1280 × 900 px.
 *
 * Three probes in the page: a spy on the scroller's scrollTop setter, scrollTo and scrollBy (every write, with the
 * value before and after); the time of every wheel and scroll event; and, after every painted frame, the scroll
 * and the top of every fully visible row.
 *
 *   residual   for a row fully visible in two frames in a row: its move plus the person's scroll — the scroll's
 *              change less what the window wrote. 0 px means the row moved only by the person's scroll. A pair
 *              that ends with the scroll at 0 counts apart (atTop): the list may settle there.
 *   home       where the first section and row 0 stand at rest with the scroll at 0, read once per page before any
 *              scroll. At the top, a list above its home stops short of row 0 (short); one below it leaves a gap.
 *   step       one wheel tick of −100 px moves the first fully visible row down by 100 px.
 *   mid-scroll write   a write by the window within 100 ms after a wheel or scroll event the page saw before it (in
 *                      the page's own order: WebKit's clock gives whole ms). A scroll event fired inside a write of
 *                      the window is the window's own and does not count.
 *   overlap    how far the cleanup entry's box runs into the list's, while it shows.
 *
 *   ① a cold first pass up from the bottom: 12 ticks one at a time, then a burst of 30 ticks 40 ms apart;
 *   ② the same over the rows ① measured, with a second agent joining the row on the top edge mid-burst — while
 *      the window counts the person as scrolling, and with no write from the growth until its frame is painted;
 *   ③ a cold list: one burst from row 150 that keeps ticking past the top stands row 0 while it still ticks,
 *      and a burst that ends exactly at the top, as a fling ends — how far the list stopped short or left a
 *      gap there, and for how long. Each arrival at the top may move the rows beyond the scroll once (the list
 *      settling there), and from then on the list stands at its home;
 *   ④ a burst down to the end: the last row stands, the scroll is at its end and the bottom spacer is 0 px;
 *   ⑤ at rest every spacer equals the heights of the rows it stands for;
 *   ⑥ folding and unfolding the section under the hand keeps its header where it was;
 *   ⑦ scrollSidebarToPath stands a row the window had not built;
 *   ⑧ the window stays a window, and a row that stays in it keeps its node;
 *   ⑨ mid-burst, after a row above the viewport grew, the cleanup entry appears and hides again: it never runs
 *      into the list, in any frame;
 *   ⑩ a cold list reveals its active workspace, a row never built below rows never measured: the row stands
 *      built, fully visible and focused;
 *   ⑪ over every render of every page: no geometry read between the first section's window and the measure of the
 *      rows comes after a change to the list — such a read makes the engine style and lay out the list again, once
 *      more per section, inside the frame (t-73874);
 *   ⑫ the header under the pointer holds while what stands above it changes;
 *   ⑬ a list only a little taller than its view keeps its scroll when a card's agent rows are drawn again;
 *   ⑮ the branch rows in view hold while the conversation list over the scroller grows and shrinks;
 *   and, with no browser, two traces that show the mid-scroll classifier reads the page's order, not the clock.
 *
 *   node ui/tests/sidebar-scroll.mjs [--engine webkit] [--json <file>]   alone, with the frame trace
 */

const SA = 200;
const SB = 40;
// One wheel tick, and a burst's ticks this far apart — roughly a trackpad's momentum.
const STEP = 100;
const TICK_MS = 40;
// Longer than the window's own rest (150 ms) and the frame after it.
const REST_MS = 400;
// A write this soon after a wheel or scroll event lands inside the person's scroll.
const WRITE_WINDOW_MS = 100;
const ROW0 = "/sa/wt-000";
const LAST_ROW = `/sb/wt-${String(SB - 1).padStart(3, "0")}`;

const round = (value) => (value === null || value === undefined ? value : Math.round(value * 10) / 10);

// `active`: the workspace the catalog says is active, as the backend says it — a refresh sets the window's own.
async function standScrollScene(page, { active = null } = {}) {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForFunction(() => projectsRead);
  await page.evaluate(async ({ sa, sb, active }) => {
    const tell = (name, payload) => {
      for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
    };
    const flock = (name, count) => Array.from({ length: count }, (_, at) => ({
      path: `/${name}/wt-${String(at).padStart(3, "0")}`,
      branch: at === 0 ? "main" : `f/${name}-${at}`,
      is_main: at === 0,
      active: `/${name}/wt-${String(at).padStart(3, "0")}` === active,
      is_folder: false,
    }));
    window.__ANSWER__.project_catalog = () => [
      { name: "sa", path: "/sa", worktrees: flock("sa", sa) },
      { name: "sb", path: "/sb", worktrees: flock("sb", sb) },
    ];
    window.__ANSWER__.coordinator_seats = () => [];
    sidebarGroupBy = "repo";
    sidebarSortBy = "default";
    sidebarProjectOrder = "default";
    let term = 7000;
    // A pane that has spoken: its agent row stands under the workspace's row.
    window.__ADD_AGENT__ = (path, state) => {
      term += 1;
      tabs.push({ kind: "term", worktree: path, id: `tab-${term}`, layout: { type: "leaf", term } });
      paneAgents.set(term, "claude");
      tell("hook:agent", { term, state, agent: "claude", session: `s-${term}`, model: "claude-opus-5" });
    };
    for (const [name, count] of [["sa", sa], ["sb", sb]]) {
      for (let at = 0; at < count; at += 1) {
        const path = `/${name}/wt-${String(at).padStart(3, "0")}`;
        window.__ADD_AGENT__(path, at % 2 === 0 ? "working" : "done");
        if (at % 3 === 0) window.__ADD_AGENT__(path, at % 2 === 0 ? "done" : "working");
      }
    }
    setEveryProjectClosed(false);
    await refreshWorktrees();
    for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
  }, { sa: SA, sb: SB, active });
  await page.waitForTimeout(REST_MS);
}

async function installScrollProbes(page) {
  await page.evaluate((row0) => {
    const scroller = document.getElementById("sidebar-scroll");
    const own = Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop");
    const read = () => own.get.call(scroller);
    const probe = {
      writes: [], events: [], frames: [], renders: [], forced: [], recording: false, setup: false, writing: false, seq: 0,
      read,
    };
    window.__PROBE__ = probe;
    const wrote = (before, via) => {
      if (!probe.setup) probe.writes.push({ at: performance.now(), seq: (probe.seq += 1), before, after: read(), via });
    };
    // A read of the list's geometry after the window changed the list makes the engine style and lay it out again,
    // inside the render (t-73874). A change is what a MutationObserver on the scroller sees — an attribute set to the
    // value it had is none — and the reads are getBoundingClientRect and the scroller's scrollTop. `phase` is the
    // render being timed; its window phase runs from the first section's window to the measure of the rows.
    const changes = new MutationObserver(() => {});
    changes.observe(scroller, { subtree: true, childList: true, characterData: true, attributes: true, attributeOldValue: true });
    const changed = () =>
      changes.takeRecords().some((one) => one.type !== "attributes" || one.target.getAttribute(one.attributeName) !== one.oldValue);
    let phase = null;
    const looked = () => {
      if (changed() && phase.windows) phase.forced += 1;
    };
    const box = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function boxed() {
      if (phase) looked();
      return box.call(this);
    };
    for (const [name, windows] of [["renderSidebarWindow", true], ["measureSidebarRows", false]]) {
      const held = window[name];
      window[name] = function phased(...args) {
        if (phase) phase.windows = windows;
        return held.apply(this, args);
      };
    }
    Object.defineProperty(scroller, "scrollTop", {
      configurable: true,
      get() {
        if (phase) looked();
        return own.get.call(this);
      },
      set(value) {
        probe.writing = true;
        let before;
        try {
          before = own.get.call(this);
          own.set.call(this, value);
        } finally {
          probe.writing = false;
        }
        wrote(before, "scrollTop");
      },
    });
    for (const via of ["scrollTo", "scrollBy"]) {
      const held = scroller[via];
      scroller[via] = function spied(...args) {
        probe.writing = true;
        let before;
        try {
          before = read();
          held.apply(this, args);
        } finally {
          probe.writing = false;
        }
        wrote(before, via);
      };
    }
    // Moves the test makes in the person's place: they are not the window's writes.
    probe.place = (value) => {
      probe.setup = true;
      try {
        scroller.scrollTop = value;
      } finally {
        probe.setup = false;
      }
    };
    probe.reach = (path) => {
      probe.setup = true;
      try {
        scrollSidebarToPath(path);
      } finally {
        probe.setup = false;
      }
    };
    // A scroll event fired while the window writes is the window's, not the person's scroll. WebKit fires it after
    // the write instead, at its next rendering update — often in the same whole ms its clock gives the write — so
    // every write and event also takes its place in the page's own order (seq).
    for (const type of ["wheel", "scroll"]) {
      const note = () => probe.events.push({ type, at: performance.now(), seq: (probe.seq += 1), own: probe.writing });
      scroller.addEventListener(type, note, { capture: true, passive: true });
    }
    const render = window.renderSidebarWindows;
    window.renderSidebarWindows = function timedRender(...args) {
      const outer = phase;
      // What changed before the render is not the render's own change.
      changed();
      phase = { windows: false, forced: 0 };
      const started = performance.now();
      try {
        return render.apply(this, args);
      } finally {
        probe.renders.push(performance.now() - started);
        probe.forced.push(phase.forced);
        phase = outer;
      }
    };
    // The home: where the first section and row 0 stand now, at rest with the scroll at 0, in scroll coordinates.
    const section = () => document.querySelector("#worktrees > .proj");
    const zero = () => document.querySelector(`#worktrees [data-row-key="${CSS.escape(row0)}"]`);
    const was = scroller.getBoundingClientRect();
    probe.home = section() && zero()
      ? {
        section: section().getBoundingClientRect().top - was.top + read(),
        row0: zero().getBoundingClientRect().top - was.top + read(),
      }
      : null;
    // What a painted frame shows: the scroll, the top of every fully visible row, the blank the spacers leave
    // inside the viewport, and the list against its home — the first section's offset (shift: + lower, − higher),
    // row 0's offset inside its section (inner; null while row 0 is not built), and the blank a list below its
    // home leaves in view above it (lead) — and the cleanup entry's overlap with the list.
    probe.sample = () => {
      const bounds = scroller.getBoundingClientRect();
      const scroll = read();
      const rows = {};
      let first = null;
      for (const node of document.querySelectorAll("#worktrees .wt-node[data-row-key]")) {
        const box = node.getBoundingClientRect();
        if (box.top < bounds.top - 0.5 || box.bottom > bounds.bottom + 0.5) continue;
        rows[node.dataset.rowKey] = box.top;
        first ??= node.dataset.rowKey;
      }
      let blank = 0;
      for (const pad of document.querySelectorAll("#worktrees .wt-window-pad")) {
        const box = pad.getBoundingClientRect();
        blank += Math.max(0, Math.min(box.bottom, bounds.bottom) - Math.max(box.top, bounds.top));
      }
      const head = section();
      const headTop = head ? head.getBoundingClientRect().top : null;
      const shift = head && probe.home ? headTop - (bounds.top + probe.home.section - scroll) : null;
      const row0Top = zero()?.getBoundingClientRect().top ?? null;
      const inner = row0Top !== null && shift !== null
        ? row0Top - (bounds.top + probe.home.row0 - scroll) - shift
        : null;
      const lead = shift !== null && shift > 0
        ? Math.max(0, Math.min(headTop, bounds.bottom) - Math.max(headTop - shift, bounds.top))
        : 0;
      const headPad = head?.querySelector(".worktree-list > .wt-window-pad") ?? null;
      const entry = document.getElementById("wsclean-entry");
      const overlap = entry.hidden
        ? 0
        : Math.max(0, entry.getBoundingClientRect().bottom - document.getElementById("worktrees").getBoundingClientRect().top);
      return {
        at: performance.now(),
        top: scroll,
        // The window's debt (the lead's negative margin) and the furthest the scroll can go, for `rowsHeld`.
        debt: typeof sidebarDebt === "number" ? sidebarDebt : 0,
        max: scroller.scrollHeight - scroller.clientHeight,
        rows,
        first,
        blank,
        shift,
        inner,
        lead,
        headPad: headPad ? headPad.getBoundingClientRect().height : null,
        entry: !entry.hidden,
        overlap,
      };
    };
    // Read after the frame is painted: a task queued from the frame's own callback runs after its paint.
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      if (probe.recording) probe.frames.push(probe.sample());
    };
    const tick = () => {
      if (!probe.recording) return;
      channel.port2.postMessage(0);
      requestAnimationFrame(tick);
    };
    probe.start = () => {
      probe.recording = true;
      requestAnimationFrame(tick);
    };
    probe.stop = () => {
      probe.recording = false;
    };
  }, ROW0);
}

async function overScroller(page) {
  const point = await page.evaluate(() => {
    const box = document.getElementById("sidebar-scroll").getBoundingClientRect();
    return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
  });
  await page.mouse.move(point.x, point.y);
}

const clock = (page) => page.evaluate(() => performance.now());

// The first fully visible row: its key and top, and the scroll it was read at.
const firstShown = (page) => page.evaluate(() => {
  const frame = window.__PROBE__.sample();
  return frame.first === null ? null : { key: frame.first, top: frame.rows[frame.first], scroll: frame.top };
});

// Frames until the scroll leaves `from` (at most 20), then until it holds for three frames in a row.
const calm = (page, from = null) => page.evaluate((from) => new Promise((done) => {
  const probe = window.__PROBE__;
  let frames = 0;
  let still = 0;
  let last = probe.read();
  let moved = from === null || last !== from;
  const look = () => {
    frames += 1;
    const now = probe.read();
    moved ||= now !== from;
    still = now === last ? still + 1 : 0;
    last = now;
    if ((still >= 3 && (moved || frames >= 20)) || frames >= 240) done(now);
    else requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
}), from);

// Wheel ticks up, one at a time, each read as the move of the row that was first fully visible before it.
async function stepUp(page, count) {
  const steps = [];
  for (let at = 0; at < count; at += 1) {
    const before = await firstShown(page);
    await page.mouse.wheel(0, -STEP);
    const after = await calm(page, before.scroll);
    const top = await page.evaluate((key) => {
      const node = document.querySelector(`#worktrees [data-row-key="${CSS.escape(key)}"]`);
      return node ? node.getBoundingClientRect().top : null;
    }, before.key);
    steps.push({
      key: before.key,
      moved: top === null ? null : round(top - before.top),
      scrolled: round(before.scroll - after),
      clamped: after <= 0.5,
    });
  }
  return steps;
}

// Wheel ticks TICK_MS apart; each of `during` runs once, after the tick its `after` names, given the scroll from
// before that tick.
async function burst(page, count, { dy = -STEP, during = [] } = {}) {
  const runs = [during].flat();
  for (let at = 0; at < count; at += 1) {
    const due = runs.filter((one) => one.after === at);
    const from = due.length ? await page.evaluate(() => window.__PROBE__.read()) : null;
    await page.mouse.wheel(0, dy);
    for (const one of due) await one.run(from);
    await page.waitForTimeout(TICK_MS);
  }
}

// Mid-burst, once the tick's scroll has landed and been painted: a second agent joins the row on the top edge. The
// growth is read in the frame that paints it — the row's height before and after, its top against the scroller's
// (− above), the ms since the last wheel event, whether the window counts the person as scrolling (null where the
// window keeps no such count), and the window's writes (px each) from the growth until that frame is painted. No
// wheel comes until it returns, so the row stays on the edge until it grows.
const growOnEdge = (page, from) => page.evaluate((from) => new Promise((done) => {
  const probe = window.__PROBE__;
  const bounds = document.getElementById("sidebar-scroll").getBoundingClientRect();
  const tenth = (value) => Math.round(value * 10) / 10;
  // A task queued from a frame's callback runs after that frame is painted.
  const afterPaint = (then) => {
    const channel = new MessageChannel();
    channel.port1.onmessage = then;
    channel.port2.postMessage(0);
  };
  let frames = 0;
  const pick = () => {
    frames += 1;
    if (probe.read() === from && frames < 20) {
      requestAnimationFrame(() => afterPaint(pick));
      return;
    }
    const node = [...document.querySelectorAll("#worktrees .wt-node[data-row-key]")].find((one) => {
      const box = one.getBoundingClientRect();
      return box.top < bounds.top && box.bottom > bounds.top;
    });
    if (!node) {
      done(null);
      return;
    }
    const before = node.getBoundingClientRect().height;
    const mark = probe.writes.length;
    window.__ADD_AGENT__(node.dataset.rowKey, "working");
    // The agent paint asked for this frame first, so its callback has run: the row has grown, and the window has
    // not seen it yet.
    requestAnimationFrame(() => {
      const at = performance.now();
      const box = node.getBoundingClientRect();
      const wheel = probe.events.filter((event) => event.type === "wheel").at(-1);
      const grown = {
        key: node.dataset.rowKey,
        before: tenth(before),
        grew: tenth(box.height),
        edge: tenth(box.top - bounds.top),
        sinceWheelMs: wheel ? tenth(at - wheel.at) : null,
        scrolling: typeof sidebarScrolling === "function" ? sidebarScrolling() : null,
      };
      afterPaint(() => {
        grown.writes = probe.writes.slice(mark).map((write) => tenth(write.after - write.before));
        done(grown);
      });
    });
  };
  requestAnimationFrame(() => afterPaint(pick));
}), from);

// A second agent joins the row the window holds nearest above the viewport: it grows above all that shows.
const growAbove = (page) => page.evaluate(() => {
  const bounds = document.getElementById("sidebar-scroll").getBoundingClientRect();
  const node = [...document.querySelectorAll("#worktrees .wt-node[data-row-key]")]
    .filter((one) => one.getBoundingClientRect().bottom < bounds.top)
    .at(-1);
  if (!node) return null;
  window.__ADD_AGENT__(node.dataset.rowKey, "working");
  return { key: node.dataset.rowKey, before: Math.round(node.getBoundingClientRect().height * 10) / 10 };
});

const showEntry = (page, shown) => page.evaluate((shown) => {
  document.getElementById("wsclean-entry").hidden = !shown;
}, shown);

// At rest every spacer stands for its rows: a measured row at its height, an unmeasured one at the height the
// window counts it at (`sidebarRowGuesses` where the window keeps one, else the estimate).
const spacersHold = (page) => page.evaluate(() => {
  const guesses = typeof sidebarRowGuesses === "undefined" ? null : sidebarRowGuesses;
  const counted = (path) => sidebarRowHeights.get(path) ?? guesses?.get(path) ?? SIDEBAR_ROW_ESTIMATE;
  return window.__ANSWER__.project_catalog().map((project) => {
    const list = document.querySelector(`#worktrees [data-project-path="${CSS.escape(project.path)}"] .worktree-list`);
    if (!list) return { project: project.path, missing: true };
    const paths = project.worktrees.map((one) => one.path);
    const built = [...list.querySelectorAll(":scope > .wt-node[data-row-key]")]
      .map((node) => paths.indexOf(node.dataset.rowKey));
    const sum = (from, to) => paths.slice(from, to).reduce((total, path) => total + counted(path), 0);
    const top = list.firstElementChild.getBoundingClientRect().height;
    const bottom = list.lastElementChild.getBoundingClientRect().height;
    const start = built.length ? built[0] : null;
    const end = built.length ? built.at(-1) + 1 : null;
    const off = built.length
      ? Math.max(Math.abs(top - sum(0, start)), Math.abs(bottom - sum(end, paths.length)))
      : Math.abs(top + bottom - sum(0, paths.length));
    return {
      project: project.path,
      start,
      end,
      top: Math.round(top),
      bottom: Math.round(bottom),
      off: Math.round(off * 10) / 10,
      whole: built.every((at, i) => at === start + i),
    };
  });
});

const spacersStand = (spacers) => spacers.every((one) => !one.missing && one.whole && one.off <= 1);

// The list at rest at its top: the scroll, the first section's top spacer, row 0, and the list against its home.
const topAtRest = (page) => page.evaluate((key) => {
  const frame = window.__PROBE__.sample();
  return { scroll: frame.top, headPad: frame.headPad, row0: key in frame.rows, shift: frame.shift, inner: frame.inner };
}, ROW0);

const atHome = (frame) =>
  frame.shift !== null && frame.inner !== null && Math.abs(frame.shift) <= 0.5 && Math.abs(frame.inner) <= 0.5;

// For every row fully visible in two frames in a row: its move plus the person's scroll. Frame pairs that end
// with the list at its top are kept apart — the motion there is the top settling.
function rowsHeld(taken, from, to) {
  const frames = taken.frames.filter((frame) => frame.at >= from && frame.at <= to);
  let worst = 0;
  let worstAt = null;
  let atTop = 0;
  let blank = 0;
  let lead = 0;
  let pairs = 0;
  for (let at = 1; at < frames.length; at += 1) {
    const was = frames[at - 1];
    const now = frames[at];
    const wrote = taken.writes
      .filter((write) => write.at > was.at && write.at <= now.at)
      .reduce((sum, write) => sum + (write.after - write.before), 0);
    // At the bottom the browser can cut a wheel tick short in the middle of a render, while the last rows are built
    // and the list is for a moment shorter than it ends: WebKit took a 100 px tick as 21 px. The window holds the rows
    // where the tick put them by taking the rest as debt (`oweSidebarDrift`), and the rows move the whole tick, as on
    // every other tick; at rest it pays the debt with one write, which moves nothing. That debt is the person's
    // scroll the browser cut, not a move of the rows: counted as one here, it read as a 79 px jump on WebKit only
    // (t-103178). Only one tick cut short (review t-103290 N6): a wheel came in this frame or the one before it, the
    // scroll stands at its end and did not go back, and the scroll and the debt together are exactly one tick —
    // however many wheels came, so a tick counted for one frame is not forgiven again in the next. The frame before
    // counts because WebKit's clock gives whole ms and the cut tick's wheel came 1-2 ms after the frame before: counted
    // only between the two frames, one WebKit run in seven missed the cut tick (a 79 px residual). Exactly, because the
    // cut tick's scroll and debt fill it to the pixel (21 px + 79 px): a bound of "no more than one tick" also forgave a
    // debt that left the tick short, and a jump of up to one row (44 px) could hide in that gap (review t-103588 M3).
    const before = frames[at - 2]?.at ?? was.at - WRITE_WINDOW_MS;
    const wheeled = taken.events
      .filter((event) => event.type === "wheel" && event.at > before && event.at <= now.at)
      .length;
    const rose = (now.debt ?? 0) - (was.debt ?? 0);
    const went = now.top - was.top;
    const cut = wrote === 0 && wheeled > 0 && rose > 0 && Math.abs(now.top - now.max) <= 0.5 &&
      went >= -0.5 && Math.abs(went + rose - STEP) <= 0.5
      ? rose
      : 0;
    const scrolled = now.top - was.top - wrote + cut;
    const top = now.top <= 0.5;
    for (const key of Object.keys(now.rows)) {
      if (!(key in was.rows)) continue;
      pairs += 1;
      const off = Math.abs(now.rows[key] - was.rows[key] + scrolled);
      if (top) {
        atTop = Math.max(atTop, off);
      } else if (off > worst) {
        worst = off;
        worstAt = { ms: Math.round(now.at - from), key, scroll: round(now.top) };
      }
    }
    blank = Math.max(blank, now.blank);
    lead = Math.max(lead, now.lead);
  }
  return {
    frames: frames.length,
    pairs,
    worst: round(worst),
    worstAt,
    atTop: round(atTop),
    blank: round(blank),
    lead: round(lead),
  };
}

function writesInScroll(taken, from, to) {
  const writes = taken.writes.filter((write) => write.at >= from && write.at <= to);
  const inside = writes.filter((write) =>
    taken.events.some((event) => !event.own && event.seq < write.seq && write.at - event.at < WRITE_WINDOW_MS));
  return {
    writes: writes.length,
    inside: inside.length,
    first: inside.slice(0, 3).map((write) => ({ ms: Math.round(write.at - from), by: round(write.after - write.before) })),
  };
}

// The list arriving at its top: when the scroll first stood at 0 and how the list stood against its home then, how
// long after that the list stood at its home (shortMs), and when row 0 first stood fully visible — against the
// last tick of the burst.
function topArrival(taken, from, to) {
  const frames = taken.frames.filter((frame) => frame.at >= from && frame.at <= to);
  const reached = frames.find((frame) => frame.top <= 0.5) ?? null;
  const settled = reached
    ? frames.find((frame) => frame.at >= reached.at && frame.top <= 0.5 && atHome(frame)) ?? null
    : null;
  const shown = frames.find((frame) => ROW0 in frame.rows) ?? null;
  const ticks = taken.events.filter((event) => event.type === "wheel" && event.at >= from && event.at <= to);
  return {
    reachedMs: reached ? Math.round(reached.at - from) : null,
    shift: round(reached?.shift ?? null),
    inner: round(reached?.inner ?? null),
    shortMs: reached && settled ? Math.round(settled.at - reached.at) : null,
    row0Ms: shown ? Math.round(shown.at - from) : null,
    lastTickMs: ticks.length ? Math.round(ticks.at(-1).at - from) : null,
  };
}

// With the scroll at 0: a list above its home, or row 0 not built, stops short of row 0; a list below its home,
// or row 0 below its place in its section, leaves a gap.
function topState(frame) {
  if (frame.top > 0.5 || frame.shift === null || atHome(frame)) return null;
  if (frame.inner === null || frame.shift < -0.5 || frame.inner < -0.5) return "short";
  return "gap";
}

// Every stretch of frames with the scroll at 0 and the list off its home — how long each lasted, up to the frame
// that ended it, and how far off it stood.
function topEpisodes(frames) {
  const episodes = [];
  let open = null;
  for (const frame of frames) {
    const kind = topState(frame);
    if (open) open.to = frame.at;
    if (open && open.kind !== kind) open = null;
    if (kind === null) continue;
    if (!open) {
      open = { kind, from: frame.at, to: frame.at, px: 0 };
      episodes.push(open);
    }
    open.px = Math.max(open.px, Math.abs(frame.shift), Math.abs(frame.inner ?? 0));
  }
  return episodes.map((one) => ({ kind: one.kind, ms: Math.round(one.to - one.from), px: round(one.px) }));
}

// The rows' move beyond the scroll from one frame to the next: the median over the rows fully visible in both, +
// down and − up (null with no row in both).
function rowsMove(taken, was, now) {
  const wrote = taken.writes
    .filter((write) => write.at > was.at && write.at <= now.at)
    .reduce((sum, write) => sum + (write.after - write.before), 0);
  const scrolled = now.top - was.top - wrote;
  return median(Object.keys(now.rows).filter((key) => key in was.rows).map((key) => now.rows[key] - was.rows[key] + scrolled));
}

// Every arrival at the top — the scroll reaching 0 from above — with the moves the rows made beyond the scroll in
// the frames that end there (one at most: a drop, +, while the person scrolls up, or a credit closing, −), and
// whether the list stood at its home in every top frame from the last of them on.
function topArrivals(taken, from, to) {
  const frames = taken.frames.filter((frame) => frame.at >= from && frame.at <= to);
  const arrivals = [];
  let open = null;
  for (let at = 1; at < frames.length; at += 1) {
    const now = frames[at];
    if (now.top > 0.5) {
      open = null;
      continue;
    }
    if (!open) {
      open = { ms: Math.round(now.at - from), moves: [], home: true };
      arrivals.push(open);
    }
    const move = rowsMove(taken, frames[at - 1], now);
    if (move !== null && Math.abs(move) > 1) {
      open.moves.push(round(move));
      open.home = true;
    }
    if (!atHome(now)) open.home = false;
  }
  return arrivals;
}

const arrivalHolds = (arrival) => arrival.moves.length <= 1 && arrival.home;

const renderNumbers = (renders) => ({
  calls: renders.length,
  p50Ms: round(median(renders)),
  p95Ms: round(quantile(renders, 0.95)),
  maxMs: round(renders.length ? Math.max(...renders) : null),
});

const stepsHold = (steps) =>
  steps.every((step) => step.clamped || (step.moved !== null && Math.abs(step.moved - STEP) <= 1));

const stood = (held) => held.rows.worst <= 1 && held.writes.inside === 0;

// ②'s conditions, each printed: the four the other passes hold, and the growth as it must land — the row on the top
// edge grew while the window counted the person as scrolling, and the window wrote nothing until that frame was
// painted.
const secondHolds = (second) => ({
  steps: stepsHold(second.steps),
  rows: second.held.rows.worst <= 1,
  writes: second.held.writes.inside === 0,
  blank: second.held.rows.blank <= 1,
  grew: Boolean(second.grown) && second.grown.grew > second.grown.before,
  edge: Boolean(second.grown) && second.grown.edge < 0,
  scrolling: second.grown?.scrolling === true,
  quiet: Boolean(second.grown) && second.grown.writes.length === 0,
});

/* ⑧ A rebuild while only folded sections stand in the viewport (2026-11-06, the person: 「아래로 휠로 내려서 접혀있는
 * 프로젝트를 펼치려고 클릭하거나 … 위에 ai가 동작할때 갑자기 위로」). With no row's top inside the viewport the anchor
 * is the first section whose top is, and a rebuild replaces every section node — held by its node, the anchor was
 * gone after the rebuild and the folded header under the pointer slid by what the agent above added. Ten
 * repositories, the first open with seven workspaces and the nine others folded by hand; the scroll at its end; an
 * agent above adds two workspaces and the catalog is read again. */
async function foldedHeadersHold(browser, origin, faults) {
  const { page } = await openWindowTestPage(browser, origin, { faults, context: { viewport: { width: 1280, height: 700 } } });
  try {
    return await page.evaluate(async () => {
      const settle = () => new Promise((done) => setTimeout(done, 300));
      const names = ["zerocode", "work", "obsidian", "acme", "lotto", "regu", "newbcr", "y", "zeta", "omega"];
      let added = 0;
      const row = (name, i) => ({ path: `/projects/${name}/${i}`, branch: i ? `feature/${name}-${i}` : "main",
        base: i ? "main" : null, is_main: i === 0, is_folder: false, active: name === "zerocode" && i === 0,
        ownership: "zerocode-managed", external_hidden: false, last_activity_ms: Date.now() - i * 60_000, host: null });
      window.__ANSWER__.project_catalog = () => names.map((name, at) => ({ name, path: `/projects/${name}`,
        worktrees: Array.from({ length: at === 0 ? 7 + added : 3 }, (_, i) => row(name, i)) }));
      activeProjectPath = "/projects/zerocode";
      await refreshWorktrees();
      for (const name of names.slice(1)) {
        closedProjects.add(`/projects/${name}`);
        handFoldedProjects.add(`/projects/${name}`);
      }
      await refreshWorktrees();
      await settle();
      const scroller = el("sidebar-scroll");
      scroller.scrollTop = scroller.scrollHeight;
      await settle();
      const header = () => worktreeList.querySelector('.proj[data-project-path="/projects/omega"]');
      const view = scroller.getBoundingClientRect();
      const rowsInView = [...scroller.querySelectorAll(".wt-row")]
        .filter((one) => { const box = one.getBoundingClientRect(); return box.top >= view.top && box.top < view.bottom; }).length;
      const before = header().getBoundingClientRect().top;
      added = 2;
      await refreshWorktrees();
      await settle();
      return { rowsInView, moved: Math.round(header().getBoundingClientRect().top - before) };
    });
  } finally {
    await page.close();
  }
}

/* ⑫ The header under the pointer holds while what stands above it changes (2026-11-09, the person: 「휠 아래로 내리고
 * 그 위에 프로젝트를 클릭하려고 하면 프로젝트 위치가 바뀌어서 자꾸 다른 걸 클릭」·「휠 위치 네비바의 위치가 고정이 안
 * 됨」). The list held only the first row in view, so a row between the top of the view and the pointer that grew (an
 * agent line standing up) or a repository the rebuild put in there slid the header being aimed at. Twelve repositories
 * open with three workspaces each; the scroll a third of the way down; the pointer parked on a header below the middle;
 * a row above it in view grows by 48 px, then a repository is added right above it and the catalog is read again. */
async function pointerHeaderHolds(browser, origin, faults) {
  const { page } = await openWindowTestPage(browser, origin, { faults, context: { viewport: { width: 1280, height: 700 } } });
  try {
    const target = await page.evaluate(async () => {
      const settle = () => new Promise((done) => setTimeout(done, 300));
      window.__HELD_NAMES__ = Array.from({ length: 12 }, (_, at) => `repo${String(at).padStart(2, "0")}`);
      const row = (name, i) => ({ path: `/projects/${name}/${i}`, branch: i ? `feature/${name}-${i}` : "main",
        base: i ? "main" : null, is_main: i === 0, is_folder: false, active: name === "repo00" && i === 0,
        ownership: "zerocode-managed", external_hidden: false, last_activity_ms: Date.now() - i * 60_000, host: null });
      window.__ANSWER__.project_catalog = () => window.__HELD_NAMES__.map((name) => ({ name, path: `/projects/${name}`,
        worktrees: Array.from({ length: 3 }, (_, i) => row(name, i)) }));
      activeProjectPath = "/projects/repo00";
      await refreshWorktrees();
      await settle();
      const scroller = el("sidebar-scroll");
      scroller.scrollTop = Math.round(scroller.scrollHeight / 3);
      await settle();
      const view = scroller.getBoundingClientRect();
      const below = view.top + view.height / 2;
      const header = [...worktreeList.querySelectorAll(".proj[data-project-path]")]
        .map((node) => ({ path: node.dataset.projectPath, box: node.querySelector(".proj-row").getBoundingClientRect() }))
        .find(({ box }) => box.top >= below && box.bottom <= view.bottom);
      return { path: header.path, x: header.box.left + header.box.width / 2, y: header.box.top + header.box.height / 2 };
    });
    await page.mouse.move(target.x, target.y);
    return await page.evaluate(async (target) => {
      const settle = () => new Promise((done) => setTimeout(done, 300));
      const scroller = el("sidebar-scroll");
      const view = scroller.getBoundingClientRect();
      const headerTop = () => worktreeList.querySelector(`.proj[data-project-path="${target.path}"] .proj-row`)
        .getBoundingClientRect().top;
      const under = () => document.elementFromPoint(target.x, target.y)?.closest(".proj")?.dataset.projectPath ?? null;
      const before = headerTop();
      // A row in view above the pointer grows, as an agent line standing up in its card does.
      const above = [...worktreeList.querySelectorAll("[data-row-key]")]
        .filter((node) => { const box = node.getBoundingClientRect(); return box.top >= view.top && box.bottom <= target.y; })
        .pop();
      above.style.minHeight = `${above.getBoundingClientRect().height + 48}px`;
      await settle();
      const grown = Math.round(headerTop() - before);
      // The rebuild puts a repository right above the one aimed at.
      const at = window.__HELD_NAMES__.indexOf(target.path.split("/").pop());
      window.__HELD_NAMES__.splice(at, 0, `${window.__HELD_NAMES__[at]}-before`);
      await refreshWorktrees();
      await settle();
      return { grownRow: Boolean(above), grown, rebuilt: Math.round(headerTop() - before), under: under(), path: target.path };
    }, target);
  } finally {
    await page.close();
  }
}

/* ⑬ A list only a little taller than its view keeps its scroll when a card's agent rows are drawn again (2026-11-09,
 * the person: 「네비바 아래이다가 자동으로 위로 조금 올라감」). WebKit lays out rows it has never laid out in two passes
 * and cut the scroll to the first, shorter one when a card's new rows went in and its old rows came out in the same
 * layout: a list ~100 px taller than its view, 52 px down, went to 0 — the card's head popping out from under its
 * project's sticky header — and the rows' height came back without the scroll. Chromium lays the rows out in one pass,
 * so here a card's rows put in by `replaceChildren` are laid out with the old ones already gone, as WebKit's first pass
 * saw them; on WebKit (`--engine webkit`) the engine does it itself. Four repositories, the first one's main card
 * holding five agents, a different repository's checkout active; the view cut to 100 px less than the list; the card's
 * head row hidden under the header; the person presses an agent row in that card. */
/* ⑭ A row the scroll builds wears its rings where every other ring stands from the frame that first shows it (review
 * t-103290 N8). A CSS animation starts at its node's birth, so a ring on a row built mid-scroll would turn from the top
 * for a frame until it said it started. The scene's rows hold agents at work; the scroll jumps to the middle of the
 * list, where nothing has been built, and the window's own render runs at once — the rings of every row it built
 * are read before any frame, when an unpinned ring has no start time yet. */
async function scrollBuiltRingsHold(browser, origin, faults) {
  const { page } = await openWindowTestPage(browser, origin, { faults });
  try {
    await standScrollScene(page);
    return await page.evaluate(() => {
      const TURNS = new Set(["wt-activity-turn", "wt-agent-spin"]);
      const scroller = el("sidebar-scroll");
      const standing = new Set(worktreeList.querySelectorAll(".wt-node"));
      scroller.scrollTop = Math.round(scroller.scrollHeight / 2);
      renderSidebarWindows();
      const built = [...worktreeList.querySelectorAll(".wt-node")].filter((node) => !standing.has(node));
      const rings = built.flatMap((node) => node.getAnimations({ subtree: true })
        .filter((one) => TURNS.has(one.animationName)).map((one) => one.startTime));
      return { built: built.length, rings: rings.length, unpinned: rings.filter((at) => at !== 0).length,
        sample: rings.slice(0, 4) };
    });
  } finally {
    await page.close();
  }
}

async function agentRowsRedrawHoldAShortList(browser, origin, faults, engine) {
  const { page } = await openWindowTestPage(browser, origin, { faults, context: { viewport: { width: 1280, height: 700 } } });
  try {
    await page.waitForFunction(() => projectsRead);
    const target = await page.evaluate(async (emulate) => {
      const settle = () => new Promise((done) => setTimeout(done, 400));
      const tell = (name, payload) => { for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload }); };
      const scroller = el("sidebar-scroll");
      if (emulate) {
        const replace = Element.prototype.replaceChildren;
        Element.prototype.replaceChildren = function (...nodes) {
          if (!this.classList?.contains("wt-agents")) return replace.apply(this, nodes);
          replace.call(this);
          void scroller.scrollHeight;
          return this.append(...nodes);
        };
      }
      window.__HELD_ACTIVE__ = "/projects/aa/0";
      const shape = [["zz", 3], ["work", 2], ["aa", 2], ["biz", 2]];
      const row = (name, i) => ({ path: `/projects/${name}/${i}`, branch: i ? `wt/${name}-${i}` : "main",
        base: i ? "main" : null, is_main: i === 0, is_folder: false, active: `/projects/${name}/${i}` === window.__HELD_ACTIVE__,
        ownership: "zerocode-managed", external_hidden: false, last_activity_ms: Date.now() - i * 60_000, host: null });
      window.__ANSWER__.project_catalog = () => shape.map(([name, count]) => ({ name, path: `/projects/${name}`,
        worktrees: Array.from({ length: count }, (_, i) => row(name, i)) }));
      window.__ANSWER__.set_active_worktree = ({ path }) => { window.__HELD_ACTIVE__ = path; return "main"; };
      window.__ANSWER__.coordinator_seats = () => [];
      sidebarGroupBy = "repo";
      let term = 7600;
      const add = (path, state) => {
        term += 1;
        tabs.push({ kind: "term", worktree: path, id: `tab-${term}`, layout: { type: "leaf", term } });
        paneAgents.set(term, "claude");
        tell("hook:agent", { term, state, agent: "claude", session: `s-${term}`, model: "claude-opus-5" });
      };
      for (const state of ["done", "working", "working", "working", "done"]) add("/projects/zz/0", state);
      for (const path of ["/projects/work/0", "/projects/aa/0", "/projects/aa/1", "/projects/biz/0"]) add(path, "working");
      activeProjectPath = "/projects/aa";
      activeWorktreePath = window.__HELD_ACTIVE__;
      setEveryProjectClosed(false);
      await refreshWorktrees();
      for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
      await settle();
      scroller.style.flex = "none";
      scroller.style.height = `${scroller.scrollHeight - 100}px`;
      await settle();
      const card = worktreeList.querySelector('[data-row-key="/projects/zz/0"]');
      const head = worktreeList.querySelector('.proj[data-project-path="/projects/zz"] > .proj-row');
      scroller.scrollTop += card.getBoundingClientRect().top - head.getBoundingClientRect().bottom + 52;
      await settle();
      const agent = [...card.querySelectorAll(".wt-agents .wt-agent")]
        .find((node) => node.getBoundingClientRect().top > head.getBoundingClientRect().bottom + 30);
      const box = agent.getBoundingClientRect();
      return { x: box.left + box.width / 2, y: box.top + box.height / 2, scrollTop: scroller.scrollTop,
        range: scroller.scrollHeight - scroller.clientHeight, cardTop: card.getBoundingClientRect().top };
    }, engine !== "webkit");
    await page.mouse.move(target.x, target.y);
    await page.waitForTimeout(200);
    await page.mouse.click(target.x, target.y);
    await page.waitForTimeout(1200);
    return await page.evaluate((target) => ({
      ...target,
      after: el("sidebar-scroll").scrollTop,
      moved: Math.round(worktreeList.querySelector('[data-row-key="/projects/zz/0"]').getBoundingClientRect().top - target.cardTop),
      went: activeWorktreePath,
    }), target);
  } finally {
    await page.close();
  }
}

/* ⑮ The branch list holds while the conversation list over its scroller grows and shrinks (2026-11-29, the person:
 * 「네비바 판이 리랜더링되면서 휠이 팅기는 현상이 다시 나타남」). The conversation list heads the column above the branch
 * list's scroller (`paintChatList`), so a row coming or going there moved the scroller's top and every branch row in view
 * with it — 43 px, on WebKit and Chromium alike: a coordinator's worker stands in 「작업 중」 until the ledger names it a
 * moment later, so each worker that started moved the list down and back. No check above stood the conversation list:
 * it shows where the settings say so, as the person's do. Six repositories of five workspaces, an agent in each — a
 * worker the ledger names — and the person's own two conversations; the list scrolled 600 px down by the wheel. With
 * the pointer over the list and then off the sidebar: a worker starts and the ledger names it 300 ms later; a
 * conversation of the person's own starts, at rest and while the window counts the person as scrolling; and it is
 * closed. The row the window holds is read in every painted frame, and so is the conversation list's height. */
async function conversationListHolds(browser, origin, faults) {
  const { page } = await openWindowTestPage(browser, origin, { faults, context: { viewport: { width: 1280, height: 800 } } });
  try {
    await page.waitForFunction(() => projectsRead);
    await page.evaluate(async () => {
      const tell = (name, payload) => {
        for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
      };
      const names = Array.from({ length: 6 }, (_, at) => `repo${at}`);
      const row = (name, i) => ({ path: `/c/${name}/${i}`, branch: i ? `wt/${name}-${i}` : "main", base: i ? "main" : null,
        is_main: i === 0, is_folder: false, active: name === "repo0" && i === 0, ownership: "zerocode-managed",
        external_hidden: false, last_activity_ms: Date.now() - i * 60_000, host: null });
      window.__ANSWER__.project_catalog = () => names.map((name) => ({ name, path: `/c/${name}`,
        worktrees: Array.from({ length: 5 }, (_, i) => row(name, i)) }));
      window.__ANSWER__.coordinator_seats = () => [];
      sidebarGroupBy = "repo";
      let term = 7800;
      window.__ADD_AGENT__ = (path, state) => {
        term += 1;
        tabs.push({ kind: "term", worktree: path, id: `tab-${term}`, layout: { type: "leaf", term } });
        paneAgents.set(term, "claude");
        tell("hook:agent", { term, state, agent: "claude", session: `s-${term}`, model: "claude-opus-5" });
        return term;
      };
      window.__STATE__ = (term, state) => tell("hook:agent", { term, state, agent: "claude", session: `s-${term}`, model: "claude-opus-5" });
      window.__CLOSE_AGENT__ = (gone) => {
        const at = tabs.findIndex((tab) => tab.layout?.term === gone);
        if (at >= 0) tabs.splice(at, 1);
        paneAgents.delete(gone);
        hookStates.delete(gone);
        scheduleAgentPaint(["cards", "tabs"]);
      };
      window.__ADD_AGENT__("/c/repo0/0", "working");
      window.__ADD_AGENT__("/c/repo0/0", "done");
      window.__LEDGER_ROWS__ = [];
      for (const name of names) {
        for (let i = 0; i < 5; i += 1) {
          const worker = window.__ADD_AGENT__(`/c/${name}/${i}`, i % 2 ? "done" : "working");
          window.__LEDGER_ROWS__.push({ term: worker, task: "작업", task_id: `t-${worker}` });
        }
      }
      window.__ANSWER__.ledger_agents = () => window.__LEDGER_ROWS__;
      await refreshPaneLedger();
      document.documentElement.dataset.chatList = "on";
      setEveryProjectClosed(false);
      await refreshWorktrees();
      paintChatList();
      for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
      const scroller = document.getElementById("sidebar-scroll");
      // Every write of the scroll, and whether the window counted the person as scrolling when it came.
      window.__WRITES__ = [];
      const own = Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop");
      Object.defineProperty(scroller, "scrollTop", {
        configurable: true,
        get() {
          return own.get.call(this);
        },
        set(value) {
          window.__WRITES__.push({ scrolling: sidebarScrolling() });
          own.set.call(this, value);
        },
      });
      // The row the window holds: the one under the pointer when it is over the list (or the first below it), else the
      // first whose top is in view — a branch row, or the team's when it stands.
      window.__HELD_ROW__ = (point, rows = "#worktrees [data-row-key]", name = "rowKey") => {
        const bounds = scroller.getBoundingClientRect();
        const line = point ? point.y : bounds.top;
        const node = [...document.querySelectorAll(rows)]
          .find((one) => { const box = one.getBoundingClientRect(); return box.bottom > line && box.top < bounds.bottom; });
        return node?.dataset[name] ?? null;
      };
      // One change, the held row's top and the conversation list's height read after every painted frame until the
      // window has rested — its rest (SIDEBAR_REST_MS) past the change, no scroll counted, no debt, three painted frames
      // in a row, or 3 s: the furthest the row stood from where it was, where it ended, how far the list moved, the most
      // the window owed (its debt, read in the same frames), how many times it wrote the scroll while it counted the
      // person as scrolling, and whether it never rested.
      window.__HOLDS__ = (key, change, row = (one) => `#worktrees [data-row-key="${CSS.escape(one)}"]`) => new Promise((done) => {
        const top = () => document.querySelector(row(key))?.getBoundingClientRect().top ?? null;
        const tall = () => document.getElementById("chat-list").getBoundingClientRect().height;
        const was = { top: top(), tall: tall(), scroll: scroller.scrollTop, writes: window.__WRITES__.length };
        let worst = 0;
        let grew = 0;
        let peakDebt = 0;
        let on = true;
        const channel = new MessageChannel();
        channel.port1.onmessage = () => {
          const now = top();
          if (now === null || was.top === null) worst = Infinity;
          else if (Math.abs(now - was.top) > Math.abs(worst)) worst = now - was.top;
          if (Math.abs(tall() - was.tall) > Math.abs(grew)) grew = tall() - was.tall;
          if (Math.abs(sidebarDebt) > Math.abs(peakDebt)) peakDebt = sidebarDebt;
        };
        const frame = () => {
          if (!on) return;
          channel.port2.postMessage(0);
          requestAnimationFrame(frame);
        };
        requestAnimationFrame(frame);
        Promise.resolve(change()).then(() => {
          const from = performance.now();
          let quiet = 0;
          const watch = () => {
            const rested = performance.now() - from >= SIDEBAR_REST_MS && !sidebarScrolling() && sidebarDebt === 0;
            quiet = rested ? quiet + 1 : 0;
            const late = performance.now() - from > 3000;
            if (quiet < 3 && !late) {
              requestAnimationFrame(watch);
              return;
            }
            on = false;
            const end = top();
            done({ worst: Math.round(worst * 10) / 10, end: end === null ? null : Math.round((end - was.top) * 10) / 10,
              grew: Math.round(grew), scroll: Math.round(was.scroll), paid: Math.round(scroller.scrollTop - was.scroll),
              peakDebt: Math.round(peakDebt),
              mid: window.__WRITES__.slice(was.writes).filter((one) => one.scrolling).length, late, debt: sidebarDebt });
          };
          requestAnimationFrame(watch);
        });
      });
    });
    const view = await page.evaluate(() => {
      const box = document.getElementById("sidebar-scroll").getBoundingClientRect();
      return { x: Math.round(box.left + box.width / 2), y: Math.round(box.top + box.height * 0.6), right: box.right };
    });
    await page.mouse.move(view.x, view.y);
    for (let tick = 0; tick < 6; tick += 1) {
      await page.mouse.wheel(0, 100);
      await page.waitForTimeout(40);
    }
    await page.waitForTimeout(400);
    const steps = {};
    for (const pointer of ["over", "outside"]) {
      if (pointer === "outside") await page.mouse.move(view.right + 400, view.y);
      await page.waitForTimeout(100);
      const key = await page.evaluate((point) => window.__HELD_ROW__(point), pointer === "over" ? view : null);
      steps[pointer] = await page.evaluate(async (key) => {
        const wait = (ms) => new Promise((done) => setTimeout(done, ms));
        const worker = await window.__HOLDS__(key, async () => {
          const term = window.__ADD_AGENT__("/c/repo0/1", "working");
          await wait(300);
          window.__LEDGER_ROWS__.push({ term, task: "작업", task_id: `t-${term}` });
          await refreshPaneLedger();
        });
        let own = null;
        const started = await window.__HOLDS__(key, () => { own = window.__ADD_AGENT__("/c/repo0/0", "working"); });
        const closed = await window.__HOLDS__(key, () => window.__CLOSE_AGENT__(own));
        // While the window counts the person as scrolling (a wheel came a moment ago), the change is held as debt and
        // paid once the person rests.
        let mid = null;
        const scrolling = await window.__HOLDS__(key, () => {
          markSidebarScroll();
          mid = window.__ADD_AGENT__("/c/repo0/0", "working");
        });
        const after = await window.__HOLDS__(key, () => window.__CLOSE_AGENT__(mid));
        return { key, worker, started, closed, scrolling, after };
      }, key);
    }
    // The list holds the room its hidden rows left (`holdChatListHeight`): six conversations of the person's own end
    // their turns and go into the folded 「오늘 끝남」. The window is made shorter until that room outgrows the branch
    // list's view, and then only the pane in front changes: the room is not given back outside the hold — no row moves.
    const shorter = await page.evaluate(async () => {
      const wait = (ms) => new Promise((done) => setTimeout(done, ms));
      window.__SIX__ = Array.from({ length: 6 }, () => window.__ADD_AGENT__("/c/repo0/0", "working"));
      await wait(400);
      for (const term of window.__SIX__) window.__STATE__(term, "done");
      await wait(400);
      return { room: document.getElementById("chat-list").style.minHeight };
    });
    let tall = 800;
    let outgrown = false;
    while (!outgrown && tall > 360) {
      tall -= 40;
      await page.setViewportSize({ width: 1280, height: tall });
      await page.waitForTimeout(150);
      outgrown = await page.evaluate(() => chatListHeld - chatListNatural > document.getElementById("sidebar-scroll").clientHeight);
    }
    await page.waitForTimeout(300);
    shorter.tall = tall;
    shorter.outgrown = outgrown;
    shorter.held = await page.evaluate(async () => {
      const key = window.__HELD_ROW__(null);
      const front = await window.__HOLDS__(key, () => {
        focusedTerm = focusedTerm === window.__SIX__[0] ? window.__SIX__[1] : window.__SIX__[0];
        scheduleAgentPaint(["cards"]);
      });
      return { key, ...front };
    });
    await page.setViewportSize({ width: 1280, height: 800 });
    // The six close: the list gives their room back (a conversation that leaves takes its room with it).
    await page.evaluate(() => { for (const term of window.__SIX__) window.__CLOSE_AGENT__(term); });
    await page.waitForTimeout(400);
    // Folded (⌘B): the column closes and the conversation list's words break a letter a line. A conversation
    // started then holds nothing — no write of the scroll — and the scroll stands where it stood. It starts in the last
    // workspace, below the view: a card that grows above the rows in view is held by its own resize (`sidebarRowResize`),
    // folded or not.
    const folded = await page.evaluate(async () => {
      const scroller = document.getElementById("sidebar-scroll");
      const wait = (ms) => new Promise((done) => setTimeout(done, ms));
      setPanelFolded("sidebar", true);
      await wait(400);
      const list = document.getElementById("chat-list");
      const was = { folded: folded.sidebar, width: scroller.clientWidth, scroll: scroller.scrollTop, tall: list.getBoundingClientRect().height,
        writes: window.__WRITES__.length };
      const term = window.__ADD_AGENT__("/c/repo5/4", "working");
      for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
      await wait(400);
      const seen = { folded: was.folded, width: was.width, scroll: Math.round(was.scroll), grew: Math.round(list.getBoundingClientRect().height - was.tall),
        writes: window.__WRITES__.length - was.writes, debt: sidebarDebt, after: Math.round(scroller.scrollTop) };
      setPanelFolded("sidebar", false);
      await wait(400);
      window.__CLOSE_AGENT__(term);
      await wait(400);
      return seen;
    });
    // Folded, a card above the rows in view grows — a worker the ledger names starts in /c/repo0/0, so the conversation
    // list ends as it was — and its own resize holds the rows (`sidebarRowResize`) while the column is closed. Unfolded
    // and at rest, the row that stood at the top of the view before the fold stands where it stood.
    const foldedCard = await page.evaluate(async () => {
      const wait = (ms) => new Promise((done) => setTimeout(done, ms));
      const key = window.__HELD_ROW__(null);
      const top = () => document.querySelector(`#worktrees [data-row-key="${CSS.escape(key)}"]`)?.getBoundingClientRect().top ?? null;
      const card = () => document.querySelector('#worktrees [data-row-key="/c/repo0/0"]')?.getBoundingClientRect().height ?? null;
      const list = document.getElementById("chat-list");
      const scroller = document.getElementById("sidebar-scroll");
      const was = { top: top(), card: card(), tall: list.getBoundingClientRect().height, writes: window.__WRITES__.length };
      setPanelFolded("sidebar", true);
      await wait(400);
      const before = { card: card(), scroll: scroller.scrollTop, writes: window.__WRITES__.length };
      const term = window.__ADD_AGENT__("/c/repo0/0", "working");
      window.__LEDGER_ROWS__.push({ term, task: "작업", task_id: `t-${term}` });
      await refreshPaneLedger();
      for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
      await wait(400);
      const folded = { cardGrew: before.card === null || card() === null ? null : Math.round(card() - before.card),
        scrollMoved: Math.round(scroller.scrollTop - before.scroll), writes: window.__WRITES__.length - before.writes };
      setPanelFolded("sidebar", false);
      await wait(600);
      for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
      const end = top();
      const seen = { key, folded, cardGrew: was.card === null || card() === null ? null : Math.round(card() - was.card),
        listMoved: Math.round(list.getBoundingClientRect().height - was.tall),
        moved: end === null || was.top === null ? null : Math.round((end - was.top) * 10) / 10, debt: sidebarDebt };
      window.__CLOSE_AGENT__(term);
      await wait(400);
      return seen;
    });
    // The team stands in the scroller in the branch list's place (a coordinator sits): no windows there, so a debt the
    // conversation list left while the person scrolled is paid by the team's own rest.
    await page.evaluate(async () => {
      window.__ANSWER__.coordinator_seats = () => Array.from({ length: 40 }, (_, at) => ({ run: `run-${at}`, name: `c${at}`,
        seat: true, term: 9000 + at, held: true, generation: 1, vacated_ms: null, mail: 0, news: 0, landing: 0, batched: 0 }));
      window.__ANSWER__.set_sidebar_view = () => null;
      await refreshPaneLedger();
      setSidebarView({ layout: "team" });
      refreshSidebarTeam();
      for (let tries = 0; tries < 100 && document.querySelectorAll("#sidebar-team > .team-row").length < 40; tries += 1) {
        await new Promise((done) => setTimeout(done, 25));
      }
      for (let beat = 0; beat < 3; beat += 1) await window.__PAINTED__();
    });
    await page.mouse.move(view.x, view.y);
    for (let tick = 0; tick < 6; tick += 1) {
      await page.mouse.wheel(0, 100);
      await page.waitForTimeout(40);
    }
    await page.waitForTimeout(400);
    await page.mouse.move(view.right + 400, view.y);
    await page.waitForTimeout(100);
    const team = await page.evaluate(async () => {
      const key = window.__HELD_ROW__(null, "#sidebar-team > .team-row", "teamKey");
      const row = (one) => `#sidebar-team > [data-team-key="${CSS.escape(one)}"]`;
      let mid = null;
      const scrolling = await window.__HOLDS__(key, () => {
        markSidebarScroll();
        mid = window.__ADD_AGENT__("/c/repo0/0", "working");
      }, row);
      const after = await window.__HOLDS__(key, () => window.__CLOSE_AGENT__(mid), row);
      return { key, windows: sidebarWindows.length, scrolling, after };
    });
    return { steps, shorter, folded, foldedCard, team };
  } finally {
    await page.close();
  }
}

export async function testSidebarScroll({ browser, origin, ok, engine = "chromium" }) {
  const faults = [];
  const pages = [];

  // The classifier on two traces, with no browser. WebKit's clock gives whole ms: a write the page saw after a wheel
  // event in the same ms is inside the person's scroll, and a settle write whose own scroll event follows it in the
  // same ms, past the window's rest (150 ms) after the last wheel, is not. Timestamps alone fail one of the two.
  const traced = (events, write) => writesInScroll({ writes: [write], events }, 0, Infinity).inside;
  const afterWheel = traced(
    [{ type: "wheel", at: 1000, seq: 1, own: false }],
    { at: 1000, seq: 2, before: 500, after: 400 },
  );
  const beforeOwnScroll = traced(
    [{ type: "wheel", at: 1000, seq: 1, own: false }, { type: "scroll", at: 1160, seq: 3, own: false }],
    { at: 1160, seq: 2, before: 400, after: 433 },
  );
  ok(
    "the mid-scroll classifier, with no browser: a write the page saw after a wheel event in the same ms is inside the person's scroll",
    afterWheel === 1,
    JSON.stringify({ inside: afterWheel }),
  );
  ok(
    "the mid-scroll classifier, with no browser: a write its own scroll event follows in the same ms, 160 ms after the last wheel, is not",
    beforeOwnScroll === 0,
    JSON.stringify({ inside: beforeOwnScroll }),
  );
  const stand = async (scene = {}) => {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    await standScrollScene(page, scene);
    await installScrollProbes(page);
    await overScroller(page);
    await page.evaluate(() => window.__PROBE__.start());
    return page;
  };
  const gather = async (page) => {
    const taken = await page.evaluate(() => {
      const probe = window.__PROBE__;
      probe.stop();
      return { frames: probe.frames, writes: probe.writes, events: probe.events, renders: probe.renders, forced: probe.forced,
        sections: document.querySelectorAll("#worktrees .worktree-list").length,
      };
    });
    pages.push(taken);
    return taken;
  };
  const held = (taken, span) => {
    const frames = taken.frames.filter((frame) => frame.at >= span.from && frame.at <= span.to);
    return {
      rows: rowsHeld(taken, span.from, span.to),
      writes: writesInScroll(taken, span.from, span.to),
      arrivals: topArrivals(taken, span.from, span.to),
      episodes: topEpisodes(frames),
      overlap: round(frames.reduce((most, frame) => Math.max(most, frame.overlap), 0)),
    };
  };
  const toEnd = (page) => page.evaluate(() => window.__PROBE__.place(document.getElementById("sidebar-scroll").scrollHeight));

  const first = {};
  const second = {};
  const bottom = {};
  const cleanup = {};
  let spacers = null;
  let fold = null;
  let reach = null;
  let windowed = null;
  const page = await stand();
  try {
    // ① The bottom first, at rest — the test's own move, not scored. Every row between the first screen and the
    // last has never been built.
    await toEnd(page);
    await calm(page);
    await page.waitForTimeout(REST_MS);
    first.from = await clock(page);
    first.steps = await stepUp(page, 12);
    await burst(page, 30);
    await calm(page);
    await page.waitForTimeout(REST_MS);
    first.to = await clock(page);

    // ② The same way up, over the rows ① measured; mid-burst a second agent joins the row on the top edge.
    await toEnd(page);
    await calm(page);
    await page.waitForTimeout(REST_MS);
    second.from = await clock(page);
    second.steps = await stepUp(page, 12);
    await burst(page, 30, {
      during: { after: 14, run: async (from) => { second.grown = await growOnEdge(page, from); } },
    });
    await calm(page);
    await page.waitForTimeout(REST_MS);
    second.to = await clock(page);
    if (second.grown) {
      second.grown.after = await page.evaluate((key) => sidebarRowHeights.get(key) ?? null, second.grown.key);
    }

    // ④ Down to the end.
    bottom.from = await clock(page);
    const left = await page.evaluate(() => {
      const scroller = document.getElementById("sidebar-scroll");
      return scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop;
    });
    await burst(page, Math.ceil(left / STEP) + 8, { dy: STEP });
    await calm(page);
    await page.waitForTimeout(REST_MS);
    bottom.to = await clock(page);
    bottom.end = await page.evaluate((key) => {
      const scroller = document.getElementById("sidebar-scroll");
      const bounds = scroller.getBoundingClientRect();
      const box = document.querySelector(`#worktrees [data-row-key="${CSS.escape(key)}"]`)?.getBoundingClientRect() ?? null;
      const lists = [...document.querySelectorAll("#worktrees .worktree-list")];
      return {
        lastShown: box !== null && box.top >= bounds.top - 0.5 && box.bottom <= bounds.bottom + 0.5,
        atEnd: scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 1,
        bottomPad: lists.at(-1).lastElementChild.getBoundingClientRect().height,
      };
    }, LAST_ROW);

    // ⑤ At rest after ① to ④.
    spacers = await spacersHold(page);

    // ⑥ Deep in /sa, its header pinned to the top: fold it, then unfold it.
    await page.evaluate(() => window.__PROBE__.reach("/sa/wt-100"));
    await calm(page);
    await page.waitForTimeout(REST_MS);
    fold = await page.evaluate(async (restMs) => {
      const header = () => document.querySelector('.proj-row[data-project-path="/sa"]');
      const wait = (ms) => new Promise((done) => setTimeout(done, ms));
      const bounds = document.getElementById("sidebar-scroll").getBoundingClientRect();
      const was = header().getBoundingClientRect().top;
      const pinned = Math.abs(was - bounds.top) <= 2;
      header().click();
      await wait(80);
      await window.__PAINTED__();
      await wait(restMs);
      const folded = header().getBoundingClientRect().top;
      const closed = closedProjects.has("/sa");
      header().click();
      await wait(80);
      await window.__PAINTED__();
      await wait(restMs);
      const unfolded = header().getBoundingClientRect().top;
      return { pinned, closed, open: !closedProjects.has("/sa"), was, folded, unfolded };
    }, REST_MS);

    // ⑦ From the top, a row the window has not built.
    await page.evaluate(() => window.__PROBE__.place(0));
    await calm(page);
    await page.waitForTimeout(REST_MS);
    reach = await page.evaluate(async () => {
      const key = "/sa/wt-150";
      const selector = `#worktrees [data-row-key="${CSS.escape(key)}"]`;
      const builtBefore = document.querySelector(selector) !== null;
      scrollSidebarToPath(key);
      await window.__PAINTED__();
      const bounds = document.getElementById("sidebar-scroll").getBoundingClientRect();
      const box = document.querySelector(selector)?.getBoundingClientRect() ?? null;
      return {
        builtBefore,
        built: box !== null,
        shown: box !== null && box.top >= bounds.top - 0.5 && box.bottom <= bounds.bottom + 0.5,
      };
    });
    await page.waitForTimeout(REST_MS);
    reach.spacers = await spacersHold(page);

    // ⑧ The window's size, and a node that stays in it.
    windowed = await page.evaluate((overscan) => {
      const bounds = document.getElementById("sidebar-scroll").getBoundingClientRect();
      const lists = [...document.querySelectorAll("#worktrees .worktree-list")].map((list) => {
        const rows = [...list.querySelectorAll(":scope > .wt-node")];
        const shown = rows.filter((node) => {
          const box = node.getBoundingClientRect();
          return box.bottom > bounds.top && box.top < bounds.bottom;
        }).length;
        return { rows: rows.length, shown, most: shown + 2 * overscan + 2 };
      });
      const frame = window.__PROBE__.sample();
      document.querySelector(`#worktrees [data-row-key="${CSS.escape(frame.first)}"]`).__kept = true;
      return { lists, kept: frame.first };
    }, 10);
    await burst(page, 3, { dy: STEP });
    await calm(page);
    await page.waitForTimeout(REST_MS);
    windowed.same = await page.evaluate(
      (key) => document.querySelector(`#worktrees [data-row-key="${CSS.escape(key)}"]`)?.__kept === true,
      windowed.kept,
    );

    // ⑨ Deep in /sa, mid-burst: a row above the viewport grows while the person scrolls (the window owes it), then
    // the cleanup entry appears, and hides again.
    await page.evaluate(() => window.__PROBE__.reach("/sa/wt-120"));
    await calm(page);
    await page.waitForTimeout(REST_MS);
    cleanup.from = await clock(page);
    await burst(page, 18, {
      during: [
        { after: 2, run: async () => { cleanup.grown = await growAbove(page); } },
        { after: 8, run: () => showEntry(page, true) },
        { after: 13, run: () => showEntry(page, false) },
      ],
    });
    await calm(page);
    await page.waitForTimeout(REST_MS);
    cleanup.to = await clock(page);
    if (cleanup.grown) {
      cleanup.grown.after = await page.evaluate((key) => sidebarRowHeights.get(key) ?? null, cleanup.grown.key);
    }

    const taken = await gather(page);
    first.held = held(taken, first);
    second.held = held(taken, second);
    bottom.held = held(taken, bottom);
    cleanup.held = held(taken, cleanup);
    cleanup.shown = taken.frames.filter((frame) => frame.entry && frame.at >= cleanup.from && frame.at <= cleanup.to).length;
  } finally {
    await page.close().catch(() => {});
  }

  // ③ Two cold lists, each placed at row 150 of /sa and left to rest before the burst.
  const atTheTop = async (whole) => {
    const top = {};
    const cold = await stand();
    try {
      await cold.evaluate(() => window.__PROBE__.reach("/sa/wt-150"));
      await calm(cold);
      await cold.waitForTimeout(REST_MS);
      top.from = await clock(cold);
      const distance = await cold.evaluate(() => window.__PROBE__.read());
      if (whole) {
        top.ticks = Math.ceil(distance / STEP) + 25;
        await burst(cold, top.ticks);
      } else {
        // Ticks that add up to the distance to the top: the last one lands exactly at 0, and nothing follows it.
        // Rounded up to the hundredth, so a fractional scroll cannot leave it a hair short of 0.
        const ticks = Math.floor(distance / STEP);
        const rest = Math.ceil((distance - ticks * STEP) * 100) / 100;
        top.ticks = ticks + (rest > 0 ? 1 : 0);
        await burst(cold, ticks);
        if (rest > 0) await cold.mouse.wheel(0, -rest);
      }
      await calm(cold);
      await cold.waitForTimeout(2 * REST_MS);
      top.to = await clock(cold);
      top.end = await topAtRest(cold);
      const taken = await gather(cold);
      top.held = held(taken, top);
      top.arrival = topArrival(taken, top.from, top.to);
    } finally {
      await cold.close().catch(() => {});
    }
    return top;
  };
  const past = await atTheTop(true);
  const fling = await atTheTop(false);

  // ⑩ A cold list whose catalog names as active a workspace the window never built, below rows never measured —
  // every one of them taller than the estimate — and the sidebar reveals it, as its crosshair does.
  const revealed = await (async () => {
    const cold = await stand({ active: "/sa/wt-180" });
    try {
      return await cold.evaluate(async ({ key, restMs }) => {
        const seek = () =>
          [...document.querySelectorAll("#worktrees .wt-row")].find((one) => one.dataset.worktreePath === key) ?? null;
        const builtBefore = seek() !== null;
        const named = activeWorktreePath === key;
        revealActiveWorktree();
        await new Promise((done) => setTimeout(done, restMs));
        await window.__PAINTED__();
        const row = seek();
        const bounds = document.getElementById("sidebar-scroll").getBoundingClientRect();
        const box = row?.getBoundingClientRect() ?? null;
        return {
          named,
          builtBefore,
          built: row !== null,
          shown: box !== null && box.top >= bounds.top - 0.5 && box.bottom <= bounds.bottom + 0.5,
          focused: row !== null && document.activeElement === row,
        };
      }, { key: "/sa/wt-180", restMs: REST_MS });
    } finally {
      await cold.close().catch(() => {});
    }
  })();

  const brief = (one) => ({
    steps: one.steps?.map((step) => step.moved),
    residual: one.held.rows,
    writes: one.held.writes,
  });
  ok(
    "① a cold first pass up the sidebar: each wheel tick moves the first visible row by 100 px, no visible row moves except by the scroll, no section shows a blank, and the window writes no scrollTop while the person scrolls",
    stepsHold(first.steps) && stood(first.held) && first.held.rows.blank <= 1,
    JSON.stringify({ engine, ...brief(first) }),
  );
  const secondConditions = secondHolds(second);
  ok(
    "② a second pass over measured rows, with the row on the top edge growing mid-burst: the same four hold, and the window took the growth while it counted the person as scrolling, with no write until that frame was painted",
    Object.values(secondConditions).every(Boolean),
    JSON.stringify({ engine, conditions: secondConditions, ...brief(second), grown: second.grown }),
  );
  ok(
    "③ a cold burst from row 150 that keeps ticking past the top stands row 0 fully visible while it still ticks, holds the rows everywhere else, and rests at the top with no gap",
    past.arrival.row0Ms !== null &&
      past.arrival.lastTickMs !== null &&
      past.arrival.row0Ms <= past.arrival.lastTickMs &&
      stood(past.held) &&
      past.held.arrivals.length > 0 &&
      past.held.arrivals.every(arrivalHolds) &&
      past.end.row0 &&
      past.end.scroll <= 0.5 &&
      atHome(past.end),
    JSON.stringify({ engine, ticks: past.ticks, arrival: past.arrival, arrivals: past.held.arrivals, residual: past.held.rows, writes: past.held.writes, end: past.end }),
  );
  ok(
    "③ a burst that ends exactly at the top, as a fling ends, stands the list at its home within 400 ms of reaching the top — how far it stood off its home on arrival (shift, inner), how far the rows moved there (atTop), and for how long (shortMs)",
    fling.arrival.reachedMs !== null &&
      fling.arrival.shortMs !== null &&
      fling.arrival.shortMs <= 400 &&
      stood(fling.held) &&
      fling.held.arrivals.length > 0 &&
      fling.held.arrivals.every(arrivalHolds) &&
      fling.end.row0 &&
      atHome(fling.end),
    JSON.stringify({ engine, ticks: fling.ticks, arrival: fling.arrival, arrivals: fling.held.arrivals, residual: fling.held.rows, writes: fling.held.writes, end: fling.end }),
  );
  ok(
    "④ a burst down to the end: the last row stands fully visible, the scroll is at its end and the bottom spacer is 0 px",
    bottom.end.lastShown && bottom.end.atEnd && bottom.end.bottomPad <= 0.5 && stood(bottom.held),
    JSON.stringify({ engine, end: bottom.end, residual: bottom.held.rows, writes: bottom.held.writes }),
  );
  ok(
    "⑤ at rest every spacer equals the heights of the rows it stands for, within 1 px",
    spacersStand(spacers),
    JSON.stringify({ engine, spacers }),
  );
  ok(
    "⑥ folding and unfolding the section under the hand keeps its header within 1 px",
    fold.pinned && fold.closed && fold.open && Math.abs(fold.folded - fold.was) <= 1 && Math.abs(fold.unfolded - fold.was) <= 1,
    JSON.stringify({ engine, ...fold }),
  );
  ok(
    "⑦ scrollSidebarToPath stands a row the window had not built, fully visible, and at rest the spacers equal their rows' heights",
    !reach.builtBefore && reach.built && reach.shown && spacersStand(reach.spacers),
    JSON.stringify({ engine, ...reach }),
  );
  ok(
    "⑧ each section builds at most its visible rows plus 10 on each side, and a row that stays in the window keeps its node",
    windowed.lists.every((one) => one.rows <= one.most) && windowed.same,
    JSON.stringify({ engine, ...windowed }),
  );
  ok(
    "⑨ the cleanup entry, appearing and hiding mid-scroll after a row above the viewport grew, never runs into the list, in any frame",
    Boolean(cleanup.grown) && cleanup.shown > 0 && cleanup.held.overlap <= 0.5,
    JSON.stringify({ engine, grown: cleanup.grown ?? null, shown: cleanup.shown, overlap: cleanup.held.overlap, residual: cleanup.held.rows }),
  );
  ok(
    "⑩ revealing the active workspace, a row never built below rows never measured, stands it built, fully visible and focused",
    revealed.named && !revealed.builtBefore && revealed.built && revealed.shown && revealed.focused,
    JSON.stringify({ engine, ...revealed }),
  );
  // Every render on every page: the window reads where each section stands before it changes any section, so moving
  // one section's rows never makes a later section's read style and lay out the list again — once per section a
  // frame, on the efficiency cores a few ms each (t-73874). The scene stands two sections, so a window that read
  // between them would count here.
  const forced = pages.flatMap((one) => one.forced);
  const sections = Math.min(...pages.map((one) => one.sections));
  ok(
    "⑪ no render reads the list's geometry between its first section window and its measure of the rows after changing the list — the reads that make the engine style and lay out the list again inside the frame",
    sections >= 2 && forced.length > 0 && forced.every((count) => count === 0),
    JSON.stringify({ engine, sections, renders: forced.length, forcedRenders: forced.filter((count) => count > 0).length, most: Math.max(0, ...forced) }),
  );
  const folded = await foldedHeadersHold(browser, origin, faults);
  ok(
    "a rebuild while only folded repositories stand in view keeps the header under the pointer where it stood — the anchor is the section's name, not its node",
    folded.rowsInView === 0 && Math.abs(folded.moved) <= 1,
    JSON.stringify({ engine, ...folded }),
  );
  const aimed = await pointerHeaderHolds(browser, origin, faults);
  ok(
    "the header under the pointer holds while a row above it in view grows and while a rebuild puts a repository right above it — the anchor is the row under the pointer, not the first row in view",
    aimed.grownRow && Math.abs(aimed.grown) <= 1 && Math.abs(aimed.rebuilt) <= 1 && aimed.under === aimed.path,
    JSON.stringify({ engine, ...aimed }),
  );
  const scrolled = await scrollBuiltRingsHold(browser, origin, faults);
  ok(
    "⑭ the rows a scroll builds wear their turning rings where every other ring stands from the frame that first shows them, not from the top",
    scrolled.built > 0 && scrolled.rings > 0 && scrolled.unpinned === 0,
    JSON.stringify({ engine, ...scrolled }),
  );
  const short = await agentRowsRedrawHoldAShortList(browser, origin, faults, engine);
  ok(
    "⑬ a list only a little taller than its view keeps its scroll when the person presses an agent row and the card's rows are drawn again — the new rows go in before the old come out, so the list is never laid out shorter",
    short.went === "/projects/zz/0" && short.range >= 60 && short.scrollTop >= 40 && short.after === short.scrollTop && Math.abs(short.moved) <= 1,
    JSON.stringify({ engine, ...short }),
  );
  const over = await conversationListHolds(browser, origin, faults);
  const stepsAtRest = Object.values(over.steps).flatMap(({ worker, started, closed, after }) => [worker, started, closed, after]);
  const stepsScrolling = Object.values(over.steps).map(({ scrolling }) => scrolling);
  const holds = (one) => one.scroll > 0 && Math.abs(one.grew) >= 20 && Math.abs(one.worst) <= 1 && one.end !== null &&
    Math.abs(one.end) <= 1 && one.mid === 0 && !one.late && one.debt === 0;
  // At rest the window pays by the scroll in the same frame and owes nothing; while the person scrolls it owes at least
  // what the list grew (a card above the row that grows with the same agent owes too), and pays all it owed by the
  // scroll once they rest.
  const atRest = (one) => holds(one) && one.peakDebt === 0;
  const owed = (one) => holds(one) && one.peakDebt >= one.grew - 1 && Math.abs(one.paid - one.peakDebt) <= 1;
  ok(
    "⑮ the branch rows in view hold, in every painted frame, while the conversation list over the scroller grows and shrinks — a worker standing there until the ledger names it, a conversation started at rest and mid-scroll, and closed — with the pointer over the list and off the sidebar; no write of the scroll while the window counts the person as scrolling, and the window rests with no debt",
    Object.values(over.steps).every((one) => one.key !== null) && stepsAtRest.every(atRest) && stepsScrolling.every(owed),
    JSON.stringify({ engine, ...over.steps }),
  );
  ok(
    "⑮ with the room the list holds grown past the branch list's view (the window made shorter), a change of the pane in front alone moves no branch row",
    over.shorter.room !== "" && over.shorter.outgrown && over.shorter.held.key !== null && over.shorter.held.scroll > 0 &&
      Math.abs(over.shorter.held.worst) <= 1 && over.shorter.held.end !== null && Math.abs(over.shorter.held.end) <= 1 &&
      over.shorter.held.mid === 0 && !over.shorter.held.late,
    JSON.stringify({ engine, ...over.shorter }),
  );
  ok(
    "⑮ folded (⌘B), a conversation started holds nothing: no write of the scroll, the scroll where it stood",
    over.folded.folded === true && over.folded.scroll > 0 && Math.abs(over.folded.grew) >= 20 && over.folded.writes === 0 &&
      over.folded.after === over.folded.scroll,
    JSON.stringify({ engine, ...over.folded }),
  );
  ok(
    "⑮ folded, a card above the rows in view grows and its own resize holds them; unfolded and at rest, the row at the top of the view before the fold stands where it stood",
    over.foldedCard.key !== null && over.foldedCard.cardGrew !== null && over.foldedCard.cardGrew >= 20 &&
      Math.abs(over.foldedCard.listMoved) <= 1 && over.foldedCard.moved !== null && Math.abs(over.foldedCard.moved) <= 1 &&
      over.foldedCard.debt === 0,
    JSON.stringify({ engine, ...over.foldedCard }),
  );
  ok(
    "⑮ with the team in the scroller (no branch windows), a conversation started mid-scroll holds the team's rows and its debt is paid once the person rests; closed at rest, they hold again",
    over.team.key !== null && over.team.windows === 0 && owed(over.team.scrolling) && atRest(over.team.after),
    JSON.stringify({ engine, ...over.team }),
  );
  const cases = { first, second, bottom, cleanup, past, fling };
  const arrivals = Object.values(cases).flatMap((one) => one.held.arrivals);
  const moves = arrivals.flatMap((one) => one.moves);
  const episodes = Object.values(cases).flatMap((one) => one.held.episodes);
  ok(
    "every arrival at the top, over all cases: the rows move beyond the scroll at most once, and from then on the list stands at its home",
    arrivals.length > 0 && arrivals.every(arrivalHolds),
    JSON.stringify({ engine, arrivals }),
  );
  ok(
    "the numbers, with no page error: how often the list stood short of its home or left a gap at the top over all cases, each move at the top (drops with the person's scroll, credits closing against it), the widest blank above the list, the widest overlap, and the JS time of renderSidebarWindows",
    faults.length === 0,
    JSON.stringify({
      engine,
      short: episodes.filter((one) => one.kind === "short").length,
      gap: episodes.filter((one) => one.kind === "gap").length,
      episodes,
      arrivals: arrivals.length,
      drops: moves.filter((px) => px > 0),
      credits: moves.filter((px) => px < 0),
      atTop: Object.fromEntries(Object.entries(cases).map(([name, one]) => [name, one.held.rows.atTop])),
      lead: Math.max(...Object.values(cases).map((one) => one.held.rows.lead)),
      overlap: Math.max(...Object.values(cases).map((one) => one.held.overlap)),
      render: pages.map((one) => renderNumbers(one.renders)),
      faults: faults.slice(0, 3),
    }),
  );
  return { engine, cases: { ...cases, spacers, fold, reach, windowed, revealed }, episodes, pages };
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const argv = process.argv.slice(2);
  const option = (name, fallback) => {
    const at = argv.indexOf(name);
    return at >= 0 && at + 1 < argv.length ? argv[at + 1] : fallback;
  };
  const engine = option("--engine", "chromium");
  const out = option("--json", null);
  const { files, origin } = await createWindowServer();
  const browser = engine === "webkit" ? await webkitType().launch({ headless: true }) : await launchWindowBrowser();
  const results = [];
  const ok = (name, pass, detail = "") => {
    results.push({ name, pass: !!pass, detail });
    console.log(`${pass ? "PASS" : "FAIL"}  ${name}${detail ? `  — ${detail}` : ""}`);
  };
  let trace = null;
  try {
    trace = await testSidebarScroll({ browser, origin, ok, engine });
  } finally {
    await browser.close();
    files.close();
  }
  const failed = results.filter((one) => !one.pass).length;
  console.log("");
  console.log(`${results.length - failed}/${results.length} passed (${engine})`);
  if (out) writeFileSync(out, `${JSON.stringify({ engine, results, trace }, null, 2)}\n`);
  process.exitCode = failed ? 1 : 0;
}
