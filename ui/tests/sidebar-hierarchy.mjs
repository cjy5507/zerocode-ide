import { openWindowTestPage } from "./window-boot.mjs";

/* A coordinator's workers stand under its row in the branch list, every time (t-139200).
 *
 * The person, 11-30 22:5x, over a photo of the sidebar: 「코디가 소환한 워커 밑으로 계층형으로 표시되야하는데 지금은
 * 그게 잘안되어있어 될때도있고 안될때도있고」. Reproduced on the window's own roads (`hook:agent`, `ledger:changed` over
 * `ledger_agents` and `coordinator_seats`, `project_catalog`, `term:exited`) with a fake ledger: a worker stood under
 * its coordinator only while the window had not restarted — `paneParents` was the one edge the rows read, the window
 * and the backend keep it in memory, and a restart empties it. Who opened the coordinator's pane changed nothing.
 *
 *   ① the same checkout, after a restart (`paneParents` empty) and before: the worker stands under its coordinator
 *      from the ledger alone, one step in with its elbow;
 *   ② the coordinator leaves — its seat vacated, the person taking the worker's pane over, the seat handed to another
 *      pane (a new generation), that pane ending: no row is lost, and the worker stands the same before and after a
 *      restart — a root where nobody sits in its run's seat, under the pane that sits in it otherwise;
 *   ③ a pane the ledger holds no run of — a helper's split — stands under the pane that opened it, as before. */

const RUN = "run-hier";
const LEAD = 9801;
const WORKER = 9802;
const NEXT = 9803;
const HELPER = 9804;

/* One scene on a fresh page: the coordinator's pane and the worker's in /r/main, the worker's ledger row and its run's
 * seat, and the catalog (main and an idle checkout). `parented` is the window before a restart: `paneParents` holds
 * the edge the pane's opening left. */
async function standScene(page, { parented }) {
  await page.setViewportSize({ width: 1280, height: 1400 });
  await page.waitForFunction(() => projectsRead);
  await page.evaluate(async ({ lead, worker, parented, run }) => {
    setLocale("ko", { persist: false });
    setEveryProjectClosed(false);
    setPanelWidth("sidebar", 313);
    const tell = (name, payload) => {
      for (const handler of window.__LISTENERS__[name] ?? []) handler({ payload });
    };
    window.__TELL__ = tell;
    const pane = (term, worktree) => {
      tabs.push({ kind: "term", worktree, id: `tab-${term}`, layout: { type: "leaf", term } });
      paneAgents.set(term, "claude");
      tell("hook:agent", { term, state: "working", agent: "claude", session: `s-${term}`, model: "claude-opus-5-5" });
    };
    window.__PANE__ = pane;
    pane(lead, "/r/main");
    pane(worker, "/r/main");
    if (parented) paneParents.set(worker, lead);
    window.__LEDGER__ = [{
      run, worker: `w-${worker}`, agent: "claude", state: "working", ledger: "active", hearing: "pending", hearing_at: 1,
      term: worker, checkout: "/r/main", task: "계층 과업", task_id: `t-${worker}`, reported: false, failed: false,
      settled: false, session: null, at: 1,
      review: { verified: false, merged: false, deployed: false, written: false, author: null },
      review_since_ms: null, closed: null, asking: false, wall: null, model: null, effort: null, handed_in: null,
      kept: null, taken_over: false,
    }];
    window.__SEAT__ = { term: lead, held: true };
    window.__ANSWER__.coordinator_seats = () => [{
      run, name: "계층 런", seat: true, term: window.__SEAT__.term, held: window.__SEAT__.held,
      generation: window.__SEAT__.generation ?? 1, vacated_ms: null,
    }];
    const landing = (ahead) => ({
      state: ahead > 0 ? "unlanded" : "no_commits", detached: false, ahead, dirty: false, dirty_checked_ms: Date.now() - 1000,
      compare_ref: "origin/main", ref_updated_ms: Date.now() - 86_400_000,
    });
    const trees = [
      { path: "/r/main", branch: "main", is_main: true, active: true, landing: landing(0) },
      { path: "/r/idle", branch: "wt/idle", is_main: false, active: false, landing: landing(1) },
    ];
    window.__ANSWER__.project_catalog = () => [{
      name: "r", path: "/r",
      external: { visibility: "show", legacy: false, authoritative: true, shown: 0, hidden: [], prompt: false, inbox: [] },
      worktrees: trees.map((one, at) => ({
        path: one.path, branch: one.branch, is_main: one.is_main, active: one.active, is_folder: false,
        ownership: "zerocode-managed", external_hidden: false, last_activity_ms: at, task_id: null, landing: one.landing,
      })),
    }];
    window.__ANSWER__.set_sidebar_view = () => null;
    setSidebarView({ groupBy: "repo", layout: "branches" });
    await refreshWorktrees();
    window.__SETTLE__ = async () => {
      for (let round = 0; round < 3; round += 1) {
        await window.__PAINTED__();
        await new Promise((done) => setTimeout(done, 120));
      }
    };
    window.__LEDGER_MOVED__ = async () => {
      for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: Date.now() });
      for (let tries = 0; tries < 80 && paneLedger.size < 1; tries += 1) await new Promise((done) => setTimeout(done, 25));
      await refreshWorktrees();
      await window.__SETTLE__();
    };
    await window.__LEDGER_MOVED__();
    // The agent rows the coordinator's card draws, in the order they stand.
    window.__ROWS__ = () => {
      const host = document.querySelector('.wt-agents[data-worktree-path="/r/main"]');
      return host && !host.hidden ? agentRowsOf(host)
        .filter((one) => !one.classList.contains("is-crew") && !one.classList.contains("is-history"))
        .map((one) => ({
          term: Number(one.dataset.term),
          depth: Number(one.dataset.depth ?? 0),
          elbow: one.style.getPropertyValue("--card-depth") !== "",
        })) : [];
    };
  }, { lead: LEAD, worker: WORKER, parented, run: RUN });
}

const rows = (page) => page.evaluate(() => window.__ROWS__());
const rowOf = (drawn, term) => drawn.find((row) => row.term === term) ?? null;
/* A row under another: one step in with its elbow, and the first row above it one step out is that other's. */
const standsUnder = (drawn, term, lead) => {
  const at = drawn.findIndex((row) => row.term === term);
  if (at < 0 || !drawn[at].elbow || drawn[at].depth < 1) return false;
  for (let above = at - 1; above >= 0; above -= 1) {
    if (drawn[above].depth < drawn[at].depth) return drawn[above].term === lead && drawn[above].depth === drawn[at].depth - 1;
  }
  return false;
};
const isRoot = (drawn, term) => rowOf(drawn, term)?.depth === 0;

export async function testSidebarHierarchy({ browser, origin, ok, faults }) {
  for (const parented of [false, true]) {
    const when = parented ? "before a restart (paneParents holds the edge)" : "after a restart (paneParents empty)";
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      /* ① the same checkout. */
      await standScene(page, { parented });
      const edges = await page.evaluate(() => paneParents.size);
      const stood = await rows(page);
      ok(
        `① a worker in its coordinator's checkout stands under the coordinator's row, one step in with its elbow, ${when}`,
        edges === (parented ? 1 : 0) && standsUnder(stood, WORKER, LEAD) && isRoot(stood, LEAD) && stood.length === 2,
        JSON.stringify({ edges, stood }),
      );

      /* ② the seat vacated: nobody sits in the worker's run. */
      await page.evaluate(async () => {
        window.__SEAT__ = { term: null, held: false, generation: 2 };
        await window.__LEDGER_MOVED__();
      });
      const vacated = await rows(page);
      ok(
        `② the seat vacated: the worker stands as a root of the card, no row lost, ${when}`,
        isRoot(vacated, WORKER) && isRoot(vacated, LEAD) && vacated.length === 2,
        JSON.stringify(vacated),
      );

      /* ② the seat handed to another pane, a new generation. */
      await page.evaluate(async ({ next }) => {
        window.__PANE__(next, "/r/main");
        window.__SEAT__ = { term: next, held: true, generation: 3 };
        await window.__LEDGER_MOVED__();
      }, { next: NEXT });
      const handed = await rows(page);
      ok(
        `② the seat handed to another pane: the worker stands under the pane that sits in it now, ${when}`,
        standsUnder(handed, WORKER, NEXT) && !standsUnder(handed, WORKER, LEAD) && isRoot(handed, LEAD) && handed.length === 3,
        JSON.stringify(handed),
      );

      /* ② the person takes the worker's pane over: it answers to no coordinator. */
      await page.evaluate(async () => {
        window.__LEDGER__[0].taken_over = true;
        await window.__LEDGER_MOVED__();
      });
      const taken = await rows(page);
      ok(
        `② the person took the worker's pane over: it stands as a root, under no coordinator, ${when}`,
        isRoot(taken, WORKER) && taken.length === 3,
        JSON.stringify(taken),
      );
      await page.evaluate(async () => {
        window.__LEDGER__[0].taken_over = false;
        await window.__LEDGER_MOVED__();
      });

      /* ② the seated coordinator's pane ends. */
      await page.evaluate(async ({ next }) => {
        const at = tabs.findIndex((tab) => tab.id === `tab-${next}`);
        if (at >= 0) tabs.splice(at, 1);
        window.__TELL__("term:exited", { term: next });
        await window.__SETTLE__();
      }, { next: NEXT });
      const ended = await rows(page);
      ok(
        `② the seated coordinator's pane ends: the worker is a root again, not lost, ${when}`,
        isRoot(ended, WORKER) && rowOf(ended, NEXT) === null && ended.length === 2,
        JSON.stringify(ended),
      );
    } finally {
      await page.close();
    }
  }

  /* ③ a pane the ledger holds no run of. */
  {
    const { page } = await openWindowTestPage(browser, origin, { faults });
    try {
      await standScene(page, { parented: true });
      await page.evaluate(async ({ helper, worker }) => {
        window.__PANE__(helper, "/r/main");
        paneParents.set(helper, worker);
        await window.__LEDGER_MOVED__();
      }, { helper: HELPER, worker: WORKER });
      const split = await rows(page);
      ok(
        "③ a pane the ledger holds no run of stands under the pane that opened it: a helper's split under its worker, two steps in",
        standsUnder(split, HELPER, WORKER) && rowOf(split, HELPER)?.depth === 2 && standsUnder(split, WORKER, LEAD) && split.length === 3,
        JSON.stringify(split),
      );
    } finally {
      await page.close();
    }
  }
}
