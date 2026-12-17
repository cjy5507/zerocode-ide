import { openWindowTestPage } from "./window-boot.mjs";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { createRequire } from "node:module";

export async function testSidebarFinishedFold({ browser, origin, ok, faults }) {
  const { page } = await openWindowTestPage(browser, origin, { faults });
  const axeModule = createRequire(import.meta.url)("@axe-core/playwright");
  const AxeBuilder = axeModule.default ?? axeModule;
  try {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.setViewportSize({ width: 1280, height: 1600 });
    await page.waitForFunction(() => projectsRead);
    await page.evaluate(async () => {
      setLocale("ko", { persist: false });
      setEveryProjectClosed(false);
      // Three more finished checkouts fold beside the verified ones until they are reclaimed (t-193299): one whose work
      // landed, one with nothing to land, and one whose task was closed into another — with no report of its own, the
      // ledger's closure is enough.
      // Work the ledger calls merged while git has its commits outside main asks for a look (확인 필요), and stays.
      const names = ["finished-1", "finished-2", "finished-3", "finished-4", "finished-landed", "finished-closed",
        "finished-nothing", "failed", "active", "busy", "unreported", "shell", "asking", "merged-unlanded"];
      const merged = { review: { verified: true, merged: true, written: true, author: "coordinator" }, progress: { stage: "merged" } };
      const ends = {
        "finished-landed": merged,
        "finished-closed": { reported: false, review: null, progress: { stage: "closed" }, closed: { kind: "folded", into: "t-0" } },
        "finished-nothing": { progress: { stage: "nothing_to_land" } },
        "merged-unlanded": merged,
      };
      window.__LEDGER__ = names.map((name, index) => ({
        run: "run-1", worker: `w-${index}`, agent: "claude", state: "released", ledger: "released",
        checkout: `/r/${name}`, task: name, task_id: `t-${index}`, settled: true,
        reported: name !== "unreported", failed: name === "failed", asking: name === "asking", at: 1,
        review: { verified: true, merged: false, written: true, author: "coordinator" },
        progress: { stage: "verified", source: "a".repeat(40) },
        ...ends[name],
      }));
      window.__FINISHED_ACTIVE__ = "/r/active";
      window.__ANSWER__.project_catalog = () => [{
        name: "r", path: "/r", worktrees: names.map((name, index) => ({
          path: `/r/${name}`, branch: `wt/t-${index}`, task_id: `t-${index}`, is_main: false,
          active: `/r/${name}` === window.__FINISHED_ACTIVE__, is_folder: false,
          ownership: "zerocode-managed", external_hidden: false,
          landing: name === "finished-landed"
            ? { state: "landed", ahead: 0, dirty: false, compare_ref: "origin/main" }
            : { state: "unlanded", ahead: 1, dirty: false, compare_ref: "origin/main" },
        })),
      }];
      tabs.push({ kind: "term", worktree: "/r/busy", id: "tab-98650", layout: { type: "leaf", term: 98650 } });
      tabs.push({ kind: "term", worktree: "/r/shell", id: "tab-98651", layout: { type: "leaf", term: 98651 } });
      paneAgents.set(98650, "claude");
      for (const listener of window.__LISTENERS__["hook:agent"] ?? []) {
        listener({ payload: { term: 98650, state: "working", agent: "claude", session: "s-98650" } });
      }
      for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: 9 });
      for (let attempt = 0; attempt < 80 && checkoutLedger.size < names.length; attempt += 1) {
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      setSidebarView({ groupBy: "repo" });
      await refreshWorktrees();
      await window.__PAINTED__();
      window.__FINISHED_SHOWN__ = () => [...document.querySelectorAll(".wt-row[data-worktree-path]")]
        .map((node) => node.dataset.worktreePath).filter((path) => path.startsWith("/r/"));
    });
    const before = await page.evaluate(() => ({
      shown: window.__FINISHED_SHOWN__(),
      folds: [...document.querySelectorAll(".wt-landing-fold")].map((node) => ({ text: node.textContent, expanded: node.getAttribute("aria-expanded") })),
    }));
    const folded = before.folds.length === 1 && before.folds[0].text.includes("7")
      && before.folds[0].expanded === "false"
      && !before.shown.some((path) => path.startsWith("/r/finished-"));
    ok("finished cards — verified and unlanded, landed, with nothing to land, and closed into another task — fold into one accessible row", folded, JSON.stringify(before));
    if (!folded) return;
    ok("failed, active, live, unreported, shell and asking work stays visible, and so does merged work git has not landed", ["failed", "active", "busy", "unreported", "shell", "asking", "merged-unlanded"].every((name) => before.shown.includes(`/r/${name}`)), JSON.stringify(before.shown));
    const awaiting = await page.evaluate(async () => {
      for (const [name, claimed] of [["finished-2", false], ["finished-3", true]]) {
        const row = window.__LEDGER__.find((one) => one.checkout === `/r/${name}`);
        row.review = { verified: false, merged: false, written: false, claimed_verified: claimed, author: "worker" };
        row.progress = { stage: "report_only", ...(claimed ? { claimed: "verified" } : {}) };
      }
      for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: 10 });
      while (paneLedgerAsking || ledgerAgentsPending) await new Promise((resolve) => setTimeout(resolve, 10));
      await refreshWorktrees();
      await window.__PAINTED__();
      return window.__FINISHED_SHOWN__();
    });
    ok("a report awaiting review and a worker's unverified claim remain visible without opening the fold",
      ["finished-2", "finished-3"].every((name) => awaiting.includes(`/r/${name}`)), JSON.stringify(awaiting));
    await page.evaluate(async () => {
      for (const row of window.__LEDGER__.filter((one) => ["/r/finished-2", "/r/finished-3"].includes(one.checkout))) {
        row.review = { verified: true, merged: false, written: true, author: "coordinator" };
        row.progress = { stage: "verified", source: "a".repeat(40) };
      }
      for (const listener of window.__LISTENERS__["ledger:changed"] ?? []) listener({ payload: 11 });
      while (paneLedgerAsking || ledgerAgentsPending) await new Promise((resolve) => setTimeout(resolve, 10));
      await refreshWorktrees();
      await window.__PAINTED__();
    });
    await page.locator(".wt-landing-fold").click();
    await page.waitForFunction(() => window.__FINISHED_SHOWN__().filter((path) => path.startsWith("/r/finished-")).length === 7);
    const expanded = await page.locator(".wt-landing-fold").getAttribute("aria-expanded");
    ok("the pending-landing row reveals every preserved checkout", expanded === "true", expanded);
    await page.locator(".wt-landing-fold").click();
    await page.waitForFunction(() => !window.__FINISHED_SHOWN__().some((path) => path.startsWith("/r/finished-")));
    await page.evaluate(async () => { window.__FINISHED_ACTIVE__ = "/r/finished-1"; await refreshWorktrees(); });
    ok("selecting a folded checkout immediately makes it visible", await page.evaluate(() => window.__FINISHED_SHOWN__().includes("/r/finished-1")));
    await page.evaluate(async () => { setSidebarView({ groupBy: "none" }); await refreshWorktrees(); });
    ok("flat lists keep all checkouts reachable without a project fold", await page.evaluate(() => window.__FINISHED_SHOWN__().length === 14));
    await page.evaluate(async () => { window.__FINISHED_ACTIVE__ = "/r/active"; setSidebarView({ groupBy: "repo" }); await refreshWorktrees(); });
    const shots = process.env.WORKER_FINISH_SHOTS;
    if (shots) await mkdir(shots, { recursive: true });
    for (const treatment of ["dark", "light"]) {
      await page.setViewportSize({ width: 1280, height: 1600 });
      await page.evaluate((value) => { theme = value; applyTheme(); }, treatment);
      const audit = await new AxeBuilder({ page }).include(".wt-landing-fold").withTags(["wcag2a", "wcag2aa"]).analyze();
      ok(`the pending-landing control is accessible in ${treatment}`, audit.violations.length === 0,
        JSON.stringify(audit.violations.map((one) => ({ id: one.id, nodes: one.nodes.map((node) => node.target) }))));
      if (shots) for (const width of [1280, 320]) {
        await page.setViewportSize({ width, height: 900 });
        await page.screenshot({ path: join(shots, `finished-${treatment}-${width}.png`), animations: "disabled" });
      }
    }
    // Folding the sidebar takes the title bar's left plane with it (t-85293, t-84136 r1 P3-c): the rule
    // reads the bar's following sibling, so a move of either element out of the other's reach would
    // leave the plane behind a folded sidebar without any test noticing.
    await page.setViewportSize({ width: 1280, height: 900 });
    const plane = () => page.evaluate(() => getComputedStyle(document.querySelector(".titlebar")).getPropertyValue("--titlebar-left-width").trim());
    const planeOpen = await plane();
    await page.evaluate(() => setPanelFolded("sidebar", true));
    const planeFolded = await plane();
    await page.evaluate(() => setPanelFolded("sidebar", false));
    const planeBack = await plane();
    ok(
      "folding the sidebar takes the title bar's left plane to 0px, and unfolding brings it back",
      planeOpen !== "" && planeOpen !== "0px" && planeFolded === "0px" && planeBack === planeOpen,
      JSON.stringify({ planeOpen, planeFolded, planeBack }),
    );
  } finally {
    await page.close();
  }
}
