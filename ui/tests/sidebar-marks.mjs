import { openWindowTestPage, waitBootRestored } from "./window-boot.mjs";

/* What the sidebar keeps out of sight because the person said so (2026-12-24).
 *
 *  - sidebar-marks: every mark of the strip can be put away and brought back
 *    from one menu, raised by a right click on the strip or by the button in
 *    settings; all stand until then; ⌘J finds the ones put away by name.
 *  - chat-list-folds: a group of the conversation list the person folded or
 *    opened stands that way in the next window; what 「집중 보기」 opens for a
 *    while is not kept.
 *
 *  - aside-fold: the right column folded by the person's own press stands folded in the next window; a fold 「집중
 *    보기」 made for a while does not.
 *
 *   WINDOW_SUITES='sidebar-marks,chat-list-folds,aside-fold' node ui/tests/window.mjs */

/* The backend's half: the names put away, answered as the settings document.
 * Kept in the page's storage, so a reopened window boots with them. */
const standSettings = (page) => page.addInitScript(() => {
  const kept = () => JSON.parse(localStorage.getItem("test.hiddenMarks") ?? "[]");
  window.__MARKS_ASKED__ = [];
  const base = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = async (command, args, options) => {
    if (command === "set_shortcut_visibility") {
      window.__MARKS_ASKED__.push(args);
      const next = new Set(kept());
      if (args.visible) next.delete(args.name);
      else next.add(args.name);
      localStorage.setItem("test.hiddenMarks", JSON.stringify([...next].sort()));
      return { hidden_shortcuts: kept() };
    }
    const answer = await base(command, args, options);
    return command === "boot_report" || command === "settings_snapshot" ? { ...answer, hidden_shortcuts: kept() } : answer;
  };
});

const reopen = async (page) => {
  // Resting on a button, the pointer asks for its words while the new page's scripts are still arriving.
  await page.mouse.move(0, 0);
  await page.reload();
  await page.waitForFunction(() => typeof BOUND !== "undefined" && BOUND.size > 0);
  await waitBootRestored(page);
};

const readMarks = (page) => page.evaluate(() => {
  const menu = document.getElementById("sidebar-menu");
  return {
    strip: [...document.querySelectorAll(".nav-rows > .nav-row")].filter((row) => row.checkVisibility()).map((row) => navName(row)),
    menu: menu.hidden ? null : [...menu.querySelectorAll('[role="menuitemcheckbox"]')]
      .map((row) => [row.querySelector(".sidebar-menu-label").textContent, row.getAttribute("aria-checked") === "true"]),
  };
});

export async function testSidebarMarks(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin, { before: standSettings });
  try {
    await page.evaluate(() => { secondBrainVault = ""; paintKnowledgeEntry(); });
    const first = await readMarks(page);
    ok("sidebar-marks: every mark stands until the person puts one away, the graph's only with a vault",
      first.strip.length === 11 && !first.strip.includes("지식 그래프") && first.menu === null, JSON.stringify(first));

    await page.click("#nav-jev", { button: "right" });
    const raised = await readMarks(page);
    ok("sidebar-marks: a right click on the strip lists every mark that can stand, each ticked",
      JSON.stringify(raised.menu) === JSON.stringify(first.strip.map((name) => [name, true])), JSON.stringify(raised));

    const pick = (name) => page.locator("#sidebar-menu .sidebar-menu-item", { hasText: new RegExp(`^${name}$`) }).click();
    await pick("의사결정 모델");
    await pick("봇");
    const put = { ...await readMarks(page), asked: await page.evaluate(() => window.__MARKS_ASKED__) };
    ok("sidebar-marks: two marks go in one opening of the menu, and the backend is told each",
      put.strip.length === 9 && !put.strip.includes("의사결정 모델") && !put.strip.includes("봇")
        && put.menu?.filter(([, ticked]) => !ticked).map(([name]) => name).join() === "봇,의사결정 모델"
        && JSON.stringify(put.asked) === JSON.stringify([{ name: "jev", visible: false }, { name: "bots", visible: false }]),
      JSON.stringify(put));
    await page.keyboard.press("Escape");

    // ⌘J: at rest the list is the one it was, less what is put away; a word finds a door the sidebar no longer shows.
    const go = (words) => page.evaluate(async (words) => {
      const rows = await FINDERS.worktree.find(words, { unlisted: true });
      return rows.filter((row) => row.group === "go").map((row) => row.place.label());
    }, words);
    await page.evaluate(() => setShortcutHidden("automations", true));
    const listed = { rest: await go(""), typed: await go("의사"), bots: await go("봇"), graph: await go("지식") };
    ok("sidebar-marks: ⌘J at rest names the doors the sidebar shows, and a typed name finds one put away",
      listed.rest.join("|") === "작업 상황판|받은 편지함|아티팩트|보관함|스킬·MCP|설정"
        && listed.typed.join() === "의사결정 모델" && listed.bots.join() === "봇" && listed.graph.length === 0, JSON.stringify(listed));
    const opened = await page.evaluate(async () => {
      const [found] = await FINDERS.worktree.find("의사", { unlisted: true });
      FINDERS.worktree.row(found).run();
      return { front: activeTabId === JEV_TAB.id };
    });
    ok("sidebar-marks: the door found there opens its screen", opened.front, JSON.stringify(opened));

    // The next window never draws a mark that is put away: it is hidden from the first frame that has any.
    await page.addInitScript(() => {
      window.__MARKS_SEEN__ = new Set();
      const look = () => {
        for (const row of document.querySelectorAll(".nav-rows > .nav-row")) if (row.checkVisibility()) window.__MARKS_SEEN__.add(row.id);
        requestAnimationFrame(look);
      };
      requestAnimationFrame(look);
    });
    await reopen(page);
    const again = { ...await readMarks(page), seen: await page.evaluate(() => [...window.__MARKS_SEEN__]) };
    ok("sidebar-marks: a window opened again keeps them away and never draws them for a moment",
      !["의사결정 모델", "봇", "자동화"].some((name) => again.strip.includes(name)) && again.strip.includes("받은 편지함")
        && !again.seen.some((id) => ["nav-jev", "nav-bots", "nav-automations"].includes(id)) && again.seen.includes("nav-inbox"),
      JSON.stringify(again));

    // With nothing left to right-click, settings still brings a mark back.
    await page.evaluate(() => {
      for (const { name } of SHORTCUT_ROWS) setShortcutHidden(name, true);
      setSettingsOpen(true, "sidebar-icons");
    });
    await page.click("#sidebar-icons");
    const none = await readMarks(page);
    await pick("보관함");
    await page.keyboard.press("Escape");
    await page.evaluate(() => setSettingsOpen(false));
    const back = await readMarks(page);
    ok("sidebar-marks: with every mark put away, the button in settings brings one back",
      none.menu?.length >= 11 && none.menu.every(([, ticked]) => !ticked) && back.strip.join() === "보관함", JSON.stringify({ none, back }));
    ok("sidebar-marks: no page errors", faults.length === 0, faults.join(" | "));
  } finally {
    await page.close();
  }
}

export async function testChatListFolds(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  // One conversation at work and one that ended today. A page function.
  const stand = async () => {
    for (const [agent, state] of [["codex", "working"], ["claude", "done"]]) {
      const term = await openTermTab({ placement: "tab" });
      paneAgents.set(term, agent);
      hookStates.set(term, state);
      hookStates.observe(term, Date.now());
      if (state === "done") hookStamps.set(term, Math.max(new Date().setHours(0, 0, 1, 0), Date.now() - 60_000));
    }
    chatListSidebar = true;
    paintChatListSidebar();
    await window.__PAINTED__();
    paintChatList();
  };
  const read = () => page.evaluate(() => ({
    open: Object.fromEntries([...document.querySelectorAll(".chat-group")]
      .map((group) => [group.dataset.group, group.querySelector(".chat-group-head").getAttribute("aria-expanded") === "true"])),
    kept: JSON.parse(localStorage.getItem("zerocode.chatList") ?? "{}").folds ?? null,
  }));
  const press = (name) => page.click(`.chat-group[data-group="${name}"] .chat-group-head`);
  try {
    await page.evaluate(stand);
    const first = await read();
    await press("working");
    await press("today");
    const pressed = await read();
    ok("chat-list-folds: 「작업 중」 stands open and 「오늘 끝남」 folded until the person presses them",
      first.open.working && !first.open.today && !pressed.open.working && pressed.open.today, JSON.stringify({ first, pressed }));

    await reopen(page);
    await page.evaluate(stand);
    const again = await read();
    ok("chat-list-folds: a window opened again folds and opens them as they were left",
      again.open.working === false && again.open.today === true, JSON.stringify(again));

    await press("today");
    await page.evaluate(() => { window.__VAULT__ = { groups: [], agents: [], issues: [], shown: 0, total: 0, truncated: false }; });
    await page.click("#toggle-focus");
    await page.waitForFunction(() => chatListOpen.has("past"));
    const focused = await read();
    await page.click("#toggle-focus");
    const left = await read();
    ok("chat-list-folds: 「집중 보기」 opens 「오늘 끝남」 for a while, and neither its opening nor its leaving is kept as the person's",
      focused.open.today === true && left.open.today === false
        && JSON.stringify(left.kept) === JSON.stringify({ working: false, today: false }), JSON.stringify({ focused, left }));
    ok("chat-list-folds: no page errors", faults.length === 0, faults.join(" | "));
  } finally {
    await page.close();
  }
}

export async function testAsideFold(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  const read = () => page.evaluate(() => ({
    folded: el("workbench").classList.contains("is-aside-folded"), pressed: el("toggle-aside").getAttribute("aria-pressed"),
  }));
  const stands = (seen, folded) => seen.folded === folded && seen.pressed === String(folded);
  // Whether the column was ever seen easing shut: a window that opens with it folded opens that way.
  await page.addInitScript(() => {
    window.__EASED__ = false;
    new MutationObserver(() => {
      if (document.getElementById("workbench")?.classList.contains("is-folding")) window.__EASED__ = true;
    }).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ["class"] });
  });
  try {
    const first = await read();
    await page.click("#toggle-aside");
    await reopen(page);
    const left = { ...await read(), eased: await page.evaluate(() => window.__EASED__) };
    ok("aside-fold: a right column the person folded stands folded in the next window, from its first frame",
      stands(first, false) && stands(left, true) && !left.eased, JSON.stringify({ first, left }));
    await page.click("#toggle-aside");
    await page.click("#toggle-focus");
    await page.waitForFunction(() => el("workbench").classList.contains("is-aside-folded"));
    await reopen(page);
    const back = await read();
    ok("aside-fold: opened again it stands open, whatever 「집중 보기」 folded for a while",
      stands(back, false) && faults.length === 0, JSON.stringify({ back, faults }));
  } finally {
    await page.close();
  }
}
