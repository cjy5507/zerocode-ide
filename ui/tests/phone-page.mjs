// The phone web app (ui/phone/), served as the phone link serves it — the
// app's own files at the root and the window's tokens beside them — with a
// fixture behind its four API paths. It checks what a person sees before and
// after pairing: a card the script hides is gone from the page, not merely
// marked hidden (2026-11-11 WebKit audit: `display: grid` on the cards beat
// the attribute, and a paired phone still showed the pairing card).
//
// The later checks hold every request until the check answers it, on a clock
// the check moves, for what a phone on a weak link meets (t-189585): a reply
// that comes late, out of order or after its pairing was replaced; a refused
// first list; an answer the window took while the list still shows it; a list
// that did not change; a row changing while another is typed in; and a tapped
// notice, in a window already open and in a new one. The service worker's half
// of that tap runs in a page with stand-ins for its clients.
import { readFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium } from "./window-boot.mjs";

const UI = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const ORIGIN = "http://phone.test";
const FILES = {
  "/": ["phone/index.html", "text/html"],
  "/phone.css": ["phone/phone.css", "text/css"],
  "/phone.js": ["phone/phone.js", "text/javascript"],
  "/phone-i18n.js": ["phone/phone-i18n.js", "text/javascript"],
  "/tokens.css": ["tokens.css", "text/css"],
};
const PANES = {
  now: 1_800_000_000_000,
  panes: [
    { id: "term-1", name: "zerocode", agent: "claude", task: "t-1", group: "attention", waiting: "ask", sinceMs: 1_799_999_940_000 },
    { id: "term-2", name: "site", agent: "codex", group: "working", sinceMs: 1_799_999_000_000 },
  ],
};

async function openPhone(browser, { token }) {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 } });
  const page = await context.newPage();
  const faults = [];
  page.on("pageerror", (error) => faults.push(String(error)));
  if (token) await page.addInitScript((value) => localStorage.setItem("zerocode.phone.token", value), token);
  await page.route(`${ORIGIN}/**`, async (route) => {
    const { pathname } = new URL(route.request().url());
    const file = FILES[pathname];
    if (file) {
      const body = await readFile(join(UI, file[0]), "utf8");
      return route.fulfill({ status: 200, contentType: `${file[1]}; charset=utf-8`, body });
    }
    const authorized = route.request().headers().authorization === `Bearer ${token}`;
    const json = (status, value) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(value) });
    if (pathname === "/api/status") return authorized ? json(200, { version: "test", name: "desk" }) : json(401, {});
    if (pathname === "/api/panes") return authorized ? json(200, PANES) : json(401, {});
    return json(404, {});
  });
  await page.goto(`${ORIGIN}/`);
  return { context, page, faults };
}

const shown = (page) => page.evaluate(() => Object.fromEntries(
  ["phone-pair", "phone-install", "phone-notify", "phone-list"].map((id) => [id, getComputedStyle(document.getElementById(id)).display !== "none"]),
));

/* ---- a fixture answered by hand ------------------------------------------ */

const NOW = PANES.now;
const MINUTE = 60_000;
const ask = (questionId) => ({
  questionId,
  questions: [{ header: "요청", question: "메뉴 선택", multiSelect: false, options: [{ label: "선택1" }, { label: "선택2" }] }],
});
const asking = (n, questionId) => ({
  id: `term-${n}`, agent: "claude", name: `desk-${n}`, task: `t-${n}`, group: "attention", waiting: "question",
  sinceMs: NOW - n * 1000, question: ask(questionId),
});
const running = (n, name = `site-${n}`) => ({
  id: `term-${n}`, agent: "codex", name, task: `t-${n}`, group: "working", sinceMs: NOW - 2 * MINUTE,
});
const finished = (n) => ({
  id: `term-${n}`, agent: "codex", name: `done-${n}`, task: `t-${n}`, group: "done", sinceMs: NOW - n * MINUTE,
});
// A list as /api/panes sends it: a phone that may not answer gets no questions.
const listOf = (now, canAnswer, panes) => ({
  now, canAnswer, panes: canAnswer ? panes : panes.map(({ question: _, ...rest }) => rest),
});
// Enough rows that a pane near the end sits below the first screen.
const MANY = [asking(11, "qa"), running(12), ...Array.from({ length: 24 }, (_, at) => finished(20 + at))];

// The page's fetch, held: every request waits in `window.__desk` until the
// check settles it, and `window.__asked` keeps each one made.
function holdFetch(worker) {
  window.__desk = [];
  window.__asked = [];
  window.fetch = (url, init = {}) => new Promise((resolve) => {
    const call = {
      url: String(url),
      method: init.method ?? "GET",
      auth: init.headers?.Authorization ?? "",
      body: init.body ? JSON.parse(init.body) : null,
    };
    window.__asked.push(call);
    window.__desk.push({ ...call, settle: (status, value) => resolve({ status, json: async () => value }) });
  });
  // The page's side of a notice tap: the service worker posts into this container.
  if (worker) {
    const container = new EventTarget();
    container.register = () => Promise.resolve({});
    Object.defineProperty(navigator, "serviceWorker", { value: container, configurable: true });
  }
}

async function heldPhone(browser, { token = "fixture-token", path = "/", worker = false } = {}) {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "ko-KR" });
  const page = await context.newPage();
  const faults = [];
  page.on("pageerror", (error) => faults.push(String(error)));
  if (token) await page.addInitScript((value) => localStorage.setItem("zerocode.phone.token", value), token);
  await page.addInitScript(holdFetch, worker);
  await page.route(`${ORIGIN}/**`, async (route) => {
    const file = FILES[new URL(route.request().url()).pathname];
    if (!file) return route.fulfill({ status: 404, body: "" });
    const body = await readFile(join(UI, file[0]), "utf8");
    return route.fulfill({ status: 200, contentType: `${file[1]}; charset=utf-8`, body });
  });
  await page.clock.install({ time: new Date(NOW - 1000) });
  await page.clock.pauseAt(new Date(NOW));
  await page.goto(`${ORIGIN}${path}`);
  // Settles the oldest request waiting on `url` (or the newest), once one is there.
  const reply = async (url, status, value, { newest = false } = {}) => {
    await page.waitForFunction((want) => window.__desk.some((call) => call.url === want), url, { timeout: 3000 });
    await page.evaluate(([want, code, body, last]) => {
      const calls = window.__desk.filter((call) => call.url === want);
      const call = last ? calls[calls.length - 1] : calls[0];
      window.__desk.splice(window.__desk.indexOf(call), 1);
      call.settle(code, body);
    }, [url, status, value, newest]);
    await page.clock.runFor(1);
  };
  const waiting = (url) => page.evaluate((want) => window.__desk.filter((call) => call.url === want).length, url);
  const tick = () => page.clock.runFor(5000);
  return { context, page, faults, reply, waiting, tick, close: () => context.close() };
}

const paired = async (phone, list) => {
  await phone.reply("/api/status", 200, { version: "test", name: "desk", vapidPublicKey: null });
  await phone.reply("/api/panes", 200, list);
};

const pairAgain = async (phone, token) => {
  await phone.page.locator("#phone-pair-code").fill("ABCD2345");
  await phone.page.locator("#phone-pair-submit").click();
  await phone.reply("/api/pair", 200, { token, deviceId: "d-2", vapidPublicKey: null });
  await phone.reply("/api/status", 200, { version: "test", name: "desk" });
};

const view = (page) => page.evaluate(() => {
  const error = document.getElementById("phone-list-error");
  return {
    rows: [...document.querySelectorAll("#phone-groups .phone-row-title")].map((node) => node.textContent),
    cards: [...document.querySelectorAll("#phone-groups .phone-answer")].map((card) => card.dataset.paneId),
    drafts: [...document.querySelectorAll("#phone-groups .phone-answer-other")].map((input) => input.value),
    updated: document.getElementById("phone-updated").textContent,
    error: error.hidden ? "" : error.textContent,
    pair: !document.getElementById("phone-pair").hidden,
    list: !document.getElementById("phone-list").hidden,
  };
});

// The update line the page shows for a list read at `ms`.
const updatedAt = (page, ms) => page.evaluate((at) => {
  const lang = document.documentElement.lang;
  const time = new Date(at).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
  return self.PHONE_I18N.phoneT(lang, "list.updated", { time });
}, ms);

// The row holding the focus, where it sits, and what was pressed or sent.
const landing = (page) => page.evaluate(() => {
  const row = document.activeElement?.closest?.(".phone-row") ?? null;
  const box = row?.getBoundingClientRect();
  const style = row ? getComputedStyle(row) : null;
  return {
    title: row?.querySelector(".phone-row-title")?.textContent ?? "",
    inView: !!box && box.top >= 0 && box.bottom <= innerHeight,
    ring: style ? `${style.outlineStyle} ${style.outlineWidth} ${style.outlineOffset}` : "",
    scrolled: scrollY,
    hash: location.hash,
    pressed: document.querySelectorAll('[aria-pressed="true"]').length,
    answers: window.__asked.filter((call) => call.url === "/api/panes/answer").length,
  };
});

// One scenario on its own page; a scenario that throws fails under its name.
async function scene(ok, name, run) {
  try {
    await run();
  } catch (error) {
    ok(name, false, String(error?.stack ?? error));
  }
}

export async function testPhonePage(browser, ok) {
  {
    const { context, page, faults } = await openPhone(browser, { token: null });
    try {
      await page.waitForFunction(() => !document.getElementById("phone-pair").hidden);
      const seen = await shown(page);
      ok("an unpaired phone sees the pairing card alone — the install, notification and list cards are not drawn",
        seen["phone-pair"] && !seen["phone-install"] && !seen["phone-notify"] && !seen["phone-list"], JSON.stringify(seen));
      ok("the unpaired phone page raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await context.close(); }
  }
  {
    const { context, page, faults } = await openPhone(browser, { token: "fixture-token" });
    try {
      await page.waitForSelector("#phone-groups .phone-group");
      const seen = await shown(page);
      ok("a paired phone sees its list and not the pairing card",
        !seen["phone-pair"] && seen["phone-list"] && !seen["phone-install"], JSON.stringify(seen));
      const groups = await page.evaluate(() => {
        const sections = [...document.querySelectorAll("#phone-groups .phone-group")];
        const [first, second] = sections.map((node) => node.getBoundingClientRect());
        return { count: sections.length, gap: second ? second.top - first.bottom : null };
      });
      ok("the list's groups stand apart, not on each other's edge", groups.count === 2 && groups.gap > 0, JSON.stringify(groups));
      ok("the paired phone page raises no page errors", faults.length === 0, faults.join("\n"));
    } finally { await context.close(); }
  }

  await scene(ok, "a first list refused with 401", async () => {
    const phone = await heldPhone(browser);
    try {
      await phone.reply("/api/status", 200, { version: "test", name: "desk" });
      await phone.reply("/api/panes", 401, {});
      await phone.page.clock.runFor(30_000);
      const seen = await shown(phone.page);
      ok("a first list refused with 401 shows pairing alone — the notification card does not come back",
        seen["phone-pair"] && !seen["phone-notify"] && !seen["phone-list"], JSON.stringify(seen));
      const asked = await phone.page.evaluate(() => window.__asked.map((call) => call.url));
      ok("a first list refused with 401 leaves no poll timer: 30 s later the page has asked nothing more",
        asked.length === 2, JSON.stringify(asked));
      ok("the refused first list raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "a new pairing after a 401", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    try {
      await paired(phone, listOf(NOW, true, [asking(11, "qa"), running(12)]));
      await page.locator('.phone-answer[data-pane-id="term-11"] .phone-answer-other').fill("이전 초안");
      await phone.tick();
      await phone.reply("/api/panes", 401, {});
      await pairAgain(phone, "second-token");
      const waitingView = await view(page);
      ok("while a new pairing's first list is on its way, the old rows, draft and update time are gone",
        waitingView.rows.length === 0 && waitingView.drafts.length === 0 && waitingView.updated === "", JSON.stringify(waitingView));
      await phone.reply("/api/panes", 503, {});
      const failedView = await view(page);
      ok("a new pairing whose first list fails shows the offline line and nothing of the old pairing",
        failedView.rows.length === 0 && failedView.drafts.length === 0 && failedView.updated === "" && failedView.error !== "",
        JSON.stringify(failedView));
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, [asking(11, "qa"), running(12)]));
      const freshView = await view(page);
      ok("the new pairing's first list draws its own question with an empty answer box",
        freshView.cards.includes("term-11") && freshView.drafts.length > 0 && freshView.drafts.every((value) => value === ""),
        JSON.stringify(freshView));
      await phone.tick();
      await phone.reply("/api/panes", 503, {});
      const blipView = await view(page);
      ok("a moment offline on the same pairing keeps the last list and its update time",
        blipView.rows.length === 2 && blipView.cards.includes("term-11") && blipView.error !== ""
          && blipView.updated === await updatedAt(page, NOW + MINUTE), JSON.stringify(blipView));
    } finally { await phone.close(); }
  });

  await scene(ok, "late replies", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    try {
      await paired(phone, listOf(NOW, true, [asking(11, "qa"), running(12)]));
      await phone.tick();
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + 2 * MINUTE, false, [asking(11, "qa"), running(12, "latest")]), { newest: true });
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, [asking(11, "qa"), running(12, "older")]));
      const orderView = await view(page);
      ok("an older list arriving after a newer one changes nothing — the newer read-only state stands",
        orderView.cards.length === 0 && orderView.rows.some((title) => title.startsWith("latest"))
          && !orderView.rows.some((title) => title.startsWith("older"))
          && orderView.updated === await updatedAt(page, NOW + 2 * MINUTE), JSON.stringify(orderView));
      // Two lists of this pairing are still out when a third is refused and the phone pairs again.
      await phone.tick();
      await phone.tick();
      await phone.tick();
      await phone.reply("/api/panes", 401, {}, { newest: true });
      await pairAgain(phone, "second-token");
      await phone.reply("/api/panes", 200, listOf(NOW + 3 * MINUTE, true, [running(12, "second")]), { newest: true });
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, [asking(11, "qa"), running(12, "older")]));
      await phone.reply("/api/panes", 401, {});
      const sessionView = await view(page);
      const token = await page.evaluate(() => localStorage.getItem("zerocode.phone.token"));
      ok("a list or a 401 answering the replaced pairing does not undo the new one",
        token === "second-token" && sessionView.list && !sessionView.pair && sessionView.rows.length === 1
          && sessionView.rows[0].startsWith("second") && sessionView.cards.length === 0, JSON.stringify({ token, ...sessionView }));
      ok("late replies raise no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "an answer the window took", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const card = (pane) => `#phone-groups .phone-answer[data-pane-id="${pane}"]`;
    const panes = [asking(11, "qa"), running(12), asking(13, "qb")];
    try {
      await paired(phone, listOf(NOW, true, panes));
      await page.locator(`${card("term-13")} .phone-answer-other`).fill("다른 초안");
      await page.locator(`${card("term-11")} .phone-answer-option`).first().click();
      await page.locator(`${card("term-11")} .phone-answer-submit`).click();
      await phone.reply("/api/panes/answer", 200, { answered: true });
      await phone.reply("/api/panes", 503, {});
      const failed = await view(page);
      ok("an answer the window took (200) whose next list fails leaves no way to send that question again",
        !failed.cards.includes("term-11") && failed.error !== "", JSON.stringify(failed));
      ok("... and the other question keeps its draft",
        failed.cards.includes("term-13") && failed.drafts.includes("다른 초안"), JSON.stringify(failed));
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, panes));
      const same = await view(page);
      ok("a list that still carries the answered question's id keeps that question closed",
        !same.cards.includes("term-11") && same.drafts.includes("다른 초안"), JSON.stringify(same));
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + 2 * MINUTE, true, [asking(11, "qc"), running(12), asking(13, "qb")]));
      const next = await view(page);
      const enabled = await page.evaluate((selector) => {
        const option = document.querySelector(selector);
        return !!option && !option.disabled;
      }, `${card("term-11")} .phone-answer-option`);
      ok("the same pane's next question can be answered",
        next.cards.includes("term-11") && enabled && next.drafts.includes("다른 초안"), JSON.stringify({ ...next, enabled }));
      const sent = await page.evaluate(() => window.__asked.filter((call) => call.url === "/api/panes/answer").map((call) => call.body));
      ok("the phone sent that answer once, for the question it showed",
        sent.length === 1 && sent[0].paneId === "term-11" && sent[0].questionId === "qa", JSON.stringify(sent));
    } finally { await phone.close(); }
  });

  await scene(ok, "twelve unchanged lists", async () => {
    const phone = await heldPhone(browser);
    const { page } = phone;
    const panes = [asking(11, "qa"), running(12)];
    try {
      await paired(phone, listOf(NOW, true, panes));
      await page.locator("#phone-groups .phone-answer-option").first().focus();
      await page.evaluate(() => {
        window.__seen = [...document.querySelectorAll("#phone-groups .phone-group, #phone-groups .phone-row")];
        window.__focus = document.activeElement;
      });
      for (let step = 1; step <= 12; step++) {
        await phone.tick();
        await phone.reply("/api/panes", 200, listOf(NOW + step * MINUTE, true, panes));
      }
      const kept = await page.evaluate(() => {
        const nodes = [...document.querySelectorAll("#phone-groups .phone-group, #phone-groups .phone-row")];
        return {
          same: nodes.length === window.__seen.length && nodes.every((node, at) => node === window.__seen[at]),
          focus: document.activeElement === window.__focus && window.__focus.isConnected,
        };
      });
      ok("twelve unchanged lists draw no group or row again, and the focused option keeps the focus",
        kept.same && kept.focus, JSON.stringify(kept));
      const clock = await page.evaluate(() => ({
        sub: document.querySelector('#phone-groups .phone-row[data-group="working"] .phone-row-sub').textContent,
        age: self.PHONE_I18N.phoneT(document.documentElement.lang, "time.minutes", { n: 14 }),
        updated: document.getElementById("phone-updated").textContent,
      }));
      ok("the unchanged lists still move the update time and each row's age",
        clock.sub.includes(clock.age) && clock.updated === await updatedAt(page, NOW + 12 * MINUTE), JSON.stringify(clock));
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + 13 * MINUTE, false, panes));
      const readOnly = await view(page);
      ok("the same panes with the answer permission withdrawn lose their question card",
        readOnly.cards.length === 0 && readOnly.rows.length === 2, JSON.stringify(readOnly));
    } finally { await phone.close(); }
  });

  await scene(ok, "typing while another row changes", async () => {
    const phone = await heldPhone(browser);
    const { page, context } = phone;
    const changed = [asking(11, "qa"), { ...running(12), group: "done" }, running(14)];
    try {
      await paired(phone, listOf(NOW, true, [asking(11, "qa"), running(12)]));
      await page.locator('#phone-groups .phone-answer[data-pane-id="term-11"] .phone-answer-other').click();
      await page.keyboard.type("초안 ");
      // A Korean syllable still being composed, as a phone keyboard leaves it between keys.
      const ime = await context.newCDPSession(page);
      await ime.send("Input.imeSetComposition", { text: "하", selectionStart: 1, selectionEnd: 1 });
      await ime.send("Input.imeSetComposition", { text: "한", selectionStart: 1, selectionEnd: 1 });
      await page.evaluate(() => { window.__typing = document.activeElement; });
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, changed));
      const during = await page.evaluate(() => ({
        same: document.activeElement === window.__typing && window.__typing.isConnected,
        value: window.__typing.value,
        done: document.querySelector('#phone-groups .phone-group[data-group="done"] .phone-row-title')?.textContent ?? "",
        working: [...document.querySelectorAll('#phone-groups .phone-group[data-group="working"] .phone-row-title')].map((node) => node.textContent),
        updated: document.getElementById("phone-updated").textContent,
      }));
      ok("while an answer is typed, a Korean syllable mid-composition, the other rows take their new state at once",
        during.done.startsWith("site-12") && during.working.length === 1 && during.working[0].startsWith("site-14"), JSON.stringify(during));
      ok("... the typed-in row stays the same node: its focus, draft and composition hold",
        during.same && during.value === "초안 한", JSON.stringify(during));
      ok("... and the update time is the time of the rows on screen",
        during.updated === await updatedAt(page, NOW + MINUTE) && during.done.startsWith("site-12"), JSON.stringify(during));
      await ime.send("Input.imeSetComposition", { text: "한글", selectionStart: 2, selectionEnd: 2 });
      await ime.send("Input.insertText", { text: "한글" });
      await page.locator('#phone-groups .phone-answer[data-pane-id="term-11"] .phone-answer-option').first().click();
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW + 2 * MINUTE, true, [asking(11, "qa"), running(14)]));
      const after = await view(page);
      ok("the finished word stays in the draft once the box loses focus and the list changes again",
        after.drafts[0] === "초안 한글" && after.rows.length === 2, JSON.stringify(after));
      ok("typing through list changes raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "a notice opened in a new window", async () => {
    const phone = await heldPhone(browser, { path: "/#pane=term-40&task=t-40" });
    try {
      await paired(phone, listOf(NOW, true, MANY));
      const seen = await landing(phone.page);
      ok("a notice opened in a new window scrolls to its pane's row and focuses it",
        seen.title.startsWith("done-40") && seen.inView && seen.scrolled > 0, JSON.stringify(seen));
      ok("the focused row draws the 2px focus ring inside its own edge, where the list's rounding cannot clip it",
        seen.ring === "solid 2px -2px", JSON.stringify(seen));
      ok("... the address drops the pane id once read, and nothing is pressed or sent",
        seen.hash === "" && seen.pressed === 0 && seen.answers === 0, JSON.stringify(seen));
    } finally { await phone.close(); }
  });

  await scene(ok, "a notice for a pane that ended", async () => {
    const phone = await heldPhone(browser, { path: "/#pane=term-99&task=t-99" });
    try {
      await paired(phone, listOf(NOW, true, MANY));
      const seen = await phone.page.evaluate(() => ({
        body: document.activeElement === document.body,
        scrolled: scrollY,
        rows: document.querySelectorAll("#phone-groups .phone-row").length,
      }));
      ok("a notice whose pane has ended opens the whole list at its top, nothing focused",
        seen.body && seen.scrolled === 0 && seen.rows === MANY.length, JSON.stringify(seen));
      ok("the ended pane's notice raises no page errors", phone.faults.length === 0, phone.faults.join("\n"));
    } finally { await phone.close(); }
  });

  await scene(ok, "a notice tapped while the page is open", async () => {
    const phone = await heldPhone(browser, { worker: true });
    const { page } = phone;
    const post = (url) => page.evaluate((open) => {
      navigator.serviceWorker.dispatchEvent(new MessageEvent("message", { data: { open } }));
    }, url);
    try {
      await paired(phone, listOf(NOW, true, MANY));
      await post("/");
      await page.clock.runFor(1);
      const test = await page.evaluate(() => ({ body: document.activeElement === document.body, scrolled: scrollY }));
      const asked = await phone.waiting("/api/panes");
      ok("a test notice tapped with the page open leaves the first screen as it is",
        test.body && test.scrolled === 0 && asked === 0, JSON.stringify({ ...test, asked }));
      await post("/#pane=term-40&task=t-40");
      await page.clock.runFor(1);
      const fresh = await phone.waiting("/api/panes");
      if (fresh) await phone.reply("/api/panes", 200, listOf(NOW + MINUTE, true, MANY));
      const seen = await landing(page);
      ok("a notice tapped with the page open reads a fresh list, then scrolls to its pane's row and focuses it",
        fresh === 1 && seen.title.startsWith("done-40") && seen.inView && seen.scrolled > 0, JSON.stringify({ fresh, ...seen }));
      ok("... and nothing is pressed or sent", seen.pressed === 0 && seen.answers === 0, JSON.stringify(seen));
      // The notices below name pane term-12 on task t-12; by the tap either may have moved on.
      const on = (n, task) => ({ ...running(n), task });
      const focused = () => page.evaluate(() => document.activeElement.closest(".phone-row")?.dataset.paneId ?? "");
      const tap = async (notice, status, panes = []) => {
        await page.evaluate(() => document.activeElement.blur());
        await post(notice);
        await phone.reply("/api/panes", status, listOf(NOW, true, panes));
        return focused();
      };
      for (const [panes, want, name] of [
        [[on(12, "t-12"), on(13, "t-12")], "term-12", "its own pane while that pane holds its task, before another row holding it"],
        [[on(12, "t-30"), on(13, "t-13")], "", "nothing when its pane holds another task and no row holds its own"],
        [[on(12), on(13, "t-13")], "", "nothing when its task is gone from every row, its pane left without one"],
        [[on(12), on(13, "t-12")], "term-13", "the next pane when its task moved there"],
      ]) {
        const at = await tap("/#pane=term-12&task=t-12", 200, panes);
        ok(`a notice lands on ${name}`, at === want, JSON.stringify({ want, at }));
      }
      const byPane = await tap("/#pane=term-12", 200, [on(12, "t-30"), on(13, "t-12")]);
      ok("a notice naming no task lands on its pane by id, whatever task that pane holds", byPane === "term-12", byPane);
      const failed = await tap("/#pane=term-12&task=t-12", 503);
      ok("a notice whose fresh list fails lands nowhere on the list already on screen", failed === "", failed);
      await phone.tick();
      await phone.reply("/api/panes", 200, listOf(NOW, true, [on(12), on(13, "t-12"), on(14)]));
      const read = await focused();
      ok("... and lands on its row in the next list read", read === "term-13", read);
      await tap("/#pane=term-12&task=t-12", 401);
      await pairAgain(phone, "token-2");
      await phone.reply("/api/panes", 200, listOf(NOW, true, [on(12), on(13, "t-12")]));
      const after = await focused();
      ok("a notice still waiting when its pairing ends is dropped: the next pairing's list focuses nothing", after === "", after);
    } finally { await phone.close(); }
  });

  await scene(ok, "the service worker", async () => {
    const context = await browser.newContext();
    const page = await context.newPage();
    try {
      await page.route(`${ORIGIN}/**`, (route) => route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: "<!doctype html><title>sw</title>" }));
      await page.goto(`${ORIGIN}/`);
      await page.evaluate(() => {
        window.__shown = [];
        window.__opened = [];
        window.__clients = [];
        // The worker's globals, stood in; phone-i18n.js is added below as its importScripts would.
        window.importScripts = () => {};
        window.registration = { showNotification: async (title, options) => { window.__shown.push({ title, options }); } };
        window.clients = {
          matchAll: async () => window.__clients,
          openWindow: async (url) => { window.__opened.push(url); return null; },
          claim: async () => {},
        };
      });
      await page.addScriptTag({ content: await readFile(join(UI, "phone/phone-i18n.js"), "utf8") });
      await page.addScriptTag({ content: await readFile(join(UI, "phone/sw.js"), "utf8") });
      // Fires one worker event and waits for the work it hands to waitUntil.
      const fire = (type, value) => page.evaluate(async ([kind, payload]) => {
        const event = new Event(kind);
        let work = null;
        event.waitUntil = (promise) => { work = promise; };
        if (kind === "push") event.data = { json: () => payload };
        else event.notification = { data: payload, close: () => {} };
        self.dispatchEvent(event);
        await work;
      }, [type, value]);
      await fire("push", { v: 1, kind: "question", agent: "claude", name: "zerocode", task: "t-40", pane: "term-40", more: 0 });
      await fire("push", { v: 1, kind: "test", more: 0 });
      await fire("push", { v: 1, kind: "question", agent: "claude", name: "private-checkout", task: "t-4?x=1", pane: "term-4 private", more: 0 });
      const data = await page.evaluate(() => window.__shown.map((one) => one.options.data));
      ok("a notice's address carries its pane and task ids alone — none of its words, and nothing that is not an id",
        data[0]?.url === "/#pane=term-40&task=t-40" && data[1]?.url === "/" && data[2]?.url === "/", JSON.stringify(data));
      await page.evaluate(() => {
        window.__focused = 0;
        window.__posted = [];
        window.__clients = [{ focus: async () => { window.__focused += 1; }, postMessage: (message) => window.__posted.push(message) }];
      });
      await fire("notificationclick", data[0]);
      const open = await page.evaluate(() => ({ focused: window.__focused, posted: window.__posted, opened: [...window.__opened] }));
      ok("a tap with the page open focuses that window and posts it the notice's address",
        open.focused === 1 && open.posted.length === 1 && open.posted[0]?.open === "/#pane=term-40&task=t-40" && open.opened.length === 0,
        JSON.stringify(open));
      await page.evaluate(() => { window.__clients = []; });
      await fire("notificationclick", data[0]);
      await fire("notificationclick", data[1]);
      const opened = await page.evaluate(() => window.__opened);
      ok("a tap with no page open opens one at the notice's pane, and a test notice at the first screen",
        JSON.stringify(opened) === JSON.stringify(["/#pane=term-40&task=t-40", "/"]), JSON.stringify(opened));
    } finally { await context.close(); }
  });
}

if (import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const browser = await chromium.launch({ headless: true });
  let failures = 0;
  try {
    await testPhonePage(browser, (name, pass, detail = "") => {
      console.log(`${pass ? "PASS" : "FAIL"} ${name}${!pass && detail ? `\n${detail}` : ""}`);
      if (!pass) failures++;
    });
  } finally { await browser.close(); }
  if (failures) process.exitCode = 1;
}
