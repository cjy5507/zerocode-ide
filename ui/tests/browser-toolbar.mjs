/* The browser pane's toolbar in a narrow pane.
 *
 * The layout survives a 320px pane the way it survives a 320px window: a toolbar wraps, and no fixed minimum hides an
 * action. The toolbar held ten buttons and the address in one row that did not wrap, so in the pane a split leaves at
 * the window's default size (320px) the last two — 「기본 브라우저로 열기」 and the ⚙ menu — stood outside the pane,
 * where nothing could press them, and the address was a 44px stub. Measured, 2026-11-25: one row needed 360px.
 * Those two doors now stand in the ⚙ menu: eight buttons and the address need 300px, so the default window's split
 * fits one row again and the two rows are for what is narrower still — a third column, a window under the default.
 *
 * What is held here: a pane too narrow for one row stands the toolbar in two — the navigation and the address above,
 * the tools below — with every control inside the pane and under the pointer; a pane wide enough keeps the one row it
 * had; the rows follow the pane as it is resized; and the page begins under whatever the toolbar's height is. And
 * the ⚙ button owns the menus it raises: it says it has one, and Escape gives the keyboard back to it. A chord
 * pressed while that menu is on its way out is the page's, not the window's.
 *
 *   node ui/tests/browser-toolbar.mjs
 *   WINDOW_SUITES=browser-toolbar node ui/tests/window.mjs */
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import { chromium, createWindowServer, openWindowTestPage } from "./window-boot.mjs";

/* The window's default size (crates/zerocode-shell/tauri.conf.json). A browser beside folds the file column
 * (browser-beside.mjs), so its split leaves about 495px. */
const DEFAULT_WINDOW = { width: 1280, height: 800 };
/* A window near its smallest: a split leaves about 260px, less than one row needs. */
const NARROW_WINDOW = { width: 800, height: 800 };
/* A window whose split leaves a pane one row fits in with room to spare. */
const ROOMY_WINDOW = { width: 1400, height: 800 };
/* The toolbar's own controls: three to navigate, the address, four tools and the menu. */
const CONTROLS = 9;

async function standBrowser(browser, origin, viewport, { beside }) {
  const opened = await openWindowTestPage(browser, origin, { context: { viewport } });
  await opened.page.waitForFunction(() => {
    const terminal = tabs.find((tab) => tab.kind === "term");
    return !!terminal && activePaneOf(terminal) !== null;
  });
  await opened.page.evaluate(async ({ beside }) => {
    window.__ANSWER__.browser_place = () => null;
    window.__ANSWER__.browser_zoom = () => null;
    window.__ANSWER__.open_browser_pane = () => "browser-930";
    // The palette's own 「옆에 분할」: the person's hand divides a narrow group (browser-beside.mjs).
    const label = await openBrowserTab("https://example.com/docs/getting-started", beside ? { beside: true, splitNarrow: true } : {});
    for (const hear of window.__LISTENERS__["browser:nav"] ?? []) {
      hear({ payload: { label, url: "https://example.com/docs/getting-started", state: "finished" } });
    }
  }, { beside });
  await settled(opened.page);
  return opened;
}

/* The pane's observers have answered, the file column has finished easing, and the frame after is painted. */
const settled = async (page) => {
  const frames = () => page.evaluate(() => new Promise((done) => {
    requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(done, 60)));
  }));
  await frames();
  await page.waitForFunction(() => !document.getElementById("workbench").classList.contains("is-folding"));
  await frames();
};

/* The toolbar as the person meets it: the pane's width, every shown control's box inside the pane, whether the pointer
 * at its centre lands on it, and where the page begins. */
const toolbar = (page) => page.evaluate(() => {
  const tab = tabs.find((one) => one.kind === "browser" && one.label === "browser-930");
  const host = groupOf(tab.pane).browserView;
  const pane = host.getBoundingClientRect();
  const bar = host.querySelector(".browser-toolbar");
  const controls = [...bar.children].filter((node) => node.checkVisibility()).map((node) => {
    const box = node.getBoundingClientRect();
    const under = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    return {
      name: [...node.classList].at(-1),
      left: Math.round(box.left - pane.left),
      right: Math.round(box.right - pane.left),
      top: Math.round(box.top - pane.top),
      reachable: under !== null && (under === node || node.contains(under)),
    };
  });
  const barBox = bar.getBoundingClientRect();
  const padding = parseFloat(getComputedStyle(bar).paddingRight);
  return {
    pane: Math.round(pane.width),
    padding,
    controls,
    rows: [...new Set(controls.map((one) => one.top))].sort((left, right) => left - right),
    barBottom: Math.round(barBox.bottom - pane.top),
    pageTop: Math.round(host.querySelector(".browser-body").getBoundingClientRect().top - pane.top),
    lifted: host.querySelector(".browser-address").classList.contains("is-overlaying"),
  };
});

const outside = (seen) => seen.controls.filter((one) => one.left < 0 || one.right > seen.pane || !one.reachable)
  .map((one) => one.name);
const NAVIGATION = ["browser-back", "browser-forward", "browser-reload", "browser-address-slot"];

export async function testBrowserToolbar(browser, origin, ok) {
  {
    const { page, faults } = await standBrowser(browser, origin, NARROW_WINDOW, { beside: true });
    try {
      const narrow = await toolbar(page);
      ok("a browser pane too narrow for one toolbar row keeps every control inside it and under the pointer",
        narrow.pane < 300 && narrow.controls.length === CONTROLS && outside(narrow).length === 0,
        JSON.stringify({ pane: narrow.pane, outside: outside(narrow), controls: narrow.controls }));
      const above = narrow.controls.filter((one) => one.top === narrow.rows[0]).map((one) => one.name);
      const below = narrow.controls.filter((one) => one.top === narrow.rows[1]).map((one) => one.name);
      const address = narrow.controls.find((one) => one.name === "browser-address-slot");
      ok("its toolbar stands in two rows: the navigation and the address above, the tools below, the address to the pane's edge",
        narrow.rows.length === 2 && JSON.stringify(above) === JSON.stringify(NAVIGATION)
          && below.length === CONTROLS - NAVIGATION.length
          && below.at(-1) === "browser-menu" && address.right >= narrow.pane - narrow.padding - 1,
        JSON.stringify({ rows: narrow.rows, above, below, address, pane: narrow.pane }));
      ok("the page begins under the toolbar's two rows", narrow.pageTop >= narrow.barBottom,
        JSON.stringify({ barBottom: narrow.barBottom, pageTop: narrow.pageTop }));
      await page.evaluate(() => {
        const tab = tabs.find((one) => one.kind === "browser" && one.label === "browser-930");
        groupOf(tab.pane).browserView.querySelector(".browser-address").focus();
      });
      await settled(page);
      const focused = await toolbar(page);
      ok("an address that has the row to itself is typed where it stands, not lifted over the toolbar",
        focused.lifted === false && outside(focused).length === 0, JSON.stringify({ lifted: focused.lifted, outside: outside(focused) }));
      // The hand leaves the address: in one row a focused address under 220px is lifted over the buttons, as before.
      await page.evaluate(() => document.activeElement?.blur());
      await page.setViewportSize(ROOMY_WINDOW);
      await settled(page);
      const widened = await toolbar(page);
      ok("the same pane widened past one row's need stands the toolbar in one row again",
        widened.pane >= 300 && widened.rows.length === 1 && outside(widened).length === 0,
        JSON.stringify({ pane: widened.pane, rows: widened.rows, outside: outside(widened) }));
      await page.setViewportSize(NARROW_WINDOW);
      await settled(page);
      const narrowed = await toolbar(page);
      ok("and narrowed again, in two", narrowed.rows.length === 2 && outside(narrowed).length === 0,
        JSON.stringify({ pane: narrowed.pane, rows: narrowed.rows, outside: outside(narrowed) }));
      ok("the narrow toolbar raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    const { page, faults } = await standBrowser(browser, origin, DEFAULT_WINDOW, { beside: true });
    try {
      const split = await toolbar(page);
      ok("the default window's split fits the toolbar in one row, the menu inside the pane",
        split.pane >= 300 && split.rows.length === 1 && split.controls.length === CONTROLS
          && outside(split).length === 0 && split.controls.at(-1).name === "browser-menu",
        JSON.stringify({ pane: split.pane, rows: split.rows, outside: outside(split), last: split.controls.at(-1) }));
      ok("the default split's toolbar raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    // The markup's text-size popover opens from the right of its toolbar: it hangs from its own button's right edge
    // and is never wider than the split pane leaves. Its wrapper is not the toolbar's last span — a divider follows
    // it — so a rule keyed to the last one never applied, and its cap was the window's width (review 199 ⑤).
    // Where the toolbar wraps and the button begins a row, that edge leaves no room on its left: the popover moves
    // inside the pane, and its first and last sizes can both be pressed (review 199-fixes A5).
    const { page, faults } = await standBrowser(browser, origin, NARROW_WINDOW, { beside: true });
    try {
      await page.evaluate(async () => {
        window.__ANSWER__.browser_snapshot = () =>
          "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        const host = groupOf(tabs.find((one) => one.label === "browser-930").pane).browserView;
        host.querySelector(".browser-btn.browser-markup").click();
        for (let turn = 0; turn < 100 && !host.querySelector(".browser-markup-fontsize"); turn += 1) {
          await new Promise((done) => setTimeout(done, 20));
        }
      });
      // The popover opened where the pane stands now (closed first if it was open), and where it fell.
      const opened = () => page.evaluate(() => {
        const host = groupOf(tabs.find((one) => one.label === "browser-930").pane).browserView;
        const door = host.querySelector(".browser-markup-fontsize");
        const wrap = door.parentElement;
        const pop = wrap.querySelector(".browser-markup-pop");
        if (!pop.hidden) door.click();
        door.click();
        const pane = host.getBoundingClientRect();
        const box = pop.getBoundingClientRect();
        const sizes = [...pop.querySelectorAll(".browser-markup-size")];
        const pressable = (one) => {
          const at = one.getBoundingClientRect();
          const hit = document.elementFromPoint(at.left + at.width / 2, at.top + at.height / 2);
          return at.left >= pane.left && at.right <= pane.right && !!hit && one.contains(hit);
        };
        const token = (name) => parseFloat(getComputedStyle(document.documentElement).getPropertyValue(name));
        return {
          pane: pane.width,
          paneLeft: pane.left,
          paneRight: pane.right,
          gutter: token("--space-5"),
          edge: token("--space-3"),
          open: !pop.hidden,
          rowStart: wrap.getBoundingClientRect().top > wrap.previousElementSibling.getBoundingClientRect().top + 1,
          wrapRight: wrap.getBoundingClientRect().right,
          popLeft: box.left,
          popRight: box.right,
          popWidth: box.width,
          cap: parseFloat(getComputedStyle(pop).maxWidth),
          first: pressable(sizes[0]),
          last: pressable(sizes.at(-1)),
        };
      });
      const inside = (one) => one.open && one.popLeft >= one.paneLeft && one.popRight <= one.paneRight;
      const split = await opened();
      const room = split.wrapRight - split.popWidth >= split.paneLeft + split.edge;
      ok("the markup's text-size popover hangs from its button's right edge where the pane leaves room, stays in the pane, and is no wider than the split pane leaves",
        inside(split) && (!room || Math.abs(split.popRight - split.wrapRight) <= 1)
          && split.cap <= split.pane - split.gutter,
        JSON.stringify({ room, ...split }));
      let start = null;
      for (let width = NARROW_WINDOW.width - 8; width >= 480 && !start; width -= 8) {
        await page.setViewportSize({ width, height: NARROW_WINDOW.height });
        await settled(page);
        const one = await opened();
        if (one.rowStart) start = { width, ...one };
      }
      ok("where the toolbar wraps and the text-size button begins a row, the popover moves inside the pane: its first and last sizes can both be pressed",
        !!start && inside(start) && start.first && start.last,
        JSON.stringify(start));
      ok("the markup popover raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    // The strips under the toolbar keep their hands inside a narrow pane too. The form-fill strip's own rule says
    // its acts fold under its words at a narrow pane; they stood in one line instead, and at 320px the second
    // address and 「닫기」 were outside the pane (measured 2026-11-25).
    const { page, faults } = await standBrowser(browser, origin, NARROW_WINDOW, { beside: true });
    try {
      const acts = await page.evaluate(() => {
        const tab = tabs.find((one) => one.label === "browser-930");
        tab.fillOffer = newFillOffer(tab.url, {
          addresses: [{ id: "a1", label: "가짜 주소 하나 · 서울시 중구 세종대로 110" },
            { id: "a2", label: "가짜 주소 둘 · 성남시 분당구 판교역로 235" }],
          entries: [{ name: "email", label: "dev@example.com" }],
        });
        paintBrowserView(tab);
        const host = groupOf(tab.pane).browserView;
        const pane = host.getBoundingClientRect();
        return {
          pane: Math.round(pane.width),
          acts: [...host.querySelectorAll(".browser-fillbar-act")].map((node) => {
            const box = node.getBoundingClientRect();
            const under = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
            return { words: node.textContent, left: Math.round(box.left - pane.left), right: Math.round(box.right - pane.left),
              reachable: under !== null && (under === node || node.contains(under)) };
          }),
        };
      });
      const lost = acts.acts.filter((one) => one.left < 0 || one.right > acts.pane || !one.reachable).map((one) => one.words);
      ok("the form-fill strip folds its acts inside a narrow pane: both addresses, the entry and 「닫기」 can be pressed",
        acts.pane < 360 && acts.acts.length === 4 && lost.length === 0, JSON.stringify({ lost, ...acts }));
      ok("the folded form-fill strip raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    const { page, faults } = await standBrowser(browser, origin, DEFAULT_WINDOW, { beside: false });
    try {
      const wide = await toolbar(page);
      ok("a pane wide enough keeps the one toolbar row it had, the address taking what the buttons leave",
        wide.pane >= 300 && wide.rows.length === 1 && wide.controls.length === CONTROLS && outside(wide).length === 0
          && wide.barBottom <= 40,
        JSON.stringify({ pane: wide.pane, rows: wide.rows, barBottom: wide.barBottom, outside: outside(wide) }));
      // One picture, one meaning: the globe is the built-in browser (the link menu's row, the tab, the palette's
      // rows), the arrow leaving a box is a door to the outside, and finding is the magnifier every search field wears.
      const marks = await page.evaluate(async () => {
        const mark = (node) => node?.querySelector("use")?.getAttribute("href") ?? null;
        const tab = document.querySelector('.tab[data-tab="browser:browser-930"]');
        const host = groupOf(tabs.find((one) => one.label === "browser-930").pane).browserView;
        openTabCreate(document.querySelector(".tab-new"));
        await new Promise((done) => setTimeout(done, 120));
        const rows = [...document.querySelectorAll("#tab-create-pop .tc-row")]
          .filter((row) => row.textContent.includes(t("tabs.newBrowser", "새 브라우저 탭")))
          .map(mark);
        closeTabCreate("test");
        return { tab: mark(tab), find: mark(host.querySelector(".browser-find")), rows };
      });
      ok("a browser's tab and the palette's browser rows wear the globe, and the find button the magnifier",
        marks.tab === "#i-globe" && marks.find === "#i-search" && marks.rows.length === 2
          && marks.rows.every((one) => one === "#i-globe"),
        JSON.stringify(marks));
      ok("the wide toolbar raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
  {
    // The ⚙ menu, and the viewport list one of its rows opens, are raised by the toolbar's own button. The shared
    // menu hands the keyboard back to whoever raised it and to the worktree list when nobody is named, which is
    // where Escape left a person who had been in the browser (Codex review t-130084, 2026-11-25). The button also
    // says it has a menu, so that the menu being up can be read off it.
    const { page, faults } = await standBrowser(browser, origin, DEFAULT_WINDOW, { beside: false });
    try {
      await page.evaluate(() => { window.__ANSWER__.browser_profiles = () => []; });
      const gear = () => page.evaluate(() => {
        const host = groupOf(tabs.find((one) => one.label === "browser-930").pane).browserView;
        const button = host.querySelector(".browser-menu");
        const focus = document.activeElement;
        return {
          popup: button.getAttribute("aria-haspopup"),
          expanded: button.getAttribute("aria-expanded"),
          menuUp: !document.getElementById("sidebar-menu").hidden,
          focusOnGear: focus === button,
          focusInMenu: !!focus?.closest("#sidebar-menu"),
          focus: focus?.id || [...(focus?.classList ?? [])].join(".") || focus?.tagName || null,
          focused: focus?.textContent.trim().slice(0, 24) ?? null,
        };
      });
      const raise = async () => {
        await page.evaluate(() => {
          const host = groupOf(tabs.find((one) => one.label === "browser-930").pane).browserView;
          const button = host.querySelector(".browser-menu");
          button.focus();
          button.click();
        });
        await page.waitForFunction(() => !document.getElementById("sidebar-menu").hidden);
      };
      const escape = async () => {
        await page.keyboard.press("Escape");
        await page.waitForFunction(() => document.getElementById("sidebar-menu").hidden);
      };
      const resting = await gear();
      await raise();
      const up = await gear();
      ok("the ⚙ button says it has a menu, and says so while that menu is up",
        resting.popup === "menu" && resting.expanded === "false" && up.menuUp && up.expanded === "true" && up.focusInMenu,
        JSON.stringify({ resting, up }));
      await escape();
      const closed = await gear();
      ok("Escape from the ⚙ menu gives the keyboard back to the ⚙ button",
        closed.focusOnGear && closed.expanded === "false", JSON.stringify(closed));
      await raise();
      const sizes = await page.evaluate(() => {
        const words = t("browser.viewport", "뷰포트 크기");
        const row = [...document.querySelectorAll("#sidebar-menu .sidebar-menu-item")]
          .find((node) => node.textContent.trim().startsWith(words));
        row?.click();
        return !!row;
      });
      await page.waitForFunction(() => !document.getElementById("sidebar-menu").hidden
        && document.querySelectorAll('#sidebar-menu [role="menuitemradio"]').length === 8);
      const picking = await gear();
      await escape();
      const picked = await gear();
      ok("and from the viewport list that menu opened: the list stands under the same button, and Escape returns there",
        sizes && picking.expanded === "true" && picking.focusInMenu && picked.focusOnGear && picked.expanded === "false",
        JSON.stringify({ sizes, picking, picked }));
      // A menu the person has left holds no keys. The shared menu stays drawn for `--motion-fast` after it starts to
      // close, and the page stays hidden under it for that long, but a chord pressed in that time is the page's. It
      // was read as nobody's: ⌘R did nothing, and ⌘= changed the whole window's scale and wrote that to the settings
      // (Codex review t-130464, 2026-11-25). Both roads out of the menu are walked: Escape, and a row — the
      // developer tools, which were a toolbar button with no menu to leave.
      const leaving = await page.evaluate(async () => {
        const menu = document.getElementById("sidebar-menu");
        const tab = tabs.find((one) => one.label === "browser-930");
        const button = groupOf(tab.pane).browserView.querySelector(".browser-menu");
        const said = [];
        const held = { zoom: window.__ANSWER__.browser_zoom };
        window.__ANSWER__.browser_zoom = () => (said.push("zoom"), null);
        window.__ANSWER__.browser_reload = () => (said.push("reload"), null);
        window.__ANSWER__.browser_devtools = () => null;
        const until = async (test) => {
          for (let turn = 0; turn < 200 && !test(); turn += 1) await new Promise((done) => setTimeout(done, 10));
          return test();
        };
        const chord = (key) => window.dispatchEvent(
          new KeyboardEvent("keydown", { key, ...window.__TEST_PRIMARY_EVENT__, cancelable: true }));
        const pressWhileLeaving = async (leave) => {
          button.click();
          await until(() => !menu.hidden && !menu.classList.contains("is-closing"));
          const scale = uiZoomLevel;
          said.length = 0;
          leave();
          // Read in the same task as the leaving: the menu is still drawn, and is on its way out.
          const drawn = !menu.hidden && menu.classList.contains("is-closing");
          chord("r");
          chord("=");
          const seen = { drawn, said: said.join(), windowScaleKept: uiZoomLevel === scale };
          if (uiZoomLevel !== scale) await setUiZoomLevel(scale);
          await until(() => menu.hidden);
          browserZoomStep(tab, 0);
          return seen;
        };
        const byEscape = await pressWhileLeaving(() => window.dispatchEvent(
          new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })));
        const byRow = await pressWhileLeaving(() => [...menu.querySelectorAll(".sidebar-menu-item")]
          .find((one) => one.textContent === t("browser.devtools", "개발자 도구"))?.click());
        window.__ANSWER__.browser_zoom = held.zoom;
        delete window.__ANSWER__.browser_reload;
        delete window.__ANSWER__.browser_devtools;
        return { byEscape, byRow };
      });
      ok("a chord pressed while the ⚙ menu is on its way out is the page's — ⌘R reloads it and ⌘= zooms it, the window's scale untouched — after Escape and after a row",
        [leaving.byEscape, leaving.byRow].every((one) => one.drawn && one.said === "reload,zoom" && one.windowScaleKept),
        JSON.stringify(leaving));
      ok("the ⚙ menu raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await page.close(); }
  }
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { files, origin } = await createWindowServer();
  const browser = await chromium.launch({ headless: true });
  let failed = 0;
  try {
    await testBrowserToolbar(browser, origin, (name, pass, details = "") => {
      console.log(`${pass ? "PASS" : "FAIL"} ${name}${!pass ? `\n${details}` : ""}`);
      if (!pass) failed++;
    });
  } finally { await browser.close(); files.close(); }
  if (failed) process.exitCode = 1;
}
