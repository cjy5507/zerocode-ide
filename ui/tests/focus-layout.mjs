import { createRequire } from "node:module";
import { openWindowTestPage } from "./window-boot.mjs";
import { afterTurns } from "./conversation-after.mjs";
import { openPaneConversation, standZo } from "./conversation-parity.mjs";
import { axeViolations } from "./settings-quality.mjs";

/* 「집중 보기」 (2026-12-22, window artifact p-bd96c1f016579448): off until the title bar's button is pressed; on, the
 * right column and the project tree fold, the tabs stand in the title bar, the list ends with the conversations of
 * before; off again, every fold is as it stood. The sessions are made up. */
export async function testFocusLayout(browser, origin, ok) {
  const { page, faults } = await openWindowTestPage(browser, origin);
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await standZo(page);
    await openPaneConversation(page, afterTurns);
    const settle = (ms = 350) => page.evaluate((ms) => new Promise((done) => setTimeout(() => requestAnimationFrame(done), ms)), ms);
    await page.evaluate(() => {
      const ago = (hours) => new Date(Date.now() - hours * 3_600_000).toISOString();
      const row = (id, title, hours) => ({ id: `claude:${id}:/f/${id}`, agent: "claude", session_id: id, title, cwd: "/tmp/acme", branch: "main",
        updated_at: ago(hours), modified_at: ago(hours), message_count: 4, preview: [], children: [], depth: 0, resume: "claude --resume" });
      window.__VAULT__ = { groups: [
        { key: "a", label: "a", sessions: [row("past-old", "지난주의 대화", 170)] },
        { key: "b", label: "b", sessions: [row("past-new", "어제의 대화", 26), row("past-live", "지금 도는 대화", 1)] },
      ], agents: [], issues: [], shown: 3, total: 3, truncated: false };
      // One of them is at work in a tab here: the list already has it.
      document.documentElement.dataset.chatList = "on";
      const term = activeTerm();
      paneSessions.set(term, { agent: "claude", session: { id: "past-live" } });
      paneAgents.set(term, "claude");
      hookStates.set(term, "working");
      setPanelFolded("aside", false);
      paintChatList();
    });
    await settle();
    const read = () => page.evaluate(() => {
      const box = (node) => { const b = node.getBoundingClientRect(); return [b.left, b.top, b.right, b.bottom].map(Math.round); };
      const get = (id) => document.getElementById(id);
      const title = document.querySelector(".focus-title");
      const bar = box(get("titlebar"));
      const strip = [...get("tabstrip").querySelectorAll('button, [role="tab"]')].filter((node) => node.checkVisibility());
      const own = [...get("titlebar").querySelectorAll("button")].filter((node) => node.checkVisibility());
      const over = (a, b) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
      const past = document.querySelector('.chat-group[data-group="past"]');
      return {
        pressed: get("toggle-focus").getAttribute("aria-pressed"), offered: get("toggle-focus").checkVisibility(),
        aside: folded.aside, tree: get("sidebar-scroll").checkVisibility(),
        lifted: strip.every((node) => box(node)[3] <= bar[3] + 1), tabs: strip.length, strip: box(get("tabstrip")),
        covered: strip.flatMap((tab) => own.filter((one) => over(box(tab), box(one))).map((one) => one.id || one.className)),
        reach: strip.every((node) => { const b = node.getBoundingClientRect(); return document.elementFromPoint((b.left + b.right) / 2, (b.top + b.bottom) / 2)?.closest('button, [role="tab"]') !== null; }),
        title: title?.checkVisibility() ? title.textContent : null, expanded: title?.getAttribute("aria-expanded") ?? null,
        past: past ? [...past.querySelectorAll(".chat-row")].map((row) => ({ title: row.querySelector(".chat-row-title").textContent, h: Math.round(row.getBoundingClientRect().height), acts: row.querySelectorAll(".chat-row-act").length, sub: row.querySelector(".chat-row-sub").checkVisibility() })) : null,
        today: chatListOpen.has("today"), sheet: Boolean(document.querySelector('link[href="./shell-focus-layout.css"]')),
        foot: get("foot-settings").checkVisibility() && box(get("foot-settings"))[3] <= innerHeight,
      };
    });
    const before = await read();
    ok("focus-layout: off at first — its button stands in the title bar and nothing of it is loaded or drawn",
      before.offered && before.pressed === "false" && !before.sheet && before.title === null && before.past === null && !before.aside && !before.lifted, JSON.stringify(before));

    await page.click("#toggle-focus");
    await page.waitForFunction(() => document.querySelectorAll('.chat-group[data-group="past"] .chat-row').length > 0);
    await settle();
    const on = await read();
    ok("focus-layout: on, the right column and the project tree fold and the tree's name says how many conversations are at work",
      on.pressed === "true" && on.aside && !on.tree && on.title?.includes("1") && on.expanded === "false" && on.foot, JSON.stringify(on));
    ok("focus-layout: every tab stands in the title bar, over none of its buttons and each reached by the pointer",
      on.lifted && on.tabs === before.tabs && on.covered.length === 0 && on.reach, JSON.stringify(on));
    ok("focus-layout: the list ends with the conversations of before, newest first, a line each, without the one a tab here holds",
      JSON.stringify(on.past?.map((row) => row.title)) === JSON.stringify(["어제의 대화", "지난주의 대화"]) && on.past.every((row) => row.h <= 36 && row.acts === 0 && !row.sub), JSON.stringify(on.past));
    const asked = await page.evaluate(() => window.__ASKED_VAULT__);
    ok("focus-layout: a summoned worker's conversation is not asked for", asked.query.hide_summoned === true && asked.force === false, JSON.stringify(asked));

    const { default: AxeBuilder } = createRequire(import.meta.url)("@axe-core/playwright");
    for (const theme of ["dark", "light"]) {
      await page.evaluate((theme) => { document.documentElement.dataset.theme = theme; }, theme);
      await settle(500);
      const wrong = [...await axeViolations(page, AxeBuilder, '.chat-group[data-group="past"]'), ...await axeViolations(page, AxeBuilder, ".focus-title")];
      ok(`focus-layout: the past list and the tree's name pass axe in ${theme}`, wrong.length === 0, JSON.stringify(wrong));
    }

    // A press that just misses a lifted tab drags no window; one in the bar's empty middle still does.
    const drags = await page.evaluate(() => {
      window.__ORDER__ = [];
      const calls = () => window.__ORDER__.filter((name) => name.startsWith("plugin:window")).length;
      const press = (x, y) => document.elementFromPoint(x, y).dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0 }));
      const last = [...document.querySelectorAll('#tabstrip :is(button, [role="tab"])')].filter((node) => node.checkVisibility()).at(-1).getBoundingClientRect();
      const y = last.top + last.height / 2;
      press(last.right + 4, y);
      const beside = calls();
      press(last.right + 60, y);
      return { beside, open: calls() };
    });
    ok("focus-layout: a near miss of a lifted tab starts no window drag, and the empty middle still drags",
      drags.beside === 0 && drags.open === 1, JSON.stringify(drags));

    await page.click(".focus-title");
    await settle();
    const opened = await read();
    ok("focus-layout: the tree opens where it stood by its name", opened.tree && opened.expanded === "true", JSON.stringify(opened));

    await page.click('.chat-group[data-group="past"] .chat-row-open');
    await page.waitForFunction(() => window.__RESUMED_VAULT__ !== undefined);
    ok("focus-layout: a row of before opens its conversation again", await page.evaluate(() => window.__RESUMED_VAULT__.session.session_id === "past-new"));

    await page.setViewportSize({ width: 1300, height: 900 });
    await settle();
    const narrow = await read();
    ok("focus-layout: under 1366px the tabs keep their own row", !narrow.lifted && narrow.offered, JSON.stringify(narrow));
    await page.setViewportSize({ width: 1100, height: 900 });
    await settle();
    ok("focus-layout: a window made narrow keeps the way back", (await read()).offered);
    await page.setViewportSize({ width: 1440, height: 900 });
    await settle();

    const split = await page.evaluate(async () => {
      const [home, group] = [focusedPane, nextGroupId];
      const was = stageTree();
      nextGroupId += 1;
      const stands = () => el("tabstrip").getBoundingClientRect().top >= el("titlebar").getBoundingClientRect().bottom - 1;
      setStageTree(splitStageLeaf(was, home, group, "horizontal", "second"));
      renderStage();
      const parted = [Boolean(document.querySelector("#stage > .stage-split")), stands()];
      setStageTree(was);
      renderStage();
      return [...parted, stands()];
    });
    ok("focus-layout: a split stage keeps its tabs over their own leaf, and one stage again lifts them", split.join() === "true,true,false", split.join());

    await page.click("#toggle-focus");
    await settle();
    const after = await read();
    ok("focus-layout: off again, every fold and the tabs are as they stood",
      after.pressed === "false" && after.aside === before.aside && after.tree === before.tree && after.today === before.today &&
        after.past === null && after.title === null && after.strip.join() === before.strip.join(), JSON.stringify({ before, after }));
    await page.setViewportSize({ width: 1200, height: 900 });
    await settle();
    ok("focus-layout: a window too narrow to gain by it is not offered it", !(await read()).offered);
    ok("focus-layout: the page made no fault", faults.length === 0, faults.join("\n"));
  } finally {
    await page.close();
  }
}
