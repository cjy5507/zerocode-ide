import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { chromium, createWindowServer, openWindowTestPage } from "./window-boot.mjs";

export async function testStartupProjects(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await page.waitForFunction(() => startupProjectFoldsReady && projectsRead);
    const cold = await page.evaluate(async () => {
      const states = ["working", "needs-attention", "done", "idle"];
      const catalog = states.map((state) => ({ name: state, path: `/restart/${state}`,
        worktrees: [{ path: `/restart/${state}`, branch: "main", is_main: true, is_folder: false, active: state === "working" }] }));
      window.__ANSWER__.project_catalog = () => catalog;
      sidebarGroupBy = "repo";
      startupProjectFoldsReady = false;
      startupFoldProjects.clear(); closedProjects.clear(); projectsRead = false;
      await refreshWorktrees();
      states.forEach((state, index) => {
        const term = 9701 + index;
        mountTermTab(term, { agent: "codex", worktree: `/restart/${state}` }, { placement: "tab", focus: false });
        paneAgents.set(term, "codex"); hookStates.set(term, state);
      });
      paintWorktreeAgents();
      return { closed: [...closedProjects].sort(), headers: document.querySelectorAll(".proj-row[data-project-path]").length };
    });
    ok("startup keeps project headers and initially folds their contents while live state is being restored",
      cold.closed.length === 4 && cold.headers === 4, JSON.stringify(cold));
    await page.evaluate(() => { startupProjectFoldsReady = true; paintWorktreeAgents(); });
    await page.waitForFunction(() => document.querySelector('.proj[data-project-path="/restart/working"] .wt-row'));
    const restored = await page.evaluate(() => ({
      open: [...document.querySelectorAll(".proj[data-project-path]")]
        .filter((node) => !node.querySelector(".proj-children").hidden).map((node) => node.dataset.projectPath).sort(),
      collapsedRows: document.querySelectorAll('.proj[data-project-path="/restart/done"] .wt-row, .proj[data-project-path="/restart/idle"] .wt-row').length,
    }));
    ok("only working and attention projects expand; ended and idle projects remain like a folded folder",
      restored.open.join() === "/restart/needs-attention,/restart/working" && restored.collapsedRows === 0, JSON.stringify(restored));
    await page.click('.proj-row[data-project-path="/restart/done"]');
    await page.waitForSelector('.proj[data-project-path="/restart/done"] .wt-row');
    await page.click('.proj-row[data-project-path="/restart/working"]');
    await page.evaluate(async () => { paintWorktreeAgents(); await refreshWorktrees(); });
    const choices = await page.evaluate(() => ({ doneOpen: !closedProjects.has("/restart/done"),
      workingClosed: closedProjects.has("/restart/working"), retained: projects.length }));
    ok("manual opening and closing wins over later live updates without removing projects",
      choices.doneOpen && choices.workingClosed && choices.retained === 4, JSON.stringify(choices));
    // The click left the pointer over the list: a project unfolding under it would slide the header being aimed at
    // (2026-11-09, 「휠 위치 네비바의 위치가 고정이 안 됨」), so the reveal waits for the pointer to leave the list.
    await page.evaluate(() => { hookStates.set(9704, "working"); paintWorktreeAgents(); });
    const heldUnderPointer = await page.evaluate(
      () => !document.querySelector('.proj[data-project-path="/restart/idle"] .wt-row'));
    const viewport = page.viewportSize();
    await page.mouse.move(viewport.width - 8, Math.round(viewport.height / 2));
    await page.waitForSelector('.proj[data-project-path="/restart/idle"] .wt-row');
    ok("a late live restore can reveal a project the person has not folded manually, once the pointer leaves the list",
      heldUnderPointer && await page.locator('.proj[data-project-path="/restart/idle"] .proj-children').isVisible());

    // Header dblclick contract (REVIEW-nav item 5): first click keeps header DOM intact across refreshWorktrees(),
    // and dblclick opens the project's main worktree rather than a secondary active worktree.
    const dblHeader = await page.evaluate(async () => {
      const mainPath = "/restart/multi";
      const featPath = "/restart/multi-wt";
      const catalog = [
        {
          name: "multi",
          path: mainPath,
          worktrees: [
            { path: mainPath, branch: "main", is_main: true, is_folder: false, active: false },
            { path: featPath, branch: "feat", is_main: false, is_folder: false, active: true },
          ],
        },
      ];
      window.__ANSWER__.project_catalog = () => catalog;
      const selected = [];
      const priorSelect = window.__ANSWER__.set_active_worktree;
      window.__ANSWER__.set_active_worktree = (args) => {
        selected.push(args?.path);
        for (const wt of catalog[0].worktrees) wt.active = wt.path === args?.path;
        return priorSelect ? priorSelect(args) : "main";
      };
      sidebarGroupBy = "repo";
      closedProjects.clear();
      await refreshWorktrees();
      const headerBefore = document.querySelector(`.proj-row[data-project-path="${mainPath}"]`);
      headerBefore?.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
      await new Promise((done) => setTimeout(done, 80));
      const sameNodeAfterFirstClick = Boolean(headerBefore?.isConnected)
        && document.querySelector(`.proj-row[data-project-path="${mainPath}"]`) === headerBefore;
      headerBefore?.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 2 }));
      headerBefore?.dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true }));
      await new Promise((done) => setTimeout(done, 80));
      if (priorSelect) window.__ANSWER__.set_active_worktree = priorSelect;
      else delete window.__ANSWER__.set_active_worktree;
      return { sameNodeAfterFirstClick, activatedPath: selected[0] ?? activeWorktreePath, mainPath };
    });
    ok(
      "project header keeps its DOM node across the first click and opens the main worktree on dblclick",
      dblHeader.sameNodeAfterFirstClick && dblHeader.activatedPath === dblHeader.mainPath,
      JSON.stringify(dblHeader),
    );

    // The same double click with a resting project in the list, pressed on the header's real chevron (nav-195
    // review #5). The first press folds the project: no node may leave the list, the header keeps the focus the
    // press gave it, and the double click reaches the node the first click reached and opens the main worktree.
    const restingSetup = await page.evaluate(async () => {
      const busy = "/restart/busy";
      const catalog = [
        { name: "busy", path: busy, worktrees: [
          { path: busy, branch: "main", is_main: true, is_folder: false, active: false },
          { path: `${busy}-wt`, branch: "feat", is_main: false, is_folder: false, active: true },
        ] },
        { name: "rest", path: "/restart/rest", worktrees: [
          { path: "/restart/rest", branch: "main", is_main: true, is_folder: false, active: false },
        ] },
      ];
      window.__ANSWER__.project_catalog = () => catalog;
      const state = { selected: [], prior: window.__ANSWER__.set_active_worktree, removed: 0, targets: [] };
      window.__RESTING__ = state;
      window.__ANSWER__.set_active_worktree = (args) => {
        state.selected.push(args?.path);
        for (const project of catalog) for (const wt of project.worktrees) wt.active = wt.path === args?.path;
        return state.prior ? state.prior(args) : "main";
      };
      sidebarGroupBy = "repo";
      startupProjectFoldsReady = true;
      restingProjectsOpen = false;
      closedProjects.clear(); handFoldedProjects.clear(); startupFoldProjects.clear();
      closedProjects.add("/restart/rest");
      await refreshWorktrees();
      new MutationObserver((records) => {
        for (const record of records) state.removed += record.removedNodes.length;
      }).observe(worktreeList, { childList: true });
      for (const type of ["click", "dblclick"]) {
        document.addEventListener(type, (event) => state.targets.push({ type, node: event.target }), true);
      }
      return { resting: Boolean(document.querySelector(".proj-resting")) };
    });
    const busyHeader = '.proj-row[data-project-path="/restart/busy"]';
    await page.hover(busyHeader);
    await page.waitForTimeout(250);
    const twist = await page.locator(`${busyHeader} .project-twist`).boundingBox();
    await page.mouse.move(twist.x + twist.width / 2, twist.y + twist.height / 2);
    await page.mouse.down({ clickCount: 1 });
    const focusAtPress = await page.evaluate((selector) => document.activeElement?.matches(selector) === true, busyHeader);
    await page.mouse.up({ clickCount: 1 });
    await page.waitForFunction(() => closedProjects.has("/restart/busy")
      && document.querySelector('.proj[data-project-path="/restart/busy"] .proj-children')?.hidden === true);
    await page.waitForTimeout(80);
    const afterFirst = await page.evaluate((selector) => ({
      removed: window.__RESTING__.removed, focused: document.activeElement?.matches(selector) === true,
    }), busyHeader);
    await page.mouse.down({ clickCount: 2 });
    await page.mouse.up({ clickCount: 2 });
    await page.waitForTimeout(120);
    const restingDouble = await page.evaluate(() => {
      const state = window.__RESTING__;
      const first = state.targets.find((one) => one.type === "click")?.node ?? null;
      const second = state.targets.find((one) => one.type === "dblclick")?.node ?? null;
      if (state.prior) window.__ANSWER__.set_active_worktree = state.prior;
      else delete window.__ANSWER__.set_active_worktree;
      return {
        sameTarget: Boolean(first) && first === second && first.isConnected,
        first: first?.nodeName ?? null, second: second?.nodeName ?? null,
        opened: state.selected[0] ?? activeWorktreePath,
      };
    });
    const restingSeen = JSON.stringify({ ...restingSetup, focusAtPress, ...afterFirst, ...restingDouble });
    ok("with a resting project listed, folding a project by its chevron leaves every node of the list in place",
      restingSetup.resting && afterFirst.removed === 0, restingSeen);
    ok("the folded project's header keeps the focus its first press gave it",
      focusAtPress && afterFirst.focused, restingSeen);
    ok("the double click on the chevron reaches the node the first click reached and opens the main worktree",
      restingDouble.sameTarget && restingDouble.opened === "/restart/busy", restingSeen);

    // A resting project's own header, pressed twice where it stands with the resting line open (nav-195 R3 #5). The
    // first press unfolds it: it leaves the resting line for the end of the projects at work, and in a list too short
    // to scroll nothing holds it under the hand, so the second press lands on whatever rose into its place. The
    // double click still opens the pressed project's main worktree, and no other project's.
    const pressProject = async (resting, pressed, hideMain, beforeSecond) => {
      await page.mouse.move(page.viewportSize().width - 8, Math.round(page.viewportSize().height / 2));
      const setup = await page.evaluate(async ({ resting, hideMain }) => {
        const catalog = [
          { name: "busy", path: "/press/busy", worktrees: [
            { path: "/press/busy", branch: "main", is_main: true, is_folder: false, active: false },
            { path: "/press/busy-wt", branch: "feat", is_main: false, is_folder: false, active: true },
          ] },
          ...resting.map((name) => ({ name, path: `/press/${name}`, worktrees: [
            { path: `/press/${name}`, branch: "main", is_main: true, is_folder: false, active: false },
          ] })),
        ];
        window.__ANSWER__.project_catalog = () => catalog;
        const state = { selected: [], prior: window.__ANSWER__.set_active_worktree, hidMain: hideDefaultBranchWorkspaces };
        window.__PRESS__ = state;
        window.__ANSWER__.set_active_worktree = (args) => {
          state.selected.push(args?.path);
          for (const project of catalog) for (const wt of project.worktrees) wt.active = wt.path === args?.path;
          return state.prior ? state.prior(args) : "main";
        };
        // With the main checkouts hidden an unfolded resting project draws no row under its header, so the header
        // of the resting project above it lands exactly where it stood.
        hideDefaultBranchWorkspaces = hideMain;
        sidebarGroupBy = "repo";
        startupProjectFoldsReady = true;
        restingProjectsOpen = true;
        closedProjects.clear(); handFoldedProjects.clear(); startupFoldProjects.clear();
        for (const name of resting) closedProjects.add(`/press/${name}`);
        await refreshWorktrees();
        const scroller = worktreeList.closest(".sidebar-scroll");
        return { line: document.querySelector(".proj-resting")?.getAttribute("aria-expanded") ?? null,
          scrolls: scroller.scrollHeight > scroller.clientHeight };
      }, { resting, hideMain });
      const header = `.proj-row[data-project-path="/press/${pressed}"]`;
      const headerBox = await page.locator(header).boundingBox();
      const folded = await page.locator(header).getAttribute("aria-expanded") === "false";
      const box = await page.locator(`${header} .proj-name`).boundingBox();
      const at = { x: Math.round(box.x + box.width / 2), y: Math.round(box.y + box.height / 2) };
      await page.mouse.move(at.x, at.y);
      await page.mouse.down({ clickCount: 1 });
      await page.mouse.up({ clickCount: 1 });
      await page.waitForFunction(({ header, folded }) =>
        document.querySelector(header)?.getAttribute("aria-expanded") === String(folded), { header, folded });
      await page.waitForTimeout(80);
      const between = await page.evaluate(({ selector, headerBox, at }) => {
        const under = document.elementFromPoint(at.x, at.y);
        const header = document.querySelector(selector);
        const bounds = header.getBoundingClientRect();
        return {
          stayed: bounds.x === headerBox.x && bounds.y === headerBox.y,
          moved: !header.contains(under),
          under: under?.closest(".proj-row[data-project-path]")?.dataset.projectPath
            ?? under?.closest(".wt-row[data-worktree-path]")?.dataset.worktreePath
            ?? (under?.closest(".proj-resting") ? "resting line" : under?.className || under?.nodeName || null),
          lineLeft: Boolean(document.querySelector(".proj-resting")),
        };
      }, { selector: header, headerBox, at });
      if (beforeSecond) await beforeSecond(at);
      await page.mouse.down({ clickCount: 2 });
      await page.mouse.up({ clickCount: 2 });
      await page.waitForTimeout(120);
      const after = await page.evaluate(() => {
        const state = window.__PRESS__;
        const editor = !wtEditScrim.hidden;
        if (editor) setWorktreeEditor(null);
        if (state.prior) window.__ANSWER__.set_active_worktree = state.prior;
        else delete window.__ANSWER__.set_active_worktree;
        hideDefaultBranchWorkspaces = state.hidMain;
        restingProjectsOpen = false;
        return { opened: state.selected, editor };
      });
      return {
        moved: between.moved,
        stayed: between.stayed,
        openedOnly: (name) => setup.line === "true" && !setup.scrolls && !after.editor
          && after.opened.length > 0 && after.opened.every((path) => path === `/press/${name}`),
        seen: JSON.stringify({ pressed, ...setup, ...between, ...after }),
      };
    };
    const ofThree = await pressProject(["rest-a", "rest-b", "rest-c"], "rest-c", true);
    ok("a resting project's header double-clicked where it stood opens its own main worktree, not the resting project that rose into its place",
      ofThree.moved && ofThree.openedOnly("rest-c"), ofThree.seen);
    const alone = await pressProject(["rest-only"], "rest-only", false);
    ok("the only resting project's header double-clicked where it stood opens its main worktree while the resting line goes",
      alone.moved && alone.openedOnly("rest-only"), alone.seen);

    const moveToRestA = () => page.hover('.proj-row[data-project-path="/press/rest-a"] .proj-name');
    const stationary = await pressProject(["rest-a"], "busy", true, moveToRestA);
    const moved = await pressProject(["rest-a", "rest-b", "rest-c"], "rest-c", true, moveToRestA);
    ok("moving the pointer to another header opens that project, whether the first header stayed or moved",
      stationary.stayed && stationary.openedOnly("rest-a") && moved.moved && moved.openedOnly("rest-a"),
      `${stationary.seen}\n${moved.seen}`);

    const fromOutside = await pressProject(["rest-a", "rest-b", "rest-c"], "rest-c", true, async (at) => {
      const outside = { x: page.viewportSize().width - 8, y: Math.round(page.viewportSize().height / 2) };
      const inList = await page.evaluate(({ x, y }) => worktreeList.contains(document.elementFromPoint(x, y)), outside);
      if (inList) throw new Error("The new first click needs to land outside the worktree list");
      await page.mouse.click(outside.x, outside.y);
      await page.mouse.move(at.x, at.y);
    });
    ok("a double click that starts outside the list opens the project now under the pointer",
      fromOutside.moved && fromOutside.openedOnly("rest-b"), fromOutside.seen);

    ok("startup project folding raises no browser errors", faults.length === 0, faults.join("\n"));
  } finally { await page.close(); }
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { files, origin } = await createWindowServer();
  const browser = await chromium.launch({ headless: true });
  let failures = 0;
  try { await testStartupProjects(browser, origin, (name, pass, detail = "") => {
    console.log(`${pass ? "PASS" : "FAIL"} ${name}${!pass && detail ? `\n${detail}` : ""}`); if (!pass) failures++;
  }); } finally { await browser.close(); files.close(); }
  if (failures) process.exitCode = 1;
}
