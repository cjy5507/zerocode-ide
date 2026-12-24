import { openWindowTestPage } from "./window-boot.mjs";

/* A sidebar row raises its worker's terminal on the stage (t-44057).
 *
 * On 2026-10-10 a person saw a working agent in the sidebar whose terminal was
 * not on the stage: the stage kept showing a plain shell, and clicking the row
 * changed nothing. Four paths can leave a living worker's pane where the stage
 * does not look for it. Each one is a scene here, and each scene opens a window
 * of its own.
 *
 *   a. The row was drawn under the checkout the worker stood in, and the ledger
 *      has since seated the worker in another checkout. The card has not
 *      repainted yet, so the row still names the old checkout. The click must
 *      follow the terminal, not the row.
 *   b. A restart. The ledger reseats the worker into a checkout whose pane file
 *      still holds a stored shell from before the restart. A visit to that
 *      checkout must raise the living worker, not the stored shell.
 *   c. A visit to the checkout already in front, after the stage lost its
 *      terminal. The ledger knows the living worker there. The visit must attach
 *      that worker and must not open a blank shell beside it.
 *
 * Every path is synthetic. Nothing here is a real project or a real pane. */

const CHECKOUT_B = "/tmp/t44057/wt-b";
const CHECKOUT_C = "/tmp/t44057/wt-c";
const WORKER = 9101;

/* Lets the window's own timers and frames run. */
const settle = (page, ms) =>
  page.evaluate((ms) => new Promise((done) => setTimeout(done, ms)), ms);

/* Counts the sidebar refreshes in flight from here on, so a scene waits for the ones a step left running to end
 * rather than for a time (review t-103290 N9). Every road calls the refresh by its global name, so the count sees
 * them all; `refreshesEnded` waits a frame at a time until none runs. */
const countRefreshes = (page) =>
  page.evaluate(() => {
    const own = window.refreshWorktrees;
    window.__REFRESHES__ = { own, running: 0 };
    window.refreshWorktrees = async (...args) => {
      window.__REFRESHES__.running += 1;
      try {
        return await own(...args);
      } finally {
        window.__REFRESHES__.running -= 1;
      }
    };
  });
const refreshesEnded = (page) =>
  page.evaluate(async () => {
    for (let frames = 0; frames < 300; frames += 1) {
      await window.__PAINTED__();
      if (window.__REFRESHES__.running === 0) return true;
    }
    return false;
  });
const stopCountingRefreshes = (page) =>
  page.evaluate(() => {
    window.refreshWorktrees = window.__REFRESHES__.own;
    delete window.__REFRESHES__;
  });

/* Adds checkout B to the catalog, so the sidebar draws its card, and answers the
 * pane file of B with `stored`. The ledger's answer for B is `lastSeat`. */
const addCheckoutB = (page, { stored = [], lastSeat } = {}) =>
  page.evaluate(({ CHECKOUT_B, stored, lastSeat }) => {
    const base = JSON.parse(JSON.stringify(projects));
    base[0].worktrees = base[0].worktrees.filter((one) => one.path !== CHECKOUT_B);
    base[0].worktrees.push({
      path: CHECKOUT_B,
      branch: "wt/t-44057/b",
      is_main: false,
      active: false,
      is_folder: false,
      ownership: "zerocode-managed",
      external_hidden: false,
    });
    window.__ANSWER__.project_catalog = () => base.map((project) => ({
      ...project,
      worktrees: project.worktrees.map((one) => ({ ...one, active: one.path === activeWorktreePath })),
    }));
    window.__ANSWER__.pane_layouts = ({ worktree }) =>
      (worktree === CHECKOUT_B ? JSON.parse(JSON.stringify(stored)) : []);
    window.__ANSWER__.save_pane_layouts = () => null;
    if (lastSeat !== undefined) {
      window.__ANSWER__.worktree_last_agent = ({ worktree }) =>
        (worktree === CHECKOUT_B ? lastSeat : null);
    }
  }, { CHECKOUT_B, stored, lastSeat });

/* The state a person sees: is the worker's terminal on the stage, and is it the
 * tab in front. */
const stageOf = (term) => ({
  active: activeWorktreePath,
  onStage: [...readingTerms()].includes(term),
  inFront: activeTabId === tabOfTerm(term)?.id,
  tabWorktree: tabOfTerm(term)?.worktree ?? null,
});

/* A scene's receipt: what a check printed, as one line. */
const receipt = (value) => JSON.stringify(value);

export async function testSidebarStage(browser, origin, ok) {
  // a. The row was drawn under A; the ledger has since seated the worker in B.
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    const scene = await page.evaluate(async ({ CHECKOUT_B, WORKER, stageOfSource }) => {
      const stage = eval(`(${stageOfSource})`);
      const settle = (ms) => new Promise((done) => setTimeout(done, ms));
      const A = activeWorktreePath;
      const shell = await openTermTab({ placement: "tab" });
      for (const handler of window.__LISTENERS__["term:worker"] ?? []) {
        handler({ payload: { parent: shell, term: WORKER, worktree: A, agent: "codex" } });
      }
      await settle(250);
      // The row the person sees, under the checkout in front.
      const row = document.querySelector(`.wt-agents[data-worktree-path="${A}"] .wt-agent[data-term="${WORKER}"]`);
      const drawnUnderA = row !== null;
      // The ledger seats the same worker in its own checkout. The card has not repainted yet.
      seatLedgerManagedTerm(WORKER, CHECKOUT_B, "codex");
      // The click lands on the row still showing A.
      const pressed = performance.now();
      row?.click();
      let elapsed = null;
      while (performance.now() - pressed < 3000) {
        if (stage(WORKER).onStage) {
          elapsed = Math.round(performance.now() - pressed);
          break;
        }
        await new Promise((done) => requestAnimationFrame(() => done()));
      }
      await settle(100);
      return { drawnUnderA, ms: elapsed, ...stage(WORKER) };
    }, { CHECKOUT_B, WORKER, stageOfSource: stageOf.toString() });
    ok(
      "a sidebar row whose worker the ledger moved to another checkout raises that worker's terminal on the stage",
      scene.drawnUnderA && scene.onStage && scene.inFront && scene.active === CHECKOUT_B && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
  }

  // a2. The worker moves again while the click's activation of B is still in flight: the ledger
  // seats it in C before B has finished coming to the front. The click must end where the terminal
  // stands when the activation returns, not where it stood when the click began (run-11955 m-44638).
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    const scene = await page.evaluate(async ({ CHECKOUT_B, CHECKOUT_C, WORKER, stageOfSource }) => {
      const stage = eval(`(${stageOfSource})`);
      const settle = (ms) => new Promise((done) => setTimeout(done, ms));
      const A = activeWorktreePath;
      // C beside B, through the same catalog answer the sidebar reads.
      const catalog = window.__ANSWER__.project_catalog;
      window.__ANSWER__.project_catalog = () => catalog().map((project) => ({
        ...project,
        worktrees: [...project.worktrees.filter((one) => one.path !== CHECKOUT_C), {
          path: CHECKOUT_C, branch: "wt/t-44057/c", is_main: false, active: activeWorktreePath === CHECKOUT_C,
          is_folder: false, ownership: "zerocode-managed", external_hidden: false,
        }],
      }));
      const layouts = window.__ANSWER__.pane_layouts;
      window.__ANSWER__.pane_layouts = (ask) => (ask.worktree === CHECKOUT_C ? [] : layouts(ask));
      await refreshWorktrees();
      const shell = await openTermTab({ placement: "tab" });
      for (const handler of window.__LISTENERS__["term:worker"] ?? []) {
        handler({ payload: { parent: shell, term: WORKER, worktree: A, agent: "codex" } });
      }
      await settle(250);
      const row = document.querySelector(`.wt-agents[data-worktree-path="${A}"] .wt-agent[data-term="${WORKER}"]`);
      seatLedgerManagedTerm(WORKER, CHECKOUT_B, "codex");
      // The first activation (A → B) is held open; the worker moves to C meanwhile.
      const paneFile = window.__ANSWER__.pane_layouts;
      let movedDuring = false;
      window.__ANSWER__.pane_layouts = async (ask) => {
        if (ask.worktree === CHECKOUT_B && !movedDuring) {
          movedDuring = true;
          seatLedgerManagedTerm(WORKER, CHECKOUT_C, "codex");
          await settle(50);
        }
        return paneFile(ask);
      };
      const pressed = performance.now();
      row?.click();
      let elapsed = null;
      while (performance.now() - pressed < 3000) {
        const now = stage(WORKER);
        if (now.onStage && now.active === CHECKOUT_C) {
          elapsed = Math.round(performance.now() - pressed);
          break;
        }
        await new Promise((done) => requestAnimationFrame(() => done()));
      }
      await settle(100);
      return { movedDuring, ms: elapsed, ...stage(WORKER) };
    }, { CHECKOUT_B, CHECKOUT_C, WORKER, stageOfSource: stageOf.toString() });
    ok(
      "a worker the ledger moves again while the click's activation is in flight ends on the stage of the checkout it stands in when the activation returns",
      scene.movedDuring && scene.onStage && scene.inFront && scene.active === CHECKOUT_C &&
        scene.tabWorktree === CHECKOUT_C && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
  }

  // a3. A worker that keeps moving: the ledger re-seats it during every activation. After the bounded
  // hops the click must not pick a tab whose checkout is not the one in front — it stops, selecting
  // nothing, rather than showing the wrong stage as if it were the worker's (run-11955 m-44652).
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    const scene = await page.evaluate(async ({ CHECKOUT_B, CHECKOUT_C, CHECKOUT_D, CHECKOUT_E, WORKER, stageOfSource }) => {
      const stage = eval(`(${stageOfSource})`);
      const settle = (ms) => new Promise((done) => setTimeout(done, ms));
      const A = activeWorktreePath;
      const extra = [CHECKOUT_C, CHECKOUT_D, CHECKOUT_E];
      const catalog = window.__ANSWER__.project_catalog;
      window.__ANSWER__.project_catalog = () => catalog().map((project) => ({
        ...project,
        worktrees: [...project.worktrees.filter((one) => !extra.includes(one.path)), ...extra.map((path, at) => ({
          path, branch: `wt/t-44057/${"cde"[at]}`, is_main: false, active: activeWorktreePath === path,
          is_folder: false, ownership: "zerocode-managed", external_hidden: false,
        }))],
      }));
      const layouts = window.__ANSWER__.pane_layouts;
      window.__ANSWER__.pane_layouts = (ask) => (extra.includes(ask.worktree) ? [] : layouts(ask));
      await refreshWorktrees();
      const shell = await openTermTab({ placement: "tab" });
      for (const handler of window.__LISTENERS__["term:worker"] ?? []) {
        handler({ payload: { parent: shell, term: WORKER, worktree: A, agent: "codex" } });
      }
      await settle(250);
      const row = document.querySelector(`.wt-agents[data-worktree-path="${A}"] .wt-agent[data-term="${WORKER}"]`);
      seatLedgerManagedTerm(WORKER, CHECKOUT_B, "codex");
      // Every activation the click awaits finds the worker gone one checkout further: B → C → D → E.
      const paneFile = window.__ANSWER__.pane_layouts;
      const next = { [CHECKOUT_B]: CHECKOUT_C, [CHECKOUT_C]: CHECKOUT_D, [CHECKOUT_D]: CHECKOUT_E };
      let moves = 0;
      window.__ANSWER__.pane_layouts = async (ask) => {
        if (next[ask.worktree]) {
          moves += 1;
          seatLedgerManagedTerm(WORKER, next[ask.worktree], "codex");
          await settle(30);
        }
        return paneFile(ask);
      };
      const activeBefore = activeTabId;
      row?.click();
      await settle(1500);
      const now = stage(WORKER);
      return { moves, ...now, activeTabId, activeBefore, selectedWrong: now.inFront && now.active !== now.tabWorktree };
    }, { CHECKOUT_B, CHECKOUT_C, CHECKOUT_D: "/tmp/t44057/wt-d", CHECKOUT_E: "/tmp/t44057/wt-e", WORKER, stageOfSource: stageOf.toString() });
    ok(
      "a worker that keeps moving while the click follows it is not shown as in front once the bounded hops run out — the click stops rather than selecting a tab of a checkout that is not on the stage",
      scene.moves >= 3 && scene.selectedWrong === false && scene.inFront === false && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
  }

  // a4. No row click at all: a plain visit of D (what a sidebar card or a project switch does) while the
  // ledger moves D's worker to E during the visit's own reads. The visit's restore chose D's living agent
  // before it awaited the stored layouts; it must ask again afterwards and not put a tab of E in front
  // (run-11955 m-44711).
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    const scene = await page.evaluate(async ({ CHECKOUT_B, CHECKOUT_C, WORKER, stageOfSource }) => {
      const stage = eval(`(${stageOfSource})`);
      const settle = (ms) => new Promise((done) => setTimeout(done, ms));
      const A = activeWorktreePath;
      const catalog = window.__ANSWER__.project_catalog;
      window.__ANSWER__.project_catalog = () => catalog().map((project) => ({
        ...project,
        worktrees: [...project.worktrees.filter((one) => one.path !== CHECKOUT_C), {
          path: CHECKOUT_C, branch: "wt/t-44057/c", is_main: false, active: activeWorktreePath === CHECKOUT_C,
          is_folder: false, ownership: "zerocode-managed", external_hidden: false,
        }],
      }));
      const layouts = window.__ANSWER__.pane_layouts;
      window.__ANSWER__.pane_layouts = (ask) => (ask.worktree === CHECKOUT_C ? [] : layouts(ask));
      await refreshWorktrees();
      const shell = await openTermTab({ placement: "tab" });
      for (const handler of window.__LISTENERS__["term:worker"] ?? []) {
        handler({ payload: { parent: shell, term: WORKER, worktree: A, agent: "codex" } });
      }
      await settle(250);
      // The worker stands in B. The visit of B reads B's pane file; while that read is open, the ledger
      // moves the worker to C.
      seatLedgerManagedTerm(WORKER, CHECKOUT_B, "codex");
      const paneFile = window.__ANSWER__.pane_layouts;
      let movedDuring = false;
      window.__ANSWER__.pane_layouts = async (ask) => {
        if (ask.worktree === CHECKOUT_B && !movedDuring) {
          movedDuring = true;
          seatLedgerManagedTerm(WORKER, CHECKOUT_C, "codex");
          await settle(50);
        }
        return paneFile(ask);
      };
      await activateWorktree(CHECKOUT_B);
      await settle(150);
      const now = stage(WORKER);
      const front = tabs.find((held) => held.id === activeTabId) ?? null;
      return { movedDuring, ...now, frontWorktree: front?.worktree ?? null, frontIsWorker: front?.id === tabOfTerm(WORKER)?.id };
    }, { CHECKOUT_B, CHECKOUT_C, WORKER, stageOfSource: stageOf.toString() });
    ok(
      "a plain visit whose worker the ledger moves away during the visit's own reads does not put that worker's tab in front — the restore asks again which tab still stands in the checkout",
      scene.movedDuring && scene.active === CHECKOUT_B && scene.frontIsWorker === false &&
        (scene.frontWorktree === null || scene.frontWorktree === CHECKOUT_B) && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
  }

  // b. After a restart: a stored shell in B, and the ledger has reseated the worker into B.
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page, { stored: [{ id: 1, root: { type: "leaf" } }] });
    const scene = await page.evaluate(async ({ CHECKOUT_B, WORKER, stageOfSource }) => {
      const stage = eval(`(${stageOfSource})`);
      const settle = (ms) => new Promise((done) => setTimeout(done, ms));
      const shell = await openTermTab({ placement: "tab" });
      for (const handler of window.__LISTENERS__["term:worker"] ?? []) {
        handler({ payload: { parent: shell, term: WORKER, worktree: CHECKOUT_B, agent: "codex" } });
      }
      await settle(250);
      // The person visits B from its workspace row.
      await activateWorktree(CHECKOUT_B);
      await settle(400);
      const visit = stage(WORKER);
      // Living agent panes in B, and how many of them the stage shows.
      const living = [...paneAgents.keys()].filter((term) => tabOfTerm(term)?.worktree === CHECKOUT_B);
      const shown = living.filter((term) => [...readingTerms()].includes(term));
      // Then the row, as the person would click it.
      document.querySelector(`.wt-agent[data-term="${WORKER}"]`)?.click();
      await settle(300);
      return { visit, living: living.length, shown: shown.length, afterRow: stage(WORKER) };
    }, { CHECKOUT_B, WORKER, stageOfSource: stageOf.toString() });
    ok(
      "a visit to a checkout whose living ledger worker sits beside a stored shell raises the worker, not the shell",
      scene.visit.onStage && scene.visit.inFront && scene.living === 1 && scene.shown === 1 && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
    ok(
      "a row click after a restart seat raises the reseated worker's terminal",
      scene.afterRow.onStage && scene.afterRow.inFront && faults.length === 0,
      receipt({ afterRow: scene.afterRow, faults: faults.length }),
    );
  }

  // b2. Two conversations and a chat page in B. The one pressed is the only one the stage shows on the way, from the
  //     sidebar's row, the conversation list's, a notification, ⌘J's recent places, an automation run by hand and a
  //     followed pane; the list's row also chooses the pressed pane beside another; coming back to B shows the one
  //     that stood there; a row's right click opens no terminal menu — it named a pane of B and closed the one in front
  //     (2026-12-24).
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    const scene = await page.evaluate(async ({ CHECKOUT_B, WORKER }) => {
      const settle = (ms) => new Promise((done) => setTimeout(done, ms));
      const A = activeWorktreePath;
      const OTHER = WORKER + 1;
      const shell = await openTermTab({ placement: "tab" });
      for (const term of [WORKER, OTHER]) {
        for (const handler of window.__LISTENERS__["term:worker"] ?? []) {
          handler({ payload: { parent: shell, term, worktree: CHECKOUT_B, agent: "codex" } });
        }
      }
      await settle(250);
      await activateWorktree(CHECKOUT_B);
      await settle(300);
      const fronts = [];
      const own = window.setActiveTab;
      const nameOf = (id) => tabs.find((held) => held.id === id)?.term ?? id;
      window.setActiveTab = (id) => { fronts.push(nameOf(id)); return own(id); };
      const inB = async (go) => {
        await activateWorktree(A);
        await settle(200);
        fronts.length = 0;
        await go();
        await settle(400);
        return { shown: [...new Set(fronts)], front: nameOf(activeTabId) };
      };
      const fromRow = await inB(() => document.querySelector(`.wt-agent[data-term="${OTHER}"]`)?.click());
      const back = await inB(() => activateWorktree(CHECKOUT_B));
      const fromList = await inB(() => openPaneFromBoard(WORKER));
      const fromBell = await inB(() => Promise.all((window.__LISTENERS__["notify:activate"] ?? [])
        .map((hear) => hear({ payload: { worktree: CHECKOUT_B, term: OTHER } }))));
      const fromRecent = await inB(() => reopenRecentPlace({ kind: "pane", id: tabOfTerm(WORKER).id }));
      const fromRun = await inB(() => adoptAutomationRun({ term: OTHER }, { focus: true }));
      const fromFollow = await inB(() => goWithFollowedPane(WORKER, CHECKOUT_B));
      const pair = tabOfTerm(WORKER);
      const BESIDE = WORKER + 5;
      tileTermPane(pair, BESIDE, { agent: "codex" }, "right", true, WORKER);
      setActivePane(pair, WORKER);
      await openPaneFromBoard(BESIDE);
      const beside = activePaneOf(pair) === BESIDE;
      // Each road to the pane an enlarged neighbour hides, with the pane it leaves active and what still fills the tab.
      const covered = [];
      for (const go of [() => openPaneFromBoard(BESIDE), () => focusAgentPane(CHECKOUT_B, pair.id, BESIDE),
        () => adoptAutomationRun({ term: BESIDE }, { focus: true })]) {
        togglePaneExpanded(pair, WORKER);
        await go();
        covered.push([activePaneOf(pair), expandedPaneOf(pair)]);
      }
      const ASIDE = WORKER + 9;
      detachedAgents.set(ASIDE, CHECKOUT_B);
      await activateWorktree(A);
      pressTeamSeat({ term: ASIDE });
      await settle(400);
      const seat = activeWorktreePath === CHECKOUT_B && tabOfTerm(ASIDE)?.worktree === CHECKOUT_B;
      window.__ANSWER__.wire_log = () => ({
        found: true, skipped: false, next: 0, turns: [], asks: [], live: [], status: "idle", agent: "codex",
        protocol: "app-server", models: [], modes: [], commands: [], tasks: [], steer: true, session: "wire-b",
      });
      const WIRE = await openWirePage("codex", CHECKOUT_B, { attached: { id: 9103, session: "wire-b", protocol: "app-server" } });
      const fromWire = await inB(() => openChatRow({ kind: "wire", key: "wire:wire-b", tabId: WIRE, tabWorktree: CHECKOUT_B }));
      window.setActiveTab = own;
      await activateWorktree(A);
      setActiveTab(tabOfTerm(shell).id);
      await settle(200);
      const row = document.createElement("div");
      row.dataset.term = String(OTHER);
      el("chat-list").append(row);
      row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 60, clientY: 60 }));
      await settle(50);
      const menu = { shown: !el("term-menu").hidden, active: tabOfTerm(shell).activePane === shell };
      row.remove();
      closeTermMenu();
      return { WORKER, OTHER, WIRE, fromRow, back, fromList, fromBell, fromRecent, fromRun, fromFollow, beside, covered, BESIDE, seat, fromWire, menu };
    }, { CHECKOUT_B, WORKER });
    ok(
      "a pressed conversation is the only one its workspace puts on the stage, and a return shows the one that stood there",
      receipt(scene.fromRow) === receipt({ shown: [scene.OTHER], front: scene.OTHER }) &&
        scene.back.front === scene.OTHER &&
        receipt(scene.fromList) === receipt({ shown: [scene.WORKER], front: scene.WORKER }) &&
        receipt(scene.fromBell) === receipt({ shown: [scene.OTHER], front: scene.OTHER }) &&
        receipt(scene.fromRecent) === receipt({ shown: [scene.WORKER], front: scene.WORKER }) &&
        receipt(scene.fromRun) === receipt({ shown: [scene.OTHER], front: scene.OTHER }) &&
        receipt(scene.fromFollow) === receipt({ shown: [scene.WORKER], front: scene.WORKER }) &&
        receipt(scene.fromWire) === receipt({ shown: [scene.WIRE], front: scene.WIRE }) && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
    ok("a conversation picked from the list is the pane the keyboard goes to, also beside another in one tab", scene.beside, receipt(scene));
    ok("an enlarged pane gives its room back to the one the person picks behind it",
      scene.covered.length === 3 && scene.covered.every(([active, enlarged]) => active === scene.BESIDE && enlarged === null), receipt(scene));
    ok("a leader's agent put aside comes back in its own workspace, not in the one the person stood in", scene.seat, receipt(scene));
    ok(
      "a right click on a conversation's row opens no terminal menu and leaves the pane in front its own",
      !scene.menu.shown && scene.menu.active,
      receipt(scene.menu),
    );
  }

  // c. The checkout is in front, the stage lost its terminal, and the ledger names the living worker.
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    await page.evaluate(async (CHECKOUT_B) => { await activateWorktree(CHECKOUT_B); }, CHECKOUT_B);
    await settle(page, 200);
    // The ledger now knows a living worker in B, which has no tab yet.
    await addCheckoutB(page, { lastSeat: { agent: "codex", sleeping: false, term: WORKER } });
    await page.evaluate((CHECKOUT_B) => {
      activeTabId = null;
      for (const held of tabs.filter((one) => one.worktree === CHECKOUT_B)) dropTab(held.id);
    }, CHECKOUT_B);
    await settle(page, 100);
    const scene = await page.evaluate(async ({ CHECKOUT_B, WORKER, stageOfSource }) => {
      const stage = eval(`(${stageOfSource})`);
      const settle = (ms) => new Promise((done) => setTimeout(done, ms));
      const before = window.__NEXT_TERM__ ?? 0;
      // Ten visits to the checkout in front.
      for (let visit = 0; visit < 10; visit += 1) await activateWorktree(CHECKOUT_B);
      await settle(300);
      return { blankShells: (window.__NEXT_TERM__ ?? 0) - before, ...stage(WORKER) };
    }, { CHECKOUT_B, WORKER, stageOfSource: stageOf.toString() });
    ok(
      "a visit to the checkout in front attaches the ledger's living worker and opens no blank shell",
      scene.onStage && scene.inFront && scene.blankShells === 0 && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
  }

  // d. A removal whose refresh a newer one overtakes still lands on this project's main (review t-102958 #6).
  //    The overtaken refresh answers `[]` — the newer one draws the list — and the landing used to read that
  //    answer, find no main and leave the stage on the checkout just removed.
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    await countRefreshes(page);
    await page.evaluate(async (CHECKOUT_B) => { await activateWorktree(CHECKOUT_B); }, CHECKOUT_B);
    // The refreshes the visit left running end before the removal's scene: one still running would take the scene's
    // first answer, and the removal would land without ever being overtaken.
    const quiet = await refreshesEnded(page);
    await stopCountingRefreshes(page);
    const scene = await page.evaluate(async (CHECKOUT_B) => {
      const main = projects[0].worktrees.find((one) => one.is_main)?.path ?? null;
      const answered = window.__ANSWER__.project_catalog;
      // The catalog after the removal: B is gone. Its first read starts a newer refresh, which overtakes it.
      let overtaken = false;
      let answers = 0;
      window.__ANSWER__.project_catalog = (...args) => {
        answers += 1;
        if (!overtaken) {
          overtaken = true;
          void refreshWorktrees();
        }
        return answered(...args).map((project) => ({
          ...project,
          worktrees: project.worktrees.filter((one) => one.path !== CHECKOUT_B),
        }));
      };
      const landed = [];
      const activate = window.activateWorktree;
      window.activateWorktree = async (worktree) => { landed.push(worktree.path); };
      try {
        await finishWorktreeRemoval({ path: CHECKOUT_B, active: true }, null);
      } finally {
        window.activateWorktree = activate;
        window.__ANSWER__.project_catalog = answered;
      }
      return { main, overtaken, answers, landed };
    }, CHECKOUT_B);
    ok(
      "a removal whose refresh a newer one overtook still lands on this project's main",
      quiet && scene.main !== null && scene.overtaken && scene.answers >= 2 &&
        JSON.stringify(scene.landed) === JSON.stringify([scene.main]) && faults.length === 0,
      receipt({ ...scene, quiet, faults: faults.length }),
    );
  }

  // e. A removal whose project no longer holds its main lands nowhere — never on another project's main (review
  //    t-103290 N5). The removed checkout's project leaves the list with it; the first project's main is a
  //    stranger's repository, and the refresh has already cleared the stage of the checkout just removed.
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    const scene = await page.evaluate(async () => {
      const OTHER = "/tmp/t44057/other";
      const OTHER_B = "/tmp/t44057/other-b";
      const base = JSON.parse(JSON.stringify(projects));
      const first = base[0].worktrees.find((one) => one.is_main)?.path ?? null;
      const row = (path, is_main) => ({
        path, branch: is_main ? "main" : "wt/t-103504/other-b", is_main, active: false, is_folder: false,
        ownership: "zerocode-managed", external_hidden: false,
      });
      const other = { ...base[0], name: "other", path: OTHER, worktrees: [row(OTHER, true), row(OTHER_B, false)] };
      const answered = window.__ANSWER__.project_catalog;
      window.__ANSWER__.project_catalog = () => [...base, other];
      await refreshWorktrees();
      const home = projectOfWorktree(OTHER_B)?.path ?? null;
      // The removal's catalog: the other project left the list with the checkout.
      window.__ANSWER__.project_catalog = () => base;
      const landed = [];
      const activate = window.activateWorktree;
      window.activateWorktree = async (worktree) => { landed.push(worktree.path); };
      try {
        await finishWorktreeRemoval({ path: OTHER_B, active: true }, null);
      } finally {
        window.activateWorktree = activate;
        window.__ANSWER__.project_catalog = answered;
      }
      return { first, home, landed, listed: projects.map((project) => project.path) };
    });
    ok(
      "a removal whose project no longer holds its main lands nowhere, not on another project's main",
      scene.first !== null && scene.home === "/tmp/t44057/other" && scene.landed.length === 0 &&
        !scene.listed.includes("/tmp/t44057/other") && faults.length === 0,
      receipt({ ...scene, faults: faults.length }),
    );
  }

  // f. A removal whose row another refresh took out before `home` was read lands on the main the backend made active
  //    (review t-103588 M1). The backend re-roots the window on the removed checkout's own main before the window
  //    hears of the removal; a refresh in between drops the row and marks that main active, so the removal no longer
  //    knows which project it belonged to. Landing nowhere left the stage without a tab while the sidebar painted the
  //    main as active.
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    await countRefreshes(page);
    await page.evaluate(async (CHECKOUT_B) => { await activateWorktree(CHECKOUT_B); }, CHECKOUT_B);
    const quiet = await refreshesEnded(page);
    await stopCountingRefreshes(page);
    const scene = await page.evaluate(async (CHECKOUT_B) => {
      const main = projects[0].worktrees.find((one) => one.is_main)?.path ?? null;
      // The main holds no tab of its own — the person works in B — so nothing on the stage stands in for a landing.
      for (const held of tabs.filter((one) => one.worktree === main)) dropTab(held.id);
      const answered = window.__ANSWER__.project_catalog;
      // The backend's catalog after the removal: B is gone and its project's main is the active checkout.
      window.__ANSWER__.project_catalog = (...args) => answered(...args).map((project) => ({
        ...project,
        worktrees: project.worktrees
          .filter((one) => one.path !== CHECKOUT_B)
          .map((one) => ({ ...one, active: one.path === main })),
      }));
      // Another refresh draws that list before the removal reads which project B belonged to.
      await refreshWorktrees();
      const home = projectOfWorktree(CHECKOUT_B)?.path ?? null;
      try {
        await finishWorktreeRemoval({ path: CHECKOUT_B, active: true }, null);
        await window.__PAINTED__();
      } finally {
        window.__ANSWER__.project_catalog = answered;
      }
      const front = tabs.find((held) => held.id === activeTabId);
      return { main, home, active: activeWorktreePath, front: front ? { kind: front.kind, worktree: front.worktree } : null };
    }, CHECKOUT_B);
    ok(
      "a removal whose row another refresh already took out lands on the main the backend made active, with its terminal in front",
      quiet && scene.main !== null && scene.home === null && scene.active === scene.main &&
        scene.front?.worktree === scene.main && faults.length === 0,
      receipt({ ...scene, quiet, faults: faults.length }),
    );
  }

  // g. A file with unsaved typing is in front, and the person goes to B by its row, then by ⌘J's recent places.
  //    「버리고 닫기」 answers that move: the tab that takes the file's place is no new pick, and read as one it
  //    superseded the move — the file closed and the person stayed where they were (2026-12-24).
  {
    const { page, faults } = await openWindowTestPage(browser, origin);
    await addCheckoutB(page);
    const A = await page.evaluate(async (CHECKOUT_B) => {
      const A = activeWorktreePath;
      window.__ANSWER__.read_text_file = () => ({ text: "saved", version: "1" });
      // A window opens with its projects folded, and a folded project draws no rows to press.
      closedProjects.delete(activeProjectPath);
      await activateWorktree(CHECKOUT_B);
      return A;
    }, CHECKOUT_B);
    await settle(page, 300);
    const inB = await page.evaluate((CHECKOUT_B) =>
      tabs.find((tab) => tab.worktree === CHECKOUT_B && tab.kind === "term")?.id ?? null, CHECKOUT_B);
    const leaves = async (go) => {
      await page.evaluate(async (A) => {
        await activateWorktree(A);
        await openFile("notes.txt");
        currentTab().draft = "typed and not saved";
      }, A);
      await go();
      await page.click("#save-drop");
      await settle(page, 400);
      return page.evaluate(() => ({ at: activeWorktreePath, file: tabs.some((tab) => tab.path === "notes.txt") }));
    };
    const byRow = await leaves(() => page.click(`#worktrees .wt-row[data-worktree-path="${CHECKOUT_B}"]`));
    const byRecent = await leaves(() => page.evaluate((id) => { void reopenRecentPlace({ kind: "pane", id }); }, inB));
    ok(
      "a file whose unsaved typing is dropped on the way to another workspace closes, and the person arrives there",
      inB !== null && [byRow, byRecent].every((one) => one.at === CHECKOUT_B && !one.file) && faults.length === 0,
      receipt({ inB, byRow, byRecent, faults: faults.length }),
    );
  }
}
