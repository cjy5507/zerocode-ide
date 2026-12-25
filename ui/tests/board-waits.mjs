import { installHarnessWaits } from "./harness-waits.mjs";
import { openWindowTestPage } from "./window-boot.mjs";

/* `settleMs` bounds how long a settle may take before it is a failure; left out, it is `__UNTIL__`'s own bound. A page
 * whose every frame is drawn in software (the 3D view's SwiftShader, board-orbit.mjs) passes the bound its own hands
 * wait: there a frame on a busy machine comes near a second apart, and a settle waits for a few of them. */
export async function installBoardWaits(page, { settleMs } = {}) {
  await installHarnessWaits(page);
  await page.evaluate((bound) => {
    window.__IN_FLIGHT__ ??= new Map();
    window.__BOARD_SETTLED__ = async (timeout = bound ?? undefined) => {
      // Let a gesture's microtasks and ResizeObserver schedule their work.
      await new Promise((done) => requestAnimationFrame(done));
      await window.__UNTIL__(() => {
        const views = [...document.querySelectorAll("#board-view, .file-view")]
          .filter((view) => !view.hidden && view.querySelector(".agent-graph-layout"));
        // The card picture has no fit of its own any more (direction E2,
        // t-68475): its columns fold to the board's width, so the frames
        // left to wait for are the overlay lines' measure and the scope
        // rail's fold (t-69978), which the size watcher puts on a frame of
        // its own. A window from before the fold has no such frame — the
        // before/after pictures read it with these same waits.
        return views.length > 0 && views.every((view) => agentGraphModels.has(view)
          && !agentGraphEdgeFrames.has(view)
          && (typeof agentGraphRailFrames === "undefined" || !agentGraphRailFrames.has(view)))
          && !agentGraphRefreshing && agentPaintFrame === null
          && !["board_snapshot", "pane_agents", "ledger_agents"].some((name) => window.__IN_FLIGHT__.get(name) > 0);
      }, "board snapshot, paint and graph geometry", timeout);
      await previewTail;
    };
  }, settleMs ?? null);
}

export async function testBoardWaits(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await installBoardWaits(page);
    await page.evaluate(() => {
      if (typeof agentBoardMode !== "undefined") agentBoardMode = "graph";
      // The graph geometry this waits for is the card picture's; the relations
      // tab opens on the orbit (t-9444), which folds the cards and draws none
      // of them (t-9532), so the card view is chosen through the tab's toggle.
      if (typeof setAgentOrbitChoice === "function") setAgentOrbitChoice(document.getElementById("board-view"), "cards");
      let released = false;
      const waiting = [];
      const answer = {
        columns: [{ bucket: "working", cards: [{
          pane: "term:3", agent: "codex", state: "working", heading: "Held snapshot",
          task: "Held snapshot", project: "/fixture", worktree: "main", at: 1, changed_at: 1,
        }] }], attention_count: 0, total_count: 1,
      };
      window.__ANSWER__.board_snapshot = async () => {
        if (!released) await new Promise((done) => waiting.push(done));
        return answer;
      };
      window.__RELEASE_BOARD__ = () => {
        released = true;
        for (const done of waiting) done();
      };
      openBoard();
      window.__BOARD_WAIT_DONE__ = false;
      window.__BOARD_SETTLED__().then(() => { window.__BOARD_WAIT_DONE__ = true; })
        .catch((error) => { window.__BOARD_WAIT_ERROR__ = String(error); });
    });
    await page.waitForFunction(() => window.__IN_FLIGHT__.get("board_snapshot") > 0);
    const before = await page.evaluate(async () => {
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      return window.__BOARD_WAIT_DONE__;
    });
    await page.evaluate(() => window.__RELEASE_BOARD__());
    await page.waitForFunction(() => window.__BOARD_WAIT_DONE__ || window.__BOARD_WAIT_ERROR__);
    const after = await page.evaluate(() => ({
      error: window.__BOARD_WAIT_ERROR__ ?? null,
      labels: [...document.querySelectorAll(".agent-graph-node.is-agent .agent-graph-node-title")]
        .map((node) => node.textContent),
      snapshots: window.__IN_FLIGHT__.get("board_snapshot"),
    }));
    ok("board readiness waits for the held canonical snapshot and its graph geometry",
      !before && after.error === null && after.snapshots === 0
        && after.labels.includes("Held snapshot") && faults.length === 0,
      JSON.stringify({ before, ...after, faults }));

    const held = await page.evaluate(async () => {
      const hold = (ms) => { for (const end = performance.now() + ms; performance.now() < end;); };
      const said = (wait) => wait.then(() => "came", (late) => late.message);
      let drawn = false;
      const came = said(window.__UNTIL__(() => drawn, "a frame that holds its page", 100));
      requestAnimationFrame(() => { drawn = true; hold(300); });
      const never = said(window.__UNTIL__(() => false, "a state that never comes", 100));
      return { came: await came, never: await never };
    });
    ok("a wait whose page was held past its bound reads the state before it calls it late",
      held.came === "came" && held.never === "Timed out waiting for a state that never comes", JSON.stringify(held));
  } finally { await page.close(); }
}

if (process.argv[1] && import.meta.url === (await import("node:url")).pathToFileURL(process.argv[1]).href) {
  const { chromium, createWindowServer } = await import("./window-boot.mjs");
  const { files, origin } = await createWindowServer();
  const browser = await chromium.launch();
  try {
    await testBoardWaits(browser, origin, (name, pass, detail) => {
      console.log(`${pass ? "PASS" : "FAIL"} ${name} ${detail}`);
      if (!pass) process.exitCode = 1;
    });
  } finally { await browser.close(); files.close(); }
}
