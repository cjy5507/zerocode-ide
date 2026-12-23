/* Where a browser tab stands when it is opened beside the pane in front.
 *
 * A pane narrower than 720px, divided, leaves two halves nobody can use: a published artifact has opened by that rule
 * (a tab of its maker's group instead of a split) since t-11958. The browser had no such rule, so at the window's
 * default size a link, a sign-in page or 「옆에 작업 보기」 divided the 649px stage into two 320px panes — a page a
 * quarter of the window wide, narrower than the file column beside it (measured 2026-11-25).
 *
 * What is held here: a browser tab nobody asked to split for stands beside only where there is room — a right-hand
 * seat that is already there, or a group at least that wide to divide — and is otherwise a tab of the group in front;
 * the doors whose own words ask for the side — the palette's 「옆에 분할」, the title bar's 「옆에 작업 보기」 — are
 * the person's hand and divide a narrow group as before. So is a split the person chose in the palette, when a door
 * follows that choice: the Jira card's 「ZeroCode 브라우저에서 열기」.
 *
 * And the room a browser beside gets: while one stands in a side group the file column is folded, so the page has the
 * column's 350px too (960px to 1135px in a 2560px window, measured 2026-11-25). The column comes back when no browser
 * shows beside any more; the person's own press of its toggle, either way, is theirs and is left as they made it —
 * for as long as a browser shows beside, so a second one arriving there does not fold what they opened.
 *
 * And what each side of a divided stage shows (2026-12-23): an agent's work browser the person picks — its tab, or its
 * row in the 「탭 N」 menu — stands beside the conversation already watched, instead of taking the conversation's place
 * folded; the side the person is not working in keeps the tab last looked at in it; a conversation they were reading
 * stays where they were in it; and the next file or helper looked at takes the side the last one stood in.
 *
 *   node ui/tests/browser-beside.mjs
 *   WINDOW_SUITES=browser-beside node ui/tests/window.mjs */
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { readFile } from "node:fs/promises";
import { openPaneConversation } from "./conversation-parity.mjs";
import { chromium, createWindowServer, openWindowTestPage } from "./window-boot.mjs";

/* The rule's own number, read from the window's source rather than kept in a second place. */
const BESIDE_MIN = Number((await readFile(new URL("../shell-browser.js", import.meta.url), "utf8"))
  .match(/const STAGE_BESIDE_MIN_PX = (\d+);/)?.[1]);

/* The window's default size: its stage is 649px. And one whose stage (1097px) has room to divide. */
const DEFAULT_WINDOW = { width: 1280, height: 800 };
const ROOMY_WINDOW = { width: 1728, height: 1117 };

async function standWindow(browser, origin, viewport) {
  const opened = await openWindowTestPage(browser, origin, { context: { viewport } });
  await opened.page.waitForFunction(() => {
    const terminal = tabs.find((tab) => tab.kind === "term");
    return !!terminal && activePaneOf(terminal) !== null;
  });
  await opened.page.evaluate(() => {
    let minted = 940;
    window.__ANSWER__.browser_place = () => null;
    window.__ANSWER__.browser_zoom = () => null;
    window.__ANSWER__.browser_navigate = () => null;
    window.__ANSWER__.open_browser_pane = (args) => args.label ?? `browser-${++minted}`;
    window.__besideSeen = () => {
      const front = currentTab();
      const browsers = tabs.filter((one) => one.kind === "browser");
      const last = browsers.at(-1);
      return {
        groups: stageGroups().length,
        stage: Math.round(stage.getBoundingClientRect().width),
        front: front?.kind ?? null,
        frontPane: front?.pane ?? null,
        browsers: browsers.length,
        lastPane: last?.pane ?? null,
        lastWidth: last ? Math.round(groupOf(last.pane)?.el?.getBoundingClientRect().width ?? 0) : null,
        terminalPane: tabs.find((one) => one.kind === "term")?.pane ?? null,
        // The file column: folded by its own state, and how wide it stands on screen.
        asideFolded: folded.aside,
        aside: Math.round(document.querySelector("aside.files")?.getBoundingClientRect().width ?? 0),
      };
    };
  });
  return opened;
}

/* The panes are placed and the file column, if it was folded or opened, has finished easing. */
const settled = async (page) => {
  const frames = () => page.evaluate(() => new Promise((done) => {
    requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(done, 80)));
  }));
  await frames();
  await page.waitForFunction(() => !document.getElementById("workbench").classList.contains("is-folding"));
  await frames();
};
const seen = (page) => page.evaluate(() => window.__besideSeen());
/* A group that was not divided is the stage's width, less the pixel its own edge takes. */
const wholeStage = (group, stage) => stage - group >= 0 && stage - group <= 2;

/* A link's door: the terminal's and a document's links, the sign-in pages and a found dev server all open this way. */
const openByLink = async (page, url) => {
  await page.evaluate((url) => openBrowserTab(url, { beside: true }), url);
  await settled(page);
};

/* The palette's own row, pressed as a person presses it. */
const openByPaletteSplit = async (page) => {
  await page.evaluate(() => openTabCreate(document.querySelector(".tab-new")));
  await page.waitForFunction(() => [...document.querySelectorAll("#tab-create-pop .tc-row")]
    .some((row) => row.textContent.includes(t("tabs.newBrowserSplit", "새 브라우저 탭 — 옆에 분할"))));
  await page.evaluate(() => {
    [...document.querySelectorAll("#tab-create-pop .tc-row")]
      .find((row) => row.textContent.includes(t("tabs.newBrowserSplit", "새 브라우저 탭 — 옆에 분할"))).click();
  });
  await page.waitForFunction(() => tabs.some((one) => one.kind === "browser"));
  await settled(page);
};

/* A tab dragged by hand to a place in a side: 0.5 is its middle, which joins it; its right edge divides it. */
const dragTab = async (page, id, side, across = 0.5) => {
  const { from, to } = await page.evaluate(({ id, side, across }) => {
    const tab = document.querySelector(`.tab[data-tab="${CSS.escape(id)}"]`).getBoundingClientRect();
    const room = groupOf(side).el.getBoundingClientRect();
    return { from: { x: tab.x + tab.width / 2, y: tab.y + tab.height / 2 },
      to: { x: room.x + room.width * across, y: room.y + room.height / 2 } };
  }, { id, side, across });
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 5 });
  await page.mouse.up();
  await settled(page);
};

/* An agent's work browser, standing behind the terminal in front: the title bar's 「옆에 작업 보기」 is what shows it. */
const standWorkBrowser = async (page, label = "browser-960") => {
  await page.evaluate((label) => {
    const terminal = tabs.find((tab) => tab.kind === "term");
    const term = activePaneOf(terminal) ?? terminal.term;
    paneSessions.delete(term);
    paneAgents.set(term, "codex");
    const state = { label, mode: "agent", revision: 3, inFlight: 0, needsObservation: false,
      ownerTerm: String(term), snapshotSupported: true };
    const states = [state, ...(window.__WORK_BROWSERS__ ?? [])];
    window.__WORK_BROWSERS__ = states;
    window.__ANSWER__.get_browser_workspaces = () => states;
    window.__ANSWER__.browser_snapshot = () => "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jr1sAAAAASUVORK5CYII=";
    for (const hear of window.__LISTENERS__["browser:agent-open"] ?? []) {
      hear({ payload: { label, url: "https://example.com/work", term } });
    }
  }, label);
  await page.waitForFunction((label) => tabs.some((one) => one.label === label), label);
  await page.evaluate(() => {
    for (const hear of window.__LISTENERS__["browser:workspace"] ?? []) {
      hear({ payload: window.__ANSWER__.get_browser_workspaces()[0] });
    }
  });
  await settled(page);
};

/* The work browser and the conversation it belongs to, as drawn: which tab each group shows in front. */
const pickedSeen = (page) => page.evaluate(() => {
  const work = tabs.find((one) => one.label === "browser-960");
  const terminal = tabs.find((one) => one.kind === "term");
  return {
    groups: stageGroups().length,
    beside: work.pane !== terminal.pane,
    watched: work.workspaceViewing === true,
    keyboard: currentTab()?.id === work.id,
    fronts: [...document.querySelectorAll(".tab.is-front")].map((node) => node.dataset.tab).sort(),
    both: [work.id, terminal.id].sort(),
    work: work.id,
  };
});

/* An agent's work browser, picked by the person: from its tab, and from its row in the 「탭 N」 menu. */
export async function testPickedWorkBrowser(browser, origin, ok) {
  const doors = {
    "its tab": () => document.querySelector('.tab[data-tab="browser:browser-960"]').click(),
    "its row in the tab menu": () => {
      const pane = groupOf(tabs.find((one) => one.label === "browser-960").pane);
      const label = tabLabel(tabs.find((one) => one.label === "browser-960"));
      pane.el.querySelector(".tab-menu").click();
      [...document.querySelectorAll(".sidebar-menu-item")]
        .find((row) => row.querySelector(".sidebar-menu-label")?.textContent === label).click();
    },
  };
  for (const [door, press] of Object.entries(doors)) {
    for (const [room, viewport] of [["a stage with room", ROOMY_WINDOW], ["the default window", DEFAULT_WINDOW]]) {
      const { page, faults } = await standWindow(browser, origin, viewport);
      try {
        await standWorkBrowser(page);
        const before = await seen(page);
        await page.evaluate(press);
        await settled(page);
        const picked = await pickedSeen(page);
        if (viewport === ROOMY_WINDOW) {
          ok(`an agent's work browser picked from ${door} stands beside its conversation, watched, and both are in front (${room})`,
            picked.groups === before.groups + 1 && picked.beside && picked.watched && picked.keyboard
              && JSON.stringify(picked.fronts) === JSON.stringify(picked.both),
            JSON.stringify({ before, picked }));
        } else {
          ok(`picked from ${door} with no room beside, it comes to the front of its own group in one press, watched (${room})`,
            picked.groups === before.groups && !picked.beside && picked.watched && picked.keyboard
              && JSON.stringify(picked.fronts) === JSON.stringify([picked.work]),
            JSON.stringify({ before, picked }));
        }
        ok(`picking a work browser from ${door} raises no page errors (${room})`, faults.length === 0, faults.join("\n"));
      } finally { await page.close(); }
    }
  }
}

/* Two of an agent's work browsers picked one after the other: each one folded goes back to the conversation both left. */
export async function testFoldedWorkBrowsers(browser, origin, ok) {
  const { page, faults } = await standWindow(browser, origin, ROOMY_WINDOW);
  try {
    const labels = ["browser-960", "browser-961"];
    for (const label of labels) await standWorkBrowser(page, label);
    const stands = () => page.evaluate((labels) => {
      const paneOf = (label) => tabs.find((one) => one.label === label).pane;
      const talk = tabs.find((one) => one.kind === "term");
      return { groups: stageGroups().length, home: labels.map((label) => paneOf(label) === talk.pane), talkInFront: activeTabIn(talk.pane)?.id === talk.id };
    }, labels);
    for (const label of labels) {
      await page.evaluate((label) => document.querySelector(`.tab[data-tab="browser:${label}"]`).click(), label);
      await settled(page);
    }
    const picked = await stands();
    const fold = async (label) => {
      await page.evaluate((label) => {
        const tab = tabs.find((one) => one.label === label);
        setActiveTab(tab.id);
        groupOf(tab.pane).el.querySelector(".browser-workspace-collapse").click();
      }, label);
      await settled(page);
      return stands();
    };
    const second = await fold(labels[1]);
    const first = await fold(labels[0]);
    ok("two work browsers picked one after the other stand beside, and each one folded goes back to the conversation both left",
      picked.groups === 2 && !picked.home[0] && !picked.home[1] && second.groups === 2 && second.home[1] && !second.home[0] && second.talkInFront
        && first.groups === 1 && first.home[0] && first.talkInFront,
      JSON.stringify({ picked, second, first }));
    ok("folding two work browsers raises no page errors", faults.length === 0, faults.join("\n"));
  } finally { await page.close(); }
}

/* A divided stage: working in one side does not turn the other side's page. The side without the keyboard fell back to
 * the last tab of its strip, so a link opened beside the first of three terminals left the third one standing there. */
export async function testDividedStageKeepsItsPages(browser, origin, ok) {
  const { page, faults } = await standWindow(browser, origin, ROOMY_WINDOW);
  try {
    const fronts = () => page.evaluate(() => stageGroups()
      .map((group) => groupOf(group).el.querySelector(".tab.is-front")?.dataset.tab ?? null));
    const pick = async (id) => {
      await page.evaluate((id) => document.querySelector(`.tab[data-tab="${CSS.escape(id)}"]`).click(), id);
      await settled(page);
    };
    const first = await page.evaluate(async () => {
      const first = tabs.find((tab) => tab.kind === "term").id;
      await openTermTab({ placement: "tab" });
      await openTermTab({ placement: "tab" });
      return first;
    });
    await pick(first);
    await openByLink(page, "https://example.com/first-page");
    const opened = await fronts();
    const web = opened[1];
    ok("a link opened beside leaves the terminal the person was reading in front of its own side",
      opened.length === 2 && opened[0] === first && web?.startsWith("browser:"), JSON.stringify({ first, opened }));
    await pick(first);
    await openByLink(page, "https://example.com/second-page");
    await pick(web);
    await pick(first);
    const back = await fronts();
    ok("and pressing the terminal again leaves the page the person was reading in front of the other side",
      back.length === 2 && back[0] === first && back[1] === web, JSON.stringify({ first, web, back }));
    ok("a divided stage raises no page errors", faults.length === 0, faults.join("\n"));
  } finally { await page.close(); }
}

/* What is looked at next takes the side the last one stood in. A file or a helper's page set beside the terminal is the
 * only tab of its side: the next one pressed folded that side, and stood over the terminal instead. */
export async function testDividedStageKeepsTheGlance(browser, origin, ok) {
  const looks = {
    "a file of the tree": (name) => openFile(`/tmp/zerocode-window-test/${name}.rs`, { preview: true }),
    "a helper's page": (name) => {
      const tab = tabs.find((one) => one.kind === "term");
      return openHelperPage({ term: activePaneOf(tab), agent: "claude", worktree: tab.worktree, tab }, { id: name, name, state: "done" });
    },
  };
  for (const [what, look] of Object.entries(looks)) {
    const { page, faults } = await standWindow(browser, origin, ROOMY_WINDOW);
    try {
      const terminal = await page.evaluate(() => {
        window.__ANSWER__.read_text_file = () => ({ text: "x\n", mtime: 1, size: 2 });
        window.__ANSWER__.subagent_log = () => ({ found: true, next: 1, turns: [{ role: "assistant", text: "reading" }] });
        return tabs.find((one) => one.kind === "term").id;
      });
      const fronts = () => page.evaluate(() => stageGroups()
        .map((group) => groupOf(group).el.querySelector(".tab.is-front")?.dataset.tab ?? null));
      const looked = async (name) => {
        await page.evaluate(look, name);
        await settled(page);
        return page.evaluate(() => currentTab().id);
      };
      await dragTab(page, await looked("first"), 0, 0.97);
      const [second, atWork] = [await looked("second"), await fronts()];
      await page.evaluate((id) => document.querySelector(`.tab[data-tab="${CSS.escape(id)}"]`).click(), terminal);
      const [third, atTerminal] = [await looked("third"), await fronts()];
      ok(`${what} looked at next takes the side the last one stood in, and leaves the terminal in front of its own`,
        JSON.stringify([atWork, atTerminal]) === JSON.stringify([[terminal, second], [terminal, third]]) && second !== third,
        JSON.stringify({ terminal, second, atWork, third, atTerminal }));
      ok(`looking at ${what} from a side of its own raises no page errors`, faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
}

/* What the person is reading stays under their eyes when the stage divides, folds back, divides while their tab stands
 * behind another, and when their tab is taken to the other side: the page is moved in the document, and a browser
 * forgets how far a box was scrolled once it leaves it; and the words wrap anew at every width the side goes through
 * while the right column folds. */
export async function testDividedStageKeepsReading(browser, origin, ok) {
  // The row at the list's top, or the paragraph of it when the row began above, and how far from the top it stands.
  const talkOf = (page) => page.evaluate(() => {
    const list = document.querySelector(".pane-chat .helper-turns");
    const { top } = list.getBoundingClientRect();
    const inSight = (nodes) => [...nodes].findIndex((one) => one.getBoundingClientRect().bottom > top);
    const rows = [...list.querySelectorAll(":scope > :is([data-turn], .is-streaming)")];
    const row = rows[inSight(rows)];
    const parts = [...row.querySelectorAll("p")];
    const part = parts[inSight(parts)] ?? row;
    return { groups: stageGroups().length, toFoot: Math.round(chatFootGap(list)), row: rows.indexOf(row),
      part: parts.indexOf(part), under: Math.round(part.getBoundingClientRect().top - top), wide: list.clientWidth };
  });
  const words = "읽던 줄을 잃지 않아야 합니다. ".repeat(20);
  const said = (turns) => turns.map((text, at) => ({ role: at % 2 ? "assistant" : "user", text, message_index: at, session_id: "reading-session" }));
  const talks = said(Array.from({ length: 60 }, (_, at) => `${at}번째 말입니다. ${words}`));
  const answer = Array.from({ length: 40 }, (_, at) => `${at}번째 문단입니다. ${words}`).join("\n\n");
  const readers = {
    "at its foot": { turns: talks },
    "read from above": { turns: talks, wheel: -2400 },
    "read inside a long answer under its question": { turns: said(["먼저 한 말", "답", "긴 답을 주세요", answer]), pinned: true, wheel: 2400 },
    "read inside an answer still being written": { turns: said(["먼저 한 말", "답", "긴 답을 주세요"]), live: answer, wheel: -2400 },
  };
  for (const [reader, { turns, live = "", wheel = 0, pinned = false }] of Object.entries(readers)) {
    const { page, faults } = await standWindow(browser, origin, ROOMY_WINDOW);
    try {
      await openPaneConversation(page, turns);
      if (pinned) await page.evaluate(() => {
        const list = document.querySelector(".pane-chat .helper-turns");
        pinChatQuestion(list, [...list.querySelectorAll(":scope > .helper-turn.is-user")].at(-1));
      });
      if (live) {
        await page.evaluate((words) => {
          const term = activePaneOf(currentTab());
          const piece = { voice: "assistant", id: "writing", said: words, done: false };
          wearLivePiece(piece);
          paneLive.set(term, [piece]);
          paintPaneLive(term);
        }, live);
        await settled(page);
      }
      if (wheel !== 0) {
        const spot = await page.locator(".pane-chat .helper-turns").boundingBox();
        await page.mouse.move(spot.x + spot.width / 2, spot.y + spot.height / 2);
        await page.mouse.wheel(0, wheel);
      }
      await settled(page);
      const talk = await page.evaluate(() => currentTab().id);
      const whole = await talkOf(page);
      await openByLink(page, "https://example.com/while-reading");
      const beside = await talkOf(page);
      await page.evaluate(() => closeTab(tabs.findLast((tab) => tab.kind === "browser").id));
      await settled(page);
      const back = await talkOf(page);
      await page.evaluate(() => openTermTab({ placement: "tab" }));
      await settled(page);
      await openByLink(page, "https://example.com/from-another-tab");
      await page.evaluate((id) => document.querySelector(`.tab[data-tab="${CSS.escape(id)}"]`).click(), talk);
      await settled(page);
      const returned = await talkOf(page);
      const side = await page.evaluate(() => tabs.findLast((one) => one.kind === "browser").pane);
      await dragTab(page, talk, side);
      const taken = await talkOf(page);
      const went = beside.groups === 2 && beside.wide < whole.wide && back.groups === 1 && returned.groups === 2
        && await page.evaluate(({ side, talk }) => activeTabIn(side).id === talk, { side, talk });
      const same = wheel === 0 ? (at) => at.toFoot <= 2
        : (at) => at.toFoot > 500 && at.row === whole.row && at.part === whole.part && Math.abs(at.under - whole.under) <= 2;
      const steps = { whole, beside, back, returned, taken };
      const lost = Object.keys(steps).filter((step) => !same(steps[step]));
      ok(`a conversation ${reader} stays there: the stage divides, folds back, divides behind another tab, and its tab goes to the other side`,
        went && lost.length === 0 && (!(pinned || live) || whole.part > 5), JSON.stringify({ lost, went, ...steps }));
      ok(`a conversation ${reader} raises no page errors across a division`, faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
}

export async function testBrowserBeside(browser, origin, ok) {
  await testPickedWorkBrowser(browser, origin, ok);
  await testFoldedWorkBrowsers(browser, origin, ok);
  await testDividedStageKeepsItsPages(browser, origin, ok);
  await testDividedStageKeepsReading(browser, origin, ok);
  await testDividedStageKeepsTheGlance(browser, origin, ok);
  let narrowStage = null;
  {
    const { page, faults } = await standWindow(browser, origin, DEFAULT_WINDOW);
    try {
      const before = await seen(page);
      narrowStage = before.stage;
      await openByLink(page, "https://example.com/by-link");
      const linked = await seen(page);
      ok("a link opened beside a group too narrow to divide is a tab of that group, the whole group wide",
        linked.groups === before.groups && linked.browsers === 1
          && linked.lastPane === before.terminalPane && linked.front === "browser" && wholeStage(linked.lastWidth, before.stage),
        JSON.stringify({ before, linked }));
      ok("a browser that is a tab of the group in front leaves the file column as it stood",
        linked.asideFolded === before.asideFolded && linked.aside === before.aside, JSON.stringify({ before, linked }));
      ok("a narrow window's link raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    const { page, faults } = await standWindow(browser, origin, DEFAULT_WINDOW);
    try {
      const before = await seen(page);
      await openByPaletteSplit(page);
      const split = await seen(page);
      ok("the palette's 「옆에 분할」 divides a narrow group all the same: the person chose it by hand",
        split.groups === before.groups + 1 && split.lastPane !== before.terminalPane && split.lastWidth * 2 <= split.stage,
        JSON.stringify({ before, split }));
      // A seat that already stands to the right is reused whatever its width: nothing new is divided.
      await page.evaluate(() => setActiveTab(tabs.find((one) => one.kind === "term").id));
      await openByLink(page, "https://example.com/joins");
      const joined = await seen(page);
      ok("a link opened beside a group with a right-hand neighbour joins that neighbour as a tab",
        joined.groups === split.groups && joined.browsers === 2 && joined.lastPane === split.lastPane,
        JSON.stringify({ split, joined }));
      ok("the palette's split raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    const { page, faults } = await standWindow(browser, origin, ROOMY_WINDOW);
    try {
      const before = await seen(page);
      await openByLink(page, "https://example.com/roomy");
      const linked = await seen(page);
      ok("a link opened beside a group with room divides it, as before",
        linked.groups === before.groups + 1 && linked.lastPane !== before.terminalPane && linked.lastWidth * 2 <= linked.stage,
        JSON.stringify({ before, linked }));
      ok("while a browser stands beside, the file column is folded and the page has its width too",
        before.asideFolded === false && before.aside > 0 && linked.asideFolded === true && linked.aside === 0
          && linked.stage >= before.stage + before.aside - 2 && linked.lastWidth > before.stage / 2 + before.aside / 2 - 8,
        JSON.stringify({ before, linked }));
      await page.evaluate(() => closeTab(tabs.find((one) => one.kind === "browser").id));
      await settled(page);
      const closed = await seen(page);
      ok("and comes back when the browser beside is closed",
        closed.browsers === 0 && closed.asideFolded === false && closed.aside === before.aside && closed.stage === before.stage,
        JSON.stringify({ before, closed }));
      // The person opens the column again while a browser stands beside: it stays as they left it, both ways.
      await openByLink(page, "https://example.com/roomy-two");
      await page.evaluate(() => document.getElementById("toggle-aside").click());
      await settled(page);
      const reopened = await seen(page);
      await page.evaluate(() => closeTab(tabs.find((one) => one.kind === "browser").id));
      await settled(page);
      const kept = await seen(page);
      ok("a file column the person opened again beside a browser stays open, then and after the browser closes",
        reopened.asideFolded === false && reopened.aside === before.aside && kept.asideFolded === false,
        JSON.stringify({ reopened, kept }));
      // Opened again and then folded by the person's own press: that fold is theirs too, and a closing browser
      // leaves it.
      await openByLink(page, "https://example.com/roomy-refolded");
      await page.evaluate(() => document.getElementById("toggle-aside").click());
      await settled(page);
      await page.evaluate(() => document.getElementById("toggle-aside").click());
      await settled(page);
      await page.evaluate(() => closeTab(tabs.find((one) => one.kind === "browser").id));
      await settled(page);
      const refolded = await seen(page);
      ok("a file column the person opened and folded again beside a browser stays folded when the browser closes",
        refolded.browsers === 0 && refolded.asideFolded === true, JSON.stringify(refolded));
      await page.evaluate(() => document.getElementById("toggle-aside").click());
      await settled(page);
      // And one the person folded themselves is theirs: a browser beside neither opens it nor, closing, unfolds it.
      await page.evaluate(() => document.getElementById("toggle-aside").click());
      await settled(page);
      await openByLink(page, "https://example.com/roomy-three");
      await page.evaluate(() => closeTab(tabs.find((one) => one.kind === "browser").id));
      await settled(page);
      const own = await seen(page);
      ok("a file column the person folded themselves stays folded after a browser beside comes and goes",
        own.browsers === 0 && own.asideFolded === true, JSON.stringify(own));
      ok("the rule's width, read from the window's own source, lies between the two stages measured here",
        Number.isInteger(BESIDE_MIN) && narrowStage < BESIDE_MIN && BESIDE_MIN <= before.stage,
        JSON.stringify({ rule: BESIDE_MIN, narrowStage, roomyStage: before.stage }));
      ok("a roomy window's link raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    // A browser that joins a right-hand neighbour without taking the keyboard still comes to that group's front, so
    // it shows beside: the column folds for it once and stays folded — no fold and give-back in the same breath.
    const { page, faults } = await standWindow(browser, origin, ROOMY_WINDOW);
    try {
      await page.evaluate(async () => {
        const source = currentTab();
        const right = splitStageBesideFocused("horizontal");
        await openTermTab({ placement: "tab" });
        const side = currentTab();
        side.pane = right;
        setActiveTab(side.id);
        setActiveTab(source.id);
        // Every change of the column's folded state, in order.
        window.__folds = [];
        const bench = document.getElementById("workbench");
        let was = bench.classList.contains("is-aside-folded");
        new MutationObserver(() => {
          const now = bench.classList.contains("is-aside-folded");
          if (now !== was) window.__folds.push(now);
          was = now;
        }).observe(bench, { attributes: true, attributeFilter: ["class"] });
      });
      await settled(page);
      const before = await seen(page);
      await page.evaluate(() => openBrowserTab("https://example.com/joins-quietly", { beside: true, focus: false }));
      await settled(page);
      const joined = await page.evaluate(() => {
        const tab = tabs.find((one) => one.kind === "browser");
        return { ...window.__besideSeen(), shows: activeTabIn(tab.pane)?.id === tab.id, folds: window.__folds };
      });
      ok("a browser that joins a neighbour without the keyboard shows beside, and the file column folds for it once",
        before.groups === 2 && joined.groups === 2 && joined.browsers === 1 && joined.shows === true
          && joined.front === "term" && joined.asideFolded === true && JSON.stringify(joined.folds) === "[true]",
        JSON.stringify({ before, joined }));
      ok("the neighbour's quiet browser raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    const { page, faults } = await standWindow(browser, origin, DEFAULT_WINDOW);
    try {
      await standWorkBrowser(page);
      const before = await seen(page);
      await page.evaluate(() => document.querySelector("#browser-workspace-launcher").click());
      await settled(page);
      const watched = await seen(page);
      ok("「옆에 작업 보기」 divides a narrow group all the same: its own words ask for the side",
        before.front === "term" && watched.groups === before.groups + 1 && watched.front === "browser"
          && watched.frontPane !== before.terminalPane && watched.lastWidth * 2 <= watched.stage,
        JSON.stringify({ before, watched }));
      await page.evaluate(() => document.querySelector("#browser-workspace-launcher").click());
      await settled(page);
      const folded = await seen(page);
      ok("and folding it puts the terminal back in front, the stage as it was",
        folded.groups === before.groups && folded.front === "term" && folded.frontPane === before.terminalPane,
        JSON.stringify({ before, folded }));
      ok("the watched work browser raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    // A column the person opened again while a browser shows beside is theirs for as long as one shows there. The
    // column is folded when a browser ARRIVES beside where none showed; another one arriving beside the first — by a
    // link, or by 「옆에 작업 보기」 — folded it a second time over the seven tabs the person had just opened (Codex
    // review t-130084, 2026-11-25).
    const { page, faults } = await standWindow(browser, origin, ROOMY_WINDOW);
    try {
      await standWorkBrowser(page);
      const facts = () => page.evaluate(() => {
        const shown = tabs.filter((one) => one.kind === "browser" && activeTabIn(one.pane)?.id === one.id);
        return {
          groups: stageGroups().length,
          front: currentTab()?.kind ?? null,
          showing: shown.map((one) => one.label),
          beside: stageGroups().length > 1 && shown.length > 0,
          asideFolded: folded.aside,
          aside: Math.round(document.querySelector("aside.files")?.getBoundingClientRect().width ?? 0),
        };
      });
      const toTerminal = () => page.evaluate(() => setActiveTab(tabs.find((one) => one.kind === "term").id));
      await openByLink(page, "https://example.com/shows-beside");
      const first = await facts();
      await page.evaluate(() => document.getElementById("toggle-aside").click());
      await settled(page);
      const reopened = await facts();
      await toTerminal();
      await openByLink(page, "https://example.com/arrives-beside");
      const second = await facts();
      ok("a file column the person opened again stays open when another browser arrives beside one that shows",
        first.beside && first.asideFolded === true && reopened.beside && reopened.asideFolded === false && reopened.aside > 0
          && second.groups === first.groups && second.beside && second.asideFolded === false && second.aside === reopened.aside,
        JSON.stringify({ first, reopened, second }));
      // Both leave: nothing shows beside, and the column is as the person left it. The next browser to arrive beside
      // folds it, as the first did — the rule's first half still stands.
      await page.evaluate(async () => {
        for (const one of tabs.filter((tab) => tab.kind === "browser" && !tab.agentWorkspace)) await closeTab(one.id);
      });
      await settled(page);
      const emptied = await facts();
      await openByLink(page, "https://example.com/arrives-alone");
      const again = await facts();
      ok("with no browser left beside, the next one to arrive folds the column as the first did",
        emptied.showing.length === 0 && emptied.asideFolded === false && again.beside && again.asideFolded === true,
        JSON.stringify({ emptied, again }));
      // And 「옆에 작업 보기」 is an arrival like a link's: beside a browser that already shows, it leaves the column
      // the person opened.
      await page.evaluate(() => document.getElementById("toggle-aside").click());
      await settled(page);
      const reopenedAgain = await facts();
      await toTerminal();
      await page.evaluate(() => document.querySelector("#browser-workspace-launcher").click());
      await settled(page);
      const watched = await facts();
      ok("and 「옆에 작업 보기」 beside a browser that shows leaves the column the person opened",
        reopenedAgain.beside && reopenedAgain.asideFolded === false && watched.groups === again.groups
          && watched.front === "browser" && watched.showing.includes("browser-960")
          && watched.asideFolded === false && watched.aside === reopenedAgain.aside,
        JSON.stringify({ again, reopenedAgain, watched }));
      ok("the reopened column raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  // The Jira card's 「ZeroCode 브라우저에서 열기」 stands its page where the + palette last stood a browser. A split
  // chosen there is the person's hand here too, so a narrow group is divided for it as the palette divides it; the
  // room rule had made it a tab of the group in front (Codex review t-130084, 2026-11-25). A chosen single tab is
  // a tab, as before. And where nothing was ever chosen, the palette's default is not the person's word: the door
  // is then one nobody asked to split for, and a narrow group stays whole.
  for (const chosen of ["split", "single", null]) {
    const { page, faults } = await standWindow(browser, origin, DEFAULT_WINDOW);
    try {
      const before = await seen(page);
      await page.evaluate((chosen) => {
        if (chosen === null) localStorage.removeItem(BROWSER_PLACEMENT_KEY);
        else rememberBrowserPlacement(chosen);
        jiraItem = { url: "https://example.com/browse/ACME-1" };
        document.getElementById("jira-item-open-app").click();
      }, chosen);
      await page.waitForFunction(() => tabs.some((one) => one.kind === "browser"));
      await settled(page);
      const opened = await seen(page);
      if (chosen === "split") {
        ok("the Jira card's browser door honours a split the person chose in the palette: a narrow group is divided for it",
          before.stage < BESIDE_MIN && opened.browsers === 1 && opened.groups === before.groups + 1
            && opened.lastPane !== before.terminalPane && opened.lastWidth * 2 <= opened.stage,
          JSON.stringify({ rule: BESIDE_MIN, before, opened }));
      } else {
        ok(chosen === "single" ? "and a single tab chosen there is a tab of the group in front, the whole group wide"
          : "and with no choice ever made there, the door is one nobody asked to split for: a narrow group stays whole",
          before.stage < BESIDE_MIN && opened.browsers === 1 && opened.groups === before.groups
            && opened.lastPane === before.terminalPane && wholeStage(opened.lastWidth, before.stage),
          JSON.stringify({ rule: BESIDE_MIN, before, opened }));
      }
      ok(`the Jira card's door (${chosen ?? "no choice"}) raises no page errors`, faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { files, origin } = await createWindowServer();
  const browser = await chromium.launch({ headless: true });
  let failed = 0;
  try {
    await testBrowserBeside(browser, origin, (name, pass, details = "") => {
      console.log(`${pass ? "PASS" : "FAIL"} ${name}${!pass ? `\n${details}` : ""}`);
      if (!pass) failed++;
    });
  } finally { await browser.close(); files.close(); }
  if (failed) process.exitCode = 1;
}
